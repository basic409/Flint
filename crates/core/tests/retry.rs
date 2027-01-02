use flint_core::{ByokError, retry};
use std::time::Duration;

#[test]
fn only_transient_failures_can_replay() {
    for status in [408, 429, 500, 502, 503, 504] {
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
fn jitter_is_bounded_and_never_shortens_a_server_delay() {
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
            Some(Duration::MAX)
        );
    }
    for retry in [2, 3, u8::MAX] {
        assert_eq!(retry::backoff(&transport, retry, None, 0), None);
    }
    assert_eq!(retry::backoff(&ByokError::Cancelled, 0, None, 42), None);
}
