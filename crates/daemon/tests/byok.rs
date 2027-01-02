use flint_core::{
    ApiKey, ByokClient, CancellationToken, ChatMessage, ChatRequest, MessageRole, ProviderFormat,
};
use flint_daemon::byok::{AskRequest, ByokAskRunner};
use flint_protocol::{Confidence, ModelRole, Payload, TaskState};
use flint_storage::{AskState, History, UsageScope};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

type Test = Result<(), Box<dyn std::error::Error>>;

fn credential() -> String {
    concat!("fixture", "-val", "-01").to_owned()
}

fn request(store: &std::path::Path, endpoint: String, request_id: &str) -> AskRequest {
    AskRequest {
        store: store.to_owned(),
        session_id: "session".into(),
        task_id: "task".into(),
        turn_no: 1,
        user_text: "你好".into(),
        chat: ChatRequest {
            format: ProviderFormat::OpenAiCompatible,
            endpoint,
            api_key: ApiKey::new(credential()),
            request_id: request_id.into(),
            provider: "fixture".into(),
            model: "model".into(),
            role: ModelRole::Planner,
            system: None,
            messages: vec![ChatMessage::new(MessageRole::User, "你好")],
            reasoning_effort: None,
            max_tokens: 32,
        },
        timeout: Duration::from_secs(3),
    }
}

fn server(body: Vec<u8>) -> (String, thread::JoinHandle<()>) {
    server_after(body, Duration::ZERO)
}

fn server_after(body: Vec<u8>, delay: Duration) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let address = listener.local_addr().expect("local address");
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept request");
        read_request(&mut stream);
        thread::sleep(delay);
        stream.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .as_bytes(),
        ).expect("write response headers");
        let _ = stream.write_all(&body);
    });
    (format!("http://{address}/stream"), handle)
}

fn read_request(stream: &mut TcpStream) -> Vec<u8> {
    let mut reader = BufReader::new(stream.try_clone().expect("clone request"));
    let mut headers = Vec::new();
    loop {
        let mut line = Vec::new();
        reader.read_until(b'\n', &mut line).expect("read header");
        assert!(!line.is_empty(), "unexpected EOF before request body");
        let end = line == b"\r\n";
        headers.extend_from_slice(&line);
        if end {
            break;
        }
    }
    let header_text = String::from_utf8(headers).expect("request headers");
    let length = header_text
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().expect("length"))
        })
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).expect("read body");
    body
}

fn full_body() -> Vec<u8> {
    [
        "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":4}}\n\n",
        "data: [DONE]\n\n",
    ]
    .concat()
    .into_bytes()
}

#[test]
fn complete_ask_stream_persists_cumulative_usage_and_answer_once() -> Test {
    let (endpoint, server) = server(full_body());
    let store = tempfile::tempdir()?;
    let request = request(store.path(), endpoint, "request");
    let mut events = Vec::new();
    let report =
        ByokAskRunner::new(ByokClient::new()?).run(request, CancellationToken::new(), |event| {
            events.push(event);
            Ok(())
        })?;
    server.join().expect("server thread");
    assert_eq!(report.state, AskState::Answered);
    assert_eq!(report.answer.as_deref(), Some("你好"));
    assert_eq!(report.usage_updates, 1);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Payload::TextDelta { text } if text == "你好"))
    );
    assert!(events.iter().any(|event| matches!(
        event,
        Payload::TaskStateChanged {
            state: TaskState::Completed
        }
    )));
    let history = History::read_only(store.path())?;
    let turn = history.page("session", None, 1)?.remove(0);
    assert_eq!(turn.ask_state, Some(AskState::Answered));
    assert_eq!(turn.assistant_text, "你好");
    let usage = history.usage_page(UsageScope::Session("session"), None, 5)?;
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].usage.input_tokens, Some(12));
    assert_eq!(usage[0].usage.output_tokens, Some(4));
    assert_eq!(usage[0].usage.confidence, Confidence::Reported);
    Ok(())
}

#[test]
fn truncated_stream_fails_without_publishing_partial_answer() -> Test {
    let (endpoint, server) = server(
        "data: {\"choices\":[{\"delta\":{\"content\":\"半截\"},\"finish_reason\":\"stop\"}]}\n\n"
            .as_bytes()
            .to_vec(),
    );
    let store = tempfile::tempdir()?;
    let request = request(store.path(), endpoint, "request");
    let result =
        ByokAskRunner::new(ByokClient::new()?).run(request, CancellationToken::new(), |_| Ok(()));
    server.join().expect("server thread");
    assert!(result.is_err());
    let history = History::read_only(store.path())?;
    let turn = history.page("session", None, 1)?.remove(0);
    assert_eq!(turn.ask_state, Some(AskState::Failed));
    assert!(turn.assistant_text.is_empty());
    Ok(())
}

// Bound both accept and socket I/O so a missing or stuck client cannot strand join().
fn accept_stalled_request(listener: TcpListener) -> io::Result<TcpStream> {
    listener.set_nonblocking(true)?;
    let until = Instant::now() + Duration::from_secs(10);
    let socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(e),
        }
    };
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    socket.set_write_timeout(Some(Duration::from_secs(5)))?;
    Ok(socket)
}

// Once read_request has consumed the entire request, the next read must see closure.
fn wait_for_disconnect(socket: &mut TcpStream, timeout: Duration) -> io::Result<()> {
    socket.set_read_timeout(Some(timeout))?;
    match socket.read(&mut [0]) {
        Ok(0) => Ok(()),
        Ok(_) => Err(io::Error::other("unexpected bytes after request body")),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
            ) =>
        {
            Ok(())
        }
        Err(e) => Err(e),
    }
}

fn start_partial_stream(socket: &mut TcpStream, header_delay: Duration) -> io::Result<()> {
    read_request(socket);
    thread::sleep(header_delay);
    // A bare CR needs lookahead to rule out CRLF. Even if TCP splits the write,
    // decoding the first delta requires seeing the start of the unfinished frame.
    socket.write_all(
        concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"半截\"}}]}\r\r",
            "data: {\"choices\":[{\"delta\":{\"content\":\"unfinished",
        )
        .as_bytes(),
    )
}

fn run_stalled_ask(
    timeout: Duration,
    expected: AskState,
    serve: impl FnOnce(&mut TcpStream, CancellationToken) -> io::Result<()> + Send,
    mut observe: impl FnMut(Payload) + Send,
) -> Test {
    let store = tempfile::tempdir()?;
    let runner = ByokAskRunner::new(ByokClient::new()?);
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let endpoint = format!("http://{}/stream", listener.local_addr()?);
    let mut request = request(store.path(), endpoint, "request");
    request.timeout = timeout;
    let cancellation = CancellationToken::new();
    let stop = cancellation.clone();
    thread::scope(|scope| {
        let server = scope.spawn(move || serve(&mut accept_stalled_request(listener)?, stop));
        let started = Instant::now();
        let result = runner.run(request, cancellation, |event| {
            observe(event);
            Ok(())
        });
        let elapsed = started.elapsed();
        server.join().expect("server thread")?;
        let report = result?;
        assert_eq!(report.state, expected);
        assert!(report.answer.is_none());
        assert_eq!(report.usage_updates, 0);
        if expected == AskState::TimedOut {
            assert!(elapsed >= timeout, "deadline fired early after {elapsed:?}");
        }
        let history = History::read_only(store.path())?;
        let turn = history.page("session", None, 1)?.remove(0);
        assert_eq!(turn.ask_state, Some(expected));
        assert!(turn.assistant_text.is_empty());
        Ok(())
    })
}

#[test]
fn connection_and_stream_share_one_deadline() -> Test {
    run_stalled_ask(
        Duration::from_millis(150),
        AskState::TimedOut,
        |socket, _| {
            // Only this deadline can cut the request short, even before the first header.
            socket.set_read_timeout(Some(Duration::from_secs(2)))?;
            match io::copy(socket, &mut io::sink()) {
                Ok(_) => Ok(()),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::UnexpectedEof
                            | io::ErrorKind::BrokenPipe
                            | io::ErrorKind::ConnectionReset
                            | io::ErrorKind::ConnectionAborted
                    ) =>
                {
                    Ok(())
                }
                Err(e) => Err(e),
            }
        },
        |_| {},
    )
}

#[test]
fn stalled_stream_uses_only_the_remaining_deadline() -> Test {
    let mut events = Vec::new();
    run_stalled_ask(
        Duration::from_secs(2),
        AskState::TimedOut,
        |socket, _| {
            // Spend half the budget before headers. Allow 500 ms of scheduling
            // slack, but fail if reading the body gets a fresh two seconds.
            start_partial_stream(socket, Duration::from_secs(1))?;
            wait_for_disconnect(socket, Duration::from_millis(1500))
        },
        |event| events.push(event),
    )?;
    assert!(matches!(
        events.as_slice(),
        [
            Payload::TaskStateChanged { state: TaskState::Running },
            Payload::TextDelta { text },
            Payload::Error { code, .. },
            Payload::TaskStateChanged { state: TaskState::Failed },
        ] if text == "半截" && code == "ask_timeout"
    ));
    Ok(())
}

#[test]
fn cancelling_mid_stream_closes_the_connection_without_publishing() -> Test {
    let (received, delta) = mpsc::channel();
    let mut events = Vec::new();
    run_stalled_ask(
        Duration::from_secs(10),
        AskState::Cancelled,
        move |socket, stop| {
            start_partial_stream(socket, Duration::ZERO)?;
            delta
                .recv_timeout(Duration::from_secs(5))
                .map_err(io::Error::other)?;
            stop.cancel();
            wait_for_disconnect(socket, Duration::from_secs(2))
        },
        |event| {
            if matches!(event, Payload::TextDelta { .. }) {
                received.send(()).expect("notify server of first delta");
            }
            events.push(event);
        },
    )?;
    assert!(matches!(
        events.as_slice(),
        [
            Payload::TaskStateChanged { state: TaskState::Running },
            Payload::TextDelta { text },
            Payload::TaskStateChanged { state: TaskState::Cancelled },
        ] if text == "半截"
    ));
    Ok(())
}

#[test]
fn cancelling_before_response_headers_is_not_a_transport_failure() -> Test {
    let mut states = Vec::new();
    run_stalled_ask(
        Duration::from_secs(3),
        AskState::Cancelled,
        |socket, stop| {
            read_request(socket);
            stop.cancel();
            wait_for_disconnect(socket, Duration::from_secs(4))
        },
        |event| {
            if let Payload::TaskStateChanged { state } = event {
                states.push(state);
            }
        },
    )?;
    assert_eq!(states, [TaskState::Running, TaskState::Cancelled]);
    Ok(())
}

#[test]
fn untrusted_provider_diagnostics_never_reach_the_event_sink() -> Test {
    let (endpoint, server) = server(
        b"data: {\"error\":{\"type\":\"raw-kind\",\"message\":\"raw-diagnostic\"}}\n\n".to_vec(),
    );
    let dir = tempfile::tempdir()?;
    let request = request(dir.path(), endpoint, "error");
    let mut events = Vec::new();
    let result =
        ByokAskRunner::new(ByokClient::new()?).run(request, CancellationToken::new(), |event| {
            events.push(event);
            Ok(())
        });
    server.join().expect("server thread");
    assert_eq!(result?.state, AskState::Failed);
    assert!(
        matches!(events.as_slice(), [Payload::TaskStateChanged { state: TaskState::Running },
        Payload::Error { code, message, .. }, Payload::TaskStateChanged { state: TaskState::Failed }]
        if !code.contains("raw-kind") && !message.contains("raw-diagnostic"))
    );
    Ok(())
}

#[path = "byok/desktop.rs"]
mod desktop;
#[path = "byok/host.rs"]
mod host;
