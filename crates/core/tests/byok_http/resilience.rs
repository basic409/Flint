use super::{content_length, request, test_credential};
use flint_core::{
    ByokClient, ByokError, ByokSseDecoder, CancellationToken, ProviderEvent, ProviderFormat,
    SseError, ToolConversation, retry,
};
use flint_protocol::ReasoningEffort;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::timeout,
};

type Test = Result<(), Box<dyn std::error::Error>>;

enum Reply<'a> {
    Status(u16, &'a str),
    Sse(&'a [u8]),
    Truncated(&'a [u8]),
}

#[derive(Default)]
struct Outcome {
    request: Value,
    events: Vec<ProviderEvent>,
    error: Option<ByokError>,
    started: bool,
}

// Keep the listener open throughout consumption. An unscripted replay would
// hang waiting for headers and fail the timeout, even after a partial body.
async fn exchange(replies: &[Reply<'_>]) -> Outcome {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("loopback");
    let url = format!("http://{}/stream", listener.local_addr().expect("address"));
    let mut chat = request(url, ProviderFormat::OpenAiCompatible);
    chat.model = "gpt-5".into();
    chat.reasoning_effort = Some(ReasoningEffort::High);
    let server = async {
        let mut original = Vec::new();
        for reply in replies {
            let (socket, _) = listener.accept().await.expect("accept");
            let mut reader = BufReader::new(socket);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert!(reader.read_line(&mut headers).await.expect("header") > 0);
            }
            let mut request = vec![0; content_length(&headers)];
            reader.read_exact(&mut request).await.expect("request");
            if original.is_empty() {
                original = request;
            } else {
                assert!(original == request, "retry changed the admitted request");
            }
            let mut socket = reader.into_inner();
            let header = match reply {
                Reply::Status(status, hint) => format!(
                    "HTTP/1.1 {status} Test\r\nRetry-After: {hint}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                ),
                Reply::Sse(body) | Reply::Truncated(body) => {
                    let length = body.len() + usize::from(matches!(reply, Reply::Truncated(_)));
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                    )
                }
            };
            socket.write_all(header.as_bytes()).await.expect("headers");
            if let Reply::Sse(body) | Reply::Truncated(body) = reply {
                socket.write_all(body).await.expect("body");
            }
        }
        serde_json::from_slice(&original).expect("JSON request")
    };
    let client = async {
        let client = ByokClient::new().expect("client");
        let step = chat
            .prepare_step(&ToolConversation::new(chat.format), None, false)
            .expect("step");
        let mut outcome = Outcome::default();
        match step
            .open_with_retry(&client, CancellationToken::new())
            .await
        {
            Err(error) => outcome.error = Some(error),
            Ok(mut stream) => {
                loop {
                    match stream.next_event().await {
                        Ok(Some(event)) => outcome.events.push(event),
                        Ok(None) => break,
                        Err(error) => {
                            outcome.error = Some(error);
                            break;
                        }
                    }
                }
                outcome.started = stream.output_started();
            }
        }
        outcome
    };
    let (request, mut result) = timeout(Duration::from_secs(18), async {
        tokio::join!(server, client)
    })
    .await
    .expect("unexpected attempt or unbounded delay");
    assert_no_extra_connection(listener);
    result.request = request;
    result
}

fn assert_no_extra_connection(listener: TcpListener) {
    let socket = listener.into_std().expect("nonblocking listener");
    assert_eq!(
        socket.accept().expect_err("extra connection").kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test]
async fn date_and_overflowing_seconds_both_wait_at_the_cap() {
    async fn check(status: u16, hint: &str) {
        let start = Instant::now();
        let result = exchange(&[Reply::Status(status, hint), Reply::Status(403, "0")]).await;
        assert!(start.elapsed() >= Duration::from_secs(10));
        assert_eq!(
            result.error,
            Some(ByokError::HttpStatus {
                status: 403,
                retryable: false
            })
        );
    }
    let huge = "9".repeat(256);
    tokio::join!(
        check(429, "Fri, 31 Dec 9999 23:59:59 GMT"),
        check(529, &huge)
    );
}

#[tokio::test]
async fn overload_exhausts_two_backoffs_then_stops() {
    let start = Instant::now();
    let result = exchange(&[
        Reply::Status(529, "0"),
        Reply::Status(529, "0"),
        Reply::Status(529, "0"),
    ])
    .await;
    assert!(start.elapsed() >= Duration::from_millis(450));
    assert_eq!(
        result.error,
        Some(ByokError::HttpStatus {
            status: 529,
            retryable: true
        })
    );
}

#[tokio::test]
async fn a_dropped_field_or_buffered_tool_blocks_replay_even_without_public_events() {
    let tool = b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\"}}]}}]}\n\n";
    for partial in [b"d".as_slice(), b"data:", b"data: {\"choices\":", tool] {
        let result = exchange(&[Reply::Truncated(partial)]).await;
        assert_eq!(result.error, Some(ByokError::Transport));
        assert!(result.started && result.events.is_empty());
    }
    for partial in [b"d".as_slice(), b"event: content_block_start\n", tool] {
        let result = exchange(&[Reply::Sse(partial)]).await;
        assert_eq!(result.error, Some(ByokError::Incomplete));
        assert!(result.started && result.events.is_empty());
    }
    let text = b"data: {\"choices\":[{\"delta\":{\"content\":\"once\"}}]}\n\n";
    let result = exchange(&[Reply::Truncated(text)]).await;
    assert_eq!(result.events, [ProviderEvent::TextDelta("once".into())]);
    assert_eq!(result.error, Some(ByokError::Transport));
    assert!(result.started);

    let result = exchange(&[Reply::Sse(b": heartbeat\n\n")]).await;
    assert_eq!(result.error, Some(ByokError::Incomplete));
    assert!(!result.started);
}

#[tokio::test]
async fn malformed_and_oversize_frames_fail_closed() {
    let mut oversized = b"data: ".to_vec();
    oversized.resize(8 * 1024 * 1024 + 1, b'x');
    for (body, expected) in [
        (b"data: \xff\n\n".as_slice(), SseError::InvalidUtf8),
        (b"retry: +1\n\n", SseError::InvalidRetry),
        (
            &oversized,
            SseError::FrameTooLarge {
                limit: 8 * 1024 * 1024,
            },
        ),
    ] {
        let result = exchange(&[Reply::Sse(body)]).await;
        assert!(result.started && result.events.is_empty());
        assert_eq!(result.error, Some(ByokError::Sse(expected)));
    }
    for body in [
        b"data: {\"choices\":\n\ndata: [DONE]\n\n".as_slice(),
        b"data: {\"choices\":[{\"delta\":{\"content\":\"part",
    ] {
        let result = exchange(&[Reply::Sse(body)]).await;
        assert!(result.started && result.events.is_empty());
        assert!(matches!(result.error, Some(ByokError::Json(_))));
    }
}

#[tokio::test]
async fn error_fields_cannot_echo_request_secrets_or_hide_tool_output() {
    let private = super::expected_header(ProviderFormat::OpenAiCompatible);
    for (raw, expected, can_retry, diagnostic) in [
        (
            private,
            "provider_error",
            false,
            "模型服务返回错误，请检查模型和协议配置。",
        ),
        (
            "authentication_error",
            "authentication_error",
            false,
            "鉴权失败，请检查 API 密钥是否有效。",
        ),
        (
            "permission_error",
            "permission_error",
            false,
            "访问被拒绝，请检查账户和模型访问权限。",
        ),
        (
            "rate_limit_error",
            "rate_limit_error",
            true,
            "请求触发速率限制，请降低请求频率后重试。",
        ),
        (
            "bad_gateway",
            "bad_gateway",
            true,
            "上游网关响应异常或超时，请稍后重试。",
        ),
        (
            "overloaded_error",
            "overloaded_error",
            true,
            "模型服务过载，请稍后重试。",
        ),
    ] {
        let frame = json!({"error":{"code":raw,"message":private,"retryable":true},"tool_calls":[{"index":0}]});
        let body = format!("data: {frame}\n\n");
        let result = exchange(&[Reply::Sse(body.as_bytes())]).await;
        assert!(result.started);
        assert!(!format!("{:?}", result.events).contains(&test_credential()));
        let [
            ProviderEvent::Error {
                code,
                retryable,
                message,
            },
        ] = result.events.as_slice()
        else {
            panic!("expected error");
        };
        assert_eq!(code, expected);
        assert_eq!(message, diagnostic);
        assert_eq!(*retryable, can_retry);
        let error = ByokError::ProviderError {
            code: raw.into(),
            retryable: *retryable,
        };
        assert_eq!(error.to_string(), diagnostic);
        assert_eq!(
            retry::transient(&ByokError::ProviderError {
                code: code.clone(),
                retryable: *retryable
            }),
            can_retry
        );
    }
}

#[tokio::test]
async fn health_signals_only_observe_completed_responses() -> Test {
    let _guard = super::HEALTH_TESTS.lock().await;
    let mut diagnostics = ByokSseDecoder::subscribe_health();
    for (model, p, output, expected) in [
        ("vendor/GPT-5-latest", 0.999999, 499, vec![]),
        (
            "gpt-5-mini-2025-08-07",
            0.999998,
            500,
            vec![
                json!({"signal":"TopPMismatch","observed":0.999998}),
                json!({"signal":"ModelSubstituted","requested":"gpt-5","returned":"gpt-5-mini"}),
                json!({"signal":"ReasoningCollapsed"}),
            ],
        ),
    ] {
        let usage =
            json!({"completion_tokens":output,"completion_tokens_details":{"reasoning_tokens":0}});
        let frame = json!({"choices":[],"usage":usage,"model":model,"top_p":p});
        let mut body = format!("data: {frame}\n\n");
        let incomplete = exchange(&[Reply::Sse(body.as_bytes())]).await;
        assert_eq!(incomplete.error, Some(ByokError::Incomplete));
        assert!(incomplete.started && diagnostics.is_empty());
        body.push_str("data: [DONE]\n\n");
        let result = exchange(&[Reply::Sse(body.as_bytes())]).await;
        assert!(result.error.is_none());
        assert!(result.request.get("top_p").is_none());
        assert_eq!(result.request["reasoning_effort"], "high");
        assert!(
            matches!(result.events.as_slice(), [ProviderEvent::Usage(u), ProviderEvent::Finished {..}]
            if u.output_tokens == Some(output) && u.reasoning_tokens == Some(0) && u.model == "gpt-5")
        );
        for signal in expected {
            assert_eq!(
                diagnostics.try_recv()?,
                (ProviderFormat::OpenAiCompatible, signal)
            );
        }
        assert!(diagnostics.is_empty());
    }
    Ok(())
}
