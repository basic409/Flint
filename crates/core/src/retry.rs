//! Retry decisions for a single model step, before any output or usage arrives.
use crate::{ByokError, CancellationToken};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_DELAY: Duration = Duration::from_secs(10);

/// One budget across connection failures, HTTP responses and early SSE EOF.
#[derive(Default)]
pub struct Budget {
    used: u8,
}

impl Budget {
    /// The caller bounds this future with the original turn deadline.
    pub async fn wait(
        &mut self,
        error: ByokError,
        retry_after: Option<Duration>,
        cancellation: &CancellationToken,
    ) -> Result<(), ByokError> {
        let Some(delay) = backoff(
            &error,
            self.used,
            retry_after,
            getrandom::u64().unwrap_or_default(),
        ) else {
            return Err(error);
        };
        self.used += 1;
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err(ByokError::Cancelled),
            _ = tokio::time::sleep(delay) => Ok(()),
        }
    }
}

pub(crate) fn transient_status(status: u16) -> bool {
    matches!(status, 408 | 429 | 500 | 502 | 503 | 504 | 529)
}

/// Only the status code is safe to include alongside these messages.
pub(crate) fn status_diagnostic(status: u16) -> &'static str {
    match status {
        429 => "请求触发速率限制，请降低请求频率后重试。",
        503 | 529 => "模型服务过载，请稍后重试。",
        502 | 504 => "上游网关响应异常或超时，请稍后重试。",
        401 => "鉴权失败，请检查 API 密钥是否有效。",
        403 => "访问被拒绝，请检查账户和模型访问权限。",
        408 | 500 => "模型服务暂时异常，请稍后重试。",
        _ => "模型请求失败，请检查服务地址和请求配置。",
    }
}

/// Match known SSE causes to the same retry policy and static diagnostics as
/// their HTTP equivalents. Never parse a status out of a free-form message.
pub(crate) fn provider_status(code: &str) -> Option<u16> {
    match code {
        "rate_limit_exceeded" | "rate_limit_error" | "too_many_requests" => Some(429),
        "overloaded_error" | "service_unavailable" => Some(503),
        "bad_gateway" => Some(502),
        "server_error" | "internal_error" | "upstream_error" => Some(500),
        "authentication_error" => Some(401),
        "permission_error" => Some(403),
        _ => None,
    }
}

/// Upstream retry flags are advisory. In particular a gateway must not turn
/// an authentication, quota or context error into another billed request.
pub fn transient(error: &ByokError) -> bool {
    match error {
        ByokError::Transport | ByokError::Incomplete => true,
        ByokError::HttpStatus { status, .. } => transient_status(*status),
        ByokError::ProviderError { code, .. } => {
            provider_status(code).is_some_and(transient_status)
        }
        _ => false,
    }
}

/// Share two retries across connect, headers and the stream. Rate limits
/// without a server hint get a longer cooldown than connection failures.
/// The caller enforces cancellation and the original absolute deadline.
pub fn backoff(
    error: &ByokError,
    retries: u8,
    retry_after: Option<Duration>,
    entropy: u64,
) -> Option<Duration> {
    if retries >= 2 || !transient(error) {
        return None;
    }
    let rate_limited = match error {
        ByokError::HttpStatus { status: 429, .. } => true,
        ByokError::ProviderError { code, .. } => provider_status(code) == Some(429),
        _ => false,
    };
    let base_ms = 150_u64 << retries;
    let minimum = retry_after.unwrap_or_else(|| {
        if rate_limited {
            Duration::from_secs(1 << retries)
        } else {
            Duration::ZERO
        }
    });
    let floor = Duration::from_millis(base_ms).max(minimum);
    Some(
        floor
            .saturating_add(Duration::from_millis(entropy % base_ms))
            .min(MAX_DELAY),
    )
}

/// Parse Retry-After without retaining any raw headers. A malformed hint
/// falls back to the normal cooldown. Even overflowing delta-seconds are capped.
pub fn retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    let value = value.trim_matches([' ', '\t']);
    if value.is_empty() || !value.is_ascii() {
        return None;
    }
    if value.bytes().all(|b| b.is_ascii_digit()) {
        let seconds = value.parse().unwrap_or(u64::MAX);
        return Some(Duration::from_secs(seconds).min(MAX_DELAY));
    }
    let now = now.duration_since(UNIX_EPOCH).ok()?;
    let target = http_date(value, now.as_secs())?;
    Some(
        Duration::from_secs(target)
            .saturating_sub(now)
            .min(MAX_DELAY),
    )
}

// Gregorian calendar, in UTC. HTTP dates have one preferred wire form and
// two obsolete forms still accepted by HTTP recipients.
fn http_date(value: &str, now: u64) -> Option<u64> {
    fn number(s: &str, width: usize) -> Option<u64> {
        (s.len() == width && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
    }
    fn days_before(year: u64) -> u64 {
        let y = year - 1;
        365 * y + y / 4 - y / 100 + y / 400
    }
    fn month_lengths(year: u64) -> [u64; 12] {
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let feb = 28 + u64::from(leap);
        [31, feb, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
    }
    let mut fields = value.split(' ');
    let weekday = fields.next()?;
    let first = fields.next()?;
    let (day, month, mut year, time, rfc850) = if weekday.ends_with(',') {
        let parts = if let Some((day, rest)) = first.split_once('-') {
            let (month, year) = rest.split_once('-')?;
            (
                number(day, 2)?,
                month,
                number(year, 2)?,
                fields.next()?,
                true,
            )
        } else {
            (
                number(first, 2)?,
                fields.next()?,
                number(fields.next()?, 4)?,
                fields.next()?,
                false,
            )
        };
        if fields.next()? != "GMT" {
            return None;
        }
        parts
    } else {
        let day = fields.next()?;
        // The asctime day occupies exactly two columns.
        let day = if day.is_empty() {
            number(fields.next()?, 1)?
        } else {
            number(day, 2)?
        };
        let time = fields.next()?;
        (day, first, number(fields.next()?, 4)?, time, false)
    };
    if fields.next().is_some()
        || (!rfc850 && year == 0)
        || day == 0
        || time.len() != 8
        || &time[2..3] != ":"
        || &time[5..6] != ":"
    {
        return None;
    }
    let (h, m, s) = (
        number(&time[..2], 2)?,
        number(&time[3..5], 2)?,
        number(&time[6..], 2)?,
    );
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|&name| name == month)?;
    if h >= 24 || m >= 60 || s >= 60 {
        return None;
    }
    let seconds = h * 3600 + m * 60 + s;
    let date = |y| days_before(y) + month_lengths(y)[..month].iter().sum::<u64>() + day - 1;
    if rfc850 {
        // Pick the latest matching year no more than 50 years ahead.
        // Compare the full UTC anniversary, including the time of day.
        let today = (days_before(1970) + now / 86400, now % 86400);
        let anniversary = |y| {
            // In a non-leap year date(y) maps Feb 29 to Mar 1. All times
            // on the leap day enter the window together at midnight.
            let time = if day > month_lengths(y)[month] {
                0
            } else {
                seconds
            };
            (date(y), time)
        };
        year += 1900;
        while year < 9900 && anniversary(year + 50) <= today {
            year += 100;
        }
    }
    if day > month_lengths(year)[month] {
        return None;
    }
    // 0001-01-01 was Monday. Validate even pre-epoch dates before clipping
    // their timestamps to zero, so an expired hint never wraps into the future.
    let days = date(year);
    let expected = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ][(days % 7) as usize];
    let expected = if rfc850 { expected } else { &expected[..3] };
    if weekday.strip_suffix(',').unwrap_or(weekday) != expected {
        return None;
    }
    Some((days * 86400 + seconds).saturating_sub(days_before(1970) * 86400))
}
