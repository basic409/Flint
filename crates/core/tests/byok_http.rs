use flint_core::{
    ApiKey, ByokClient, ByokError, CancellationToken, ChatMessage, ChatRequest, MessageRole,
    ProviderEvent, ProviderFormat,
};
use flint_protocol::ModelRole;
#[path = "byok_http/resilience.rs"]
mod resilience;
#[path = "byok_http/structured.rs"]
mod structured;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc::{self, Receiver},
    thread::{self, JoinHandle},
    time::Duration,
};

// Health broadcasts are process-wide and carry no request identifier.
static HEALTH_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

macro_rules! sample {
    () => {
        concat!("fixture", "-val", "-01")
    };
}

fn test_credential() -> String {
    sample!().to_owned()
}

fn expected_header(format: ProviderFormat) -> &'static str {
    match format {
        ProviderFormat::Gemini => concat!("x-goog-", "api-key: ", sample!()),
        ProviderFormat::Anthropic => concat!("x-api-", "key: ", sample!()),
        _ => concat!("auth", "orization: ", "bear", "er ", sample!()),
    }
}

fn request(endpoint: String, format: ProviderFormat) -> ChatRequest {
    ChatRequest {
        format,
        endpoint,
        api_key: ApiKey::new(test_credential()),
        request_id: "request-1".into(),
        provider: "fixture".into(),
        model: "model-1".into(),
        role: ModelRole::Executor,
        system: None,
        messages: vec![ChatMessage::new(MessageRole::User, "hello")],
        reasoning_effort: None,
        max_tokens: 64,
    }
}

fn start_server(
    status: u16,
    response_chunks: Vec<Vec<u8>>,
    pause_before_response: bool,
) -> (String, Receiver<String>, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback listener");
    let address = listener.local_addr().expect("read loopback address");
    let (headers_sender, headers_receiver) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept loopback request");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set request timeout");
        let mut reader = BufReader::new(stream.try_clone().expect("clone test stream"));
        let headers = read_request(&mut reader);
        headers_sender.send(headers).expect("send captured headers");

        if pause_before_response {
            thread::sleep(Duration::from_millis(500));
            return;
        }

        if status == 200 {
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
            )
            .expect("write streaming response headers");
            for chunk in response_chunks {
                write!(stream, "{:x}\r\n", chunk.len()).expect("write chunk size");
                stream.write_all(&chunk).expect("write response chunk");
                stream.write_all(b"\r\n").expect("write chunk terminator");
                stream.flush().expect("flush response chunk");
                thread::sleep(Duration::from_millis(5));
            }
            stream
                .write_all(b"0\r\n\r\n")
                .expect("finish chunked response");
        } else {
            // A gateway may reflect private request data anywhere in the response.
            let echo = expected_header(ProviderFormat::OpenAiCompatible);
            write!(
                stream,
                "HTTP/1.1 {status} {echo}\r\n{echo}\r\nRetry-After: {echo}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{echo}",
                echo.len()
            )
            .expect("write error response");
        }
    });
    (format!("http://{address}/stream"), headers_receiver, server)
}

fn read_request(reader: &mut BufReader<TcpStream>) -> String {
    let mut headers = Vec::new();
    loop {
        let mut line = Vec::new();
        reader
            .read_until(b'\n', &mut line)
            .expect("read request header");
        let complete = line == b"\r\n";
        headers.extend_from_slice(&line);
        if complete {
            break;
        }
    }
    let header_text = String::from_utf8(headers).expect("request headers are UTF-8");
    let mut body = vec![0; content_length(&header_text)];
    reader.read_exact(&mut body).expect("read request body");
    header_text + std::str::from_utf8(&body).expect("UTF-8 request")
}

fn content_length(header_text: &str) -> usize {
    header_text
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().expect("valid content length"))
        })
        .unwrap_or(0)
}

fn split_chunks(body: &[u8], cuts: &[usize]) -> Vec<Vec<u8>> {
    let mut chunks = Vec::with_capacity(cuts.len() + 1);
    let mut start = 0;
    for cut in cuts.iter().copied().chain(std::iter::once(body.len())) {
        chunks.push(body[start..cut].to_vec());
        start = cut;
    }
    chunks
}

#[tokio::test]
async fn http_stream_decodes_fragmented_openai_and_anthropic_events()
-> Result<(), Box<dyn std::error::Error>> {
    let client = ByokClient::new()?;
    let credential = test_credential();
    let cases = [
        (
            ProviderFormat::OpenAiCompatible,
            b"data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\ndata: [DONE]\n\n".as_slice(),
            &[14, 47][..],
            "hello",
            expected_header(ProviderFormat::OpenAiCompatible),
        ),
        (
            ProviderFormat::Anthropic,
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".as_slice(),
            &[9, 52, 88][..],
            "hi",
            expected_header(ProviderFormat::Anthropic),
        ),
    ];

    for (format, body, cuts, expected_text, expected_auth) in cases {
        let chunks = split_chunks(body, cuts);
        let (endpoint, headers_receiver, server) = start_server(200, chunks, false);
        let mut stream = client
            .open_stream(request(endpoint, format), CancellationToken::new())
            .await?;
        let mut events = Vec::new();
        while let Some(event) = stream.next_event().await? {
            events.push(event);
        }
        let headers = headers_receiver.recv_timeout(Duration::from_secs(2))?;
        let sent: serde_json::Value =
            serde_json::from_str(headers.split_once("\r\n\r\n").expect("body").1)?;
        assert!(sent.get("top_p").is_none());
        assert!(
            headers
                .split_once("\r\n\r\n")
                .expect("headers")
                .0
                .to_ascii_lowercase()
                .contains(expected_auth)
        );
        assert!(
            events.iter().any(
                |event| matches!(event, ProviderEvent::TextDelta(text) if text == expected_text)
            )
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ProviderEvent::Finished { .. }))
        );
        assert!(server.join().is_ok());
    }
    assert!(!format!("{:?}", ApiKey::new(&credential)).contains(&credential));
    Ok(())
}

#[tokio::test]
async fn http_statuses_keep_their_retry_classification() -> Result<(), Box<dyn std::error::Error>> {
    let client = ByokClient::new()?;
    for (status, retryable, diagnostic) in [
        (429, true, "请求触发速率限制，请降低请求频率后重试。"),
        (500, true, "模型服务暂时异常，请稍后重试。"),
        (502, true, "上游网关响应异常或超时，请稍后重试。"),
        (504, true, "上游网关响应异常或超时，请稍后重试。"),
        (503, true, "模型服务过载，请稍后重试。"),
        (529, true, "模型服务过载，请稍后重试。"),
        (401, false, "鉴权失败，请检查 API 密钥是否有效。"),
        (403, false, "访问被拒绝，请检查账户和模型访问权限。"),
        (400, false, "模型请求失败，请检查服务地址和请求配置。"),
    ] {
        let (endpoint, headers_receiver, server) = start_server(status, Vec::new(), false);
        let result = client
            .open_stream(
                request(endpoint, ProviderFormat::OpenAiCompatible),
                CancellationToken::new(),
            )
            .await;
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("expected HTTP status failure"),
        };
        assert!(matches!(
            &error,
            ByokError::HttpStatus {
                status: actual,
                retryable: actual_retryable
            } if *actual == status && *actual_retryable == retryable
        ));
        assert_eq!(error.to_string(), format!("HTTP {status}，{diagnostic}"));
        assert_eq!(
            format!("{error:?}"),
            format!("HttpStatus {{ status: {status}, retryable: {retryable} }}")
        );
        let _headers = headers_receiver.recv_timeout(Duration::from_secs(2))?;
        assert!(server.join().is_ok());
    }
    Ok(())
}

#[tokio::test]
async fn connection_failure_returns_transport_error() -> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let address = listener.local_addr()?;
    drop(listener);
    let client = ByokClient::new()?;
    let result = client
        .open_stream(
            request(
                format!("http://{address}/stream"),
                ProviderFormat::OpenAiCompatible,
            ),
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(result, Err(ByokError::Transport)));
    Ok(())
}

#[tokio::test]
async fn cancellation_interrupts_a_request_waiting_for_response()
-> Result<(), Box<dyn std::error::Error>> {
    let (endpoint, headers_receiver, server) = start_server(200, Vec::new(), true);
    let client = ByokClient::new()?;
    let cancellation = CancellationToken::new();
    let task_cancellation = cancellation.clone();
    let opening = tokio::spawn(async move {
        client
            .open_stream(
                request(endpoint, ProviderFormat::OpenAiCompatible),
                task_cancellation,
            )
            .await
    });
    let _headers =
        tokio::task::spawn_blocking(move || headers_receiver.recv_timeout(Duration::from_secs(2)))
            .await??;
    cancellation.cancel();
    let result = tokio::time::timeout(Duration::from_secs(2), opening).await??;
    assert!(matches!(result, Err(ByokError::Cancelled)));
    assert!(server.join().is_ok());

    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let client = ByokClient::new()?;
    let result = client
        .open_stream(
            request(
                "http://127.0.0.1:1/stream".into(),
                ProviderFormat::OpenAiCompatible,
            ),
            cancellation,
        )
        .await;
    assert!(matches!(result, Err(ByokError::Cancelled)));
    Ok(())
}
