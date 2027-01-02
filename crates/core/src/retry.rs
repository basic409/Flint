//! Retry decisions for a single model step, before any output or usage escapes.
use crate::ByokError;
use std::time::Duration;

/// Upstream retry flags are advisory. In particular a gateway must not turn
/// an authentication, quota or context error into another billed request.
pub fn transient(error: &ByokError) -> bool {
    match error {
        ByokError::Transport | ByokError::Incomplete => true,
        ByokError::HttpStatus { status, .. } => {
            matches!(status, 408 | 429 | 500 | 502 | 503 | 504)
        }
        ByokError::ProviderError { code, .. } => matches!(
            code.as_str(),
            "server_error"
                | "upstream_error"
                | "internal_error"
                | "bad_gateway"
                | "service_unavailable"
                | "overloaded_error"
                | "rate_limit_exceeded"
                | "rate_limit_error"
                | "too_many_requests"
                | "response.failed"
                | "response.error"
        ),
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
        ByokError::ProviderError { code, .. } => matches!(
            code.as_str(),
            "rate_limit_exceeded" | "rate_limit_error" | "too_many_requests"
        ),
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
    Some(floor.saturating_add(Duration::from_millis(entropy % base_ms)))
}
