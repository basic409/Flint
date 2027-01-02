use flint_core::{ByokError, CancellationToken, retry};
use std::time::{Duration, UNIX_EPOCH};

#[test]
fn only_transient_failures_can_replay() {
    for status in [408, 429, 500, 502, 503, 504, 529] {
        assert!(retry::transient(&ByokError::HttpStatus {
            status,
            retryable: false
        }));
    }
    for status in [301, 400, 401, 403, 404, 409, 413, 422, 501, 505] {
        assert!(!retry::transient(&ByokError::HttpStatus {
            status,
            retryable: true
        }));
    }
    for code in [
        "context_length_exceeded",
        "invalid_request_error",
        "authentication_error",
        "insufficient_quota",
        "response.incomplete",
        "response.failed",
        "response.error",
        "gemini.incomplete",
        "unknown",
    ] {
        assert!(!retry::transient(&ByokError::ProviderError {
            code: code.into(),
            retryable: true
        }));
    }
    for code in ["overloaded_error", "server_error", "rate_limit_error"] {
        assert!(retry::transient(&ByokError::ProviderError {
            code: code.into(),
            retryable: false
        }));
    }
    for error in [
        ByokError::Cancelled,
        ByokError::TimedOut,
        ByokError::BudgetExceeded,
        ByokError::EventBurst,
        ByokError::Json(String::new()),
        ByokError::InvalidField(String::new()),
    ] {
        assert!(!retry::transient(&error));
    }
    assert!(retry::transient(&ByokError::Transport));
    assert!(retry::transient(&ByokError::Incomplete));
}

#[test]
fn jitter_respects_server_hints_within_the_hard_limit() {
    let ms = Duration::from_millis;
    let transport = ByokError::Transport;
    let limited = ByokError::HttpStatus {
        status: 429,
        retryable: true,
    };
    for (retry, floor) in [(0, 150), (1, 300)] {
        assert_eq!(retry::backoff(&transport, retry, None, 0), Some(ms(floor)));
        assert_eq!(
            retry::backoff(&transport, retry, None, floor - 1),
            Some(ms(2 * floor - 1))
        );
        assert_eq!(
            retry::backoff(&limited, retry, None, 0),
            Some(ms(1000 << retry))
        );
        assert_eq!(
            retry::backoff(&limited, retry, Some(ms(5000)), 42),
            Some(ms(5042))
        );
        assert_eq!(
            retry::backoff(&limited, retry, Some(Duration::MAX), u64::MAX),
            Some(ms(10_000))
        );
        assert_eq!(
            retry::backoff(&limited, retry, Some(ms(9999)), 42),
            Some(ms(10_000))
        );
    }
    for retry in [2, 3, u8::MAX] {
        assert_eq!(retry::backoff(&transport, retry, None, 0), None);
    }
    assert_eq!(retry::backoff(&ByokError::Cancelled, 0, None, 42), None);
}

#[test]
fn retry_after_parses_utc_dates_and_clips_before_duration_arithmetic() {
    let target = UNIX_EPOCH + Duration::from_secs(784_111_777);
    let now = target - Duration::from_millis(2750);
    for value in [
        "Sun, 06 Nov 1994 08:49:37 GMT",
        "Sunday, 06-Nov-94 08:49:37 GMT",
        "Sun Nov  6 08:49:37 1994",
    ] {
        assert_eq!(
            retry::retry_after(value, now),
            Some(Duration::from_millis(2750))
        );
        assert_eq!(
            retry::retry_after(value, target + Duration::from_secs(1)),
            Some(Duration::ZERO)
        );
    }
    let leap = UNIX_EPOCH + Duration::from_secs(1_709_164_798);
    assert_eq!(
        retry::retry_after("Thu, 29 Feb 2024 00:00:00 GMT", leap),
        Some(Duration::from_secs(2))
    );
    for (value, secs) in [
        ("0", 0),
        (" \t003 ", 3),
        ("86400", 10),
        ("18446744073709552", 10), // milliseconds would overflow u64
        ("18446744073709551615", 10),
        ("18446744073709551616", 10),
        ("Wed, 31 Dec 1969 23:59:59 GMT", 0),
        ("Thu, 01 Jan 1970 00:00:00 GMT", 0),
        ("Thu, 31 Dec 2099 00:00:00 GMT", 10),
        ("Fri, 31 Dec 9999 23:59:59 GMT", 10),
    ] {
        assert_eq!(
            retry::retry_after(value, now),
            Some(Duration::from_secs(secs))
        );
    }
    assert_eq!(
        retry::retry_after(&"9".repeat(128), now),
        Some(Duration::from_secs(10))
    );
    for invalid in [
        "",
        " ",
        "+5",
        "-1",
        "0.5",
        "1, 2",
        "5s",
        "三",
        "Sun, 06 Nov 1994 08:49:37 UTC",
        "Sun,\t06 Nov 1994 08:49:37 GMT",
        "Sun, 06 Nov 1994 08:49:37\r\nGMT",
        "Sat, 06 Nov 1994 08:49:37 GMT",
        "Sun, 06 Nov 1994 08:49:60 GMT",
        "Sun, 06 Nov 1994 24:00:00 GMT",
        "Sun Nov 6 08:49:37 1994",
        "Sun Nov  06 08:49:37 1994",
        "Wed Nov  16 08:49:37 1994",
        "Wed, 31 Apr 2024 00:00:00 GMT",
        "Mon, 29 Feb 2100 00:00:00 GMT",
        "Wed, 29 Feb 2023 00:00:00 GMT",
        "Sun, 00 Jan 0000 00:00:00 GMT",
        "Sun, 06 Nov 1994 08:49:37 GMT extra",
    ] {
        assert_eq!(retry::retry_after(invalid, now), None, "{invalid}");
    }
}

#[test]
fn retry_dates_cross_month_ends_and_resolve_the_full_fifty_year_boundary() {
    for (now, date, delay) in [
        (951_782_399, "Tue, 29 Feb 2000 00:00:00 GMT", 1),
        (1_709_251_199, "Fri, 01 Mar 2024 00:00:00 GMT", 1),
        (4_107_542_399, "Mon, 01 Mar 2100 00:00:00 GMT", 1),
        // At 2025-07-01 12:00 UTC, 2075 at noon is exactly 50 years
        // away. One second later the same two digits must mean 1975.
        (1_751_371_200, "Monday, 01-Jul-75 12:00:00 GMT", 10),
        (1_751_371_200, "Tuesday, 01-Jul-75 12:00:01 GMT", 0),
        // Midnight on 2026-03-01 brings all of 2076-02-29 within reach.
        (1_772_323_199, "Sunday, 29-Feb-76 23:59:59 GMT", 0),
        (1_772_323_200, "Saturday, 29-Feb-76 23:59:59 GMT", 10),
        (4_102_444_800, "Friday, 01-Jan-00 00:00:01 GMT", 1),
    ] {
        assert_eq!(
            retry::retry_after(date, UNIX_EPOCH + Duration::from_secs(now)),
            Some(Duration::from_secs(delay)),
            "{date}"
        );
    }
}

#[tokio::test]
async fn cancellation_before_and_during_backoff_wakes_every_waiter() {
    use tokio::time::timeout;
    for before in [true, false] {
        let cancellation = CancellationToken::new();
        if before {
            cancellation.cancel();
        }
        let wait = || async {
            retry::Budget::default()
                .wait(ByokError::Transport, Some(Duration::MAX), &cancellation)
                .await
        };
        let cancel = async {
            if !before {
                tokio::task::yield_now().await;
                cancellation.cancel();
            }
        };
        let (first, second, ()) = timeout(Duration::from_millis(250), async {
            tokio::join!(biased; wait(), wait(), cancel)
        })
        .await
        .expect("cancellation must interrupt both waiting retries");
        assert!(matches!(first, Err(ByokError::Cancelled)));
        assert!(matches!(second, Err(ByokError::Cancelled)));
    }
}
