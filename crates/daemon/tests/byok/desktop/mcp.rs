use super::*;
use flint_protocol::{McpServer, McpServerStatus, ShortcutBinding};
use std::{io::Read, net::TcpStream, time::Instant};

#[path = "mcp_policy.rs"]
mod policy;
#[path = "workbench.rs"]
mod workbench;

fn propose(
    client: &mut LocalHistoryClient,
    program: &Path,
    read_only: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    let server = McpServer {
        id: "calc".into(),
        workspace_id: (!read_only).then_some(1),
        program: program.to_str().ok_or("path")?.into(),
        arguments: vec!["--stdio".into()],
        read_only,
        endpoint: None,
    };
    let Reply::McpApproval {
        request_id,
        server,
        digest,
        ..
    } = client.command(&Command::RegisterMcp { server })?
    else {
        panic!("registration must be reviewed")
    };
    assert_eq!(server.read_only, read_only);
    assert_eq!(digest.len(), 64);
    Ok(request_id)
}

fn calculator(bin: &Path) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    static CALCULATOR: LazyLock<Fixture> =
        LazyLock::new(|| Fixture::compile("tests/fixtures/mcp.rs"));
    fs::create_dir(bin)?;
    let program = bin.join("calculator.exe");
    CALCULATOR.install(&program)?;
    Ok(fs::canonicalize(program)?)
}

fn sse_server(url: &str, read_only: bool) -> McpServer {
    McpServer {
        id: "local".into(),
        workspace_id: Some(1),
        program: String::new(),
        arguments: vec![],
        read_only,
        endpoint: Some(url.into()),
    }
}

fn propose_sse(
    client: &mut LocalHistoryClient,
    url: &str,
    read_only: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    let server = sse_server(url, read_only);
    let Reply::McpApproval {
        request_id,
        server,
        risk,
        expires_at_ms,
        digest,
    } = client.command(&Command::RegisterMcp { server })?
    else {
        panic!("expected SSE review")
    };
    assert_eq!(server.id, "local");
    assert_eq!(server.endpoint.as_deref(), Some(url));
    assert!(digest == blake3::hash(url.as_bytes()).to_hex().as_str());
    assert_eq!(server.read_only, read_only);
    assert!(risk.contains("回环"));
    assert!(expires_at_ms.0 > 0);
    Ok(request_id)
}

pub(super) fn accept_local(listener: &TcpListener) -> std::io::Result<TcpStream> {
    let end = Instant::now() + Duration::from_secs(10);
    listener.set_nonblocking(true)?;
    let socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < end => {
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

fn mcp_http(listener: &TcpListener, line: &[u8]) -> std::io::Result<(TcpStream, Vec<u8>)> {
    let mut socket = accept_local(listener)?;
    let mut actual = vec![0; line.len()];
    socket.read_exact(&mut actual)?;
    assert!(actual == line, "unexpected MCP method or route");
    let mut reader = std::io::BufReader::new(&socket);
    let mut length = 0;
    loop {
        use std::io::BufRead;
        let mut header = String::new();
        assert!(reader.read_line(&mut header)? > 0);
        if header == "\r\n" {
            break;
        }
        let (name, value) = header.split_once(':').expect("HTTP header");
        match name.to_ascii_lowercase().as_str() {
            "host" => assert_eq!(value.trim(), listener.local_addr()?.to_string()),
            "content-length" => length = value.trim().parse::<usize>().expect("length"),
            "accept" | "content-type" => {}
            _ => panic!("unexpected header on MCP transport"),
        }
    }
    assert!(length <= 65536);
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    assert!(!String::from_utf8_lossy(&body).contains(&credential()));
    Ok((socket, body))
}

pub(super) fn no_connection(listener: &TcpListener) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    Ok(())
}

fn assert_closed(mut stream: TcpStream) -> std::io::Result<()> {
    use std::io::ErrorKind;
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    // Dropping a live SSE response can reset the socket if chunk framing
    // is still in flight. Both reset and EOF prove the peer disconnected.
    match stream.read(&mut [0]) {
        Ok(0) => Ok(()),
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
            ) =>
        {
            Ok(())
        }
        Err(e) => Err(e),
        Ok(_) => panic!("unexpected data on the closing MCP stream"),
    }
}

fn model_reply(listener: &TcpListener, response: &[u8]) -> std::io::Result<Value> {
    let mut socket = accept_local(listener)?;
    let body = serde_json::from_slice(&read_request(&mut socket))?;
    reply_sse(&mut socket, response);
    Ok(body)
}

fn event_chunk(stream: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
    write!(stream, "{:x}\r\n", data.len())?;
    stream.write_all(data)?;
    stream.write_all(b"\r\n")
}

fn sse_discovery(listener: &TcpListener) -> std::io::Result<TcpStream> {
    sse_discovery_with(listener, json!([]))
}

fn sse_discovery_with(listener: &TcpListener, first_page: Value) -> std::io::Result<TcpStream> {
    let (mut stream, body) = mcp_http(listener, b"GET /sse HTTP/1.1\r\n")?;
    assert!(body.is_empty());
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nTransfer-Encoding: chunked\r\n\r\n")?;
    event_chunk(&mut stream, b": hello\r\nretry: 5000\r\n\r\nevent: end")?;
    let address = listener.local_addr()?;
    let origin = if address.is_ipv6() {
        format!("http://{address}")
    } else {
        String::new()
    };
    let route = format!("point\r\ndata: {origin}/messages?slot=1\r\n\r\n");
    event_chunk(&mut stream, route.as_bytes())?;
    for (method, id) in [
        ("initialize", 1),
        ("notifications/initialized", 0),
        ("tools/list", 2),
        ("tools/list", 3),
    ] {
        let (mut post, body) = mcp_http(listener, b"POST /messages?slot=1 HTTP/1.1\r\n")?;
        let request: Value = serde_json::from_slice(&body)?;
        assert_eq!(request["jsonrpc"], "2.0");
        assert_eq!(request["method"], method);
        if id != 2 {
            accepted(&mut post)?;
        }
        let result = match id {
            0 => {
                assert!(request.get("id").is_none());
                continue;
            }
            1 => json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{}},
                "serverInfo":{"name":"fixture","version":"1"}}),
            2 => {
                // Real peers can emit progress and finish a large result before
                // acknowledging the POST. Both connections must keep draining.
                event_chunk(
                    &mut stream,
                    b"data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n",
                )?;
                json!({"tools":first_page,"nextCursor":"more","_meta":{"padding":"x".repeat(512 * 1024)}})
            }
            _ => {
                assert_eq!(request["params"]["cursor"], "more");
                json!({"tools":[{"name":"echo","description":"回环",
                    "inputSchema":{"type":"object","properties":{"n":{"type":"integer"}}},
                    "annotations":{"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false}}]})
            }
        };
        assert_eq!(request["id"], id);
        sse_reply(&mut stream, id, result)?;
        if id == 2 {
            accepted(&mut post)?;
        }
    }
    Ok(stream)
}

fn accepted(socket: &mut TcpStream) -> std::io::Result<()> {
    socket.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
}

fn sse_request(listener: &TcpListener) -> std::io::Result<Value> {
    let (mut socket, body) = mcp_http(listener, b"POST /messages?slot=1 HTTP/1.1\r\n")?;
    let request: Value = serde_json::from_slice(&body)?;
    assert_eq!(request["jsonrpc"], "2.0");
    accepted(&mut socket)?;
    Ok(request)
}

fn sse_reply(stream: &mut TcpStream, id: u32, result: Value) -> std::io::Result<()> {
    let message = json!({"jsonrpc":"2.0","id":id,"result":result});
    let frame = format!("event: message\ndata: {message}\n\n");
    let split = frame.find('回').map_or(frame.len() / 2, |i| i + 1);
    let (a, b) = frame.as_bytes().split_at(split);
    event_chunk(stream, a)?;
    event_chunk(stream, b)
}

fn approve(request_id: String) -> Command {
    Command::ResolveMcp {
        request_id,
        approved: true,
    }
}

#[test]
fn sse_registration_is_offline_single_use_and_connection_bound() -> Test {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("store");
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let url = format!("http://{}/sse", listener.local_addr()?);
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    client.command(&Command::AddWorkspace {
        root_path: root.to_string_lossy().into_owned(),
    })?;
    for bad in [
        "http://192.0.2.1:80/sse",
        "http://localhost:80/sse",
        "http://[::1]:80/sse?q",
        "https://127.0.0.1:443/sse",
        "http://@127.0.0.1:80/sse",
    ] {
        assert!(
            client
                .command(&Command::RegisterMcp {
                    server: sse_server(bad, false)
                })
                .is_err()
        );
    }
    let mut mixed = sse_server(&url, false);
    mixed.arguments.push("--stdio".into());
    assert!(
        client
            .command(&Command::RegisterMcp { server: mixed })
            .is_err()
    );
    let mut mixed = sse_server(&url, false);
    mixed.program = "program".into();
    assert!(
        client
            .command(&Command::RegisterMcp { server: mixed })
            .is_err()
    );

    let denied = propose_sse(&mut client, &url, false)?;
    client.command(&Command::ResolveMcp {
        request_id: denied.clone(),
        approved: false,
    })?;
    assert!(client.command(&approve(denied)).is_err());
    let pending_id = propose_sse(&mut client, &url, true)?;
    let pending = approve(pending_id.clone());
    let mut other = LocalHistoryClient::connect(server.endpoint())?;
    assert!(other.command(&pending).is_err());
    assert!(
        other
            .command(&Command::RegisterMcp {
                server: sse_server(&url, false)
            })
            .is_err()
    );
    drop(client);
    assert!(other.command(&pending).is_err());
    // EOF and the other connection's requests are scheduled independently.
    // A rejected foreign reply doesn't tell us whether the owner is gone.
    let audit = flint_storage::History::read_only(&store)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some((reason, _)) = audit.permission_revocation(&pending_id)? {
            assert_eq!(reason, flint_storage::PermissionRevocation::Disconnected);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "MCP owner disconnect not observed"
        );
        // Drive desktop maintenance without attempting to register or approve.
        assert!(
            matches!(other.command(&Command::McpServers {})?, Reply::McpServers { servers } if servers.is_empty())
        );
        thread::sleep(Duration::from_millis(5));
    }
    drop(audit);
    assert!(other.command(&pending).is_err());
    let interrupted = approve(propose_sse(&mut other, &url, false)?);
    server.shutdown()?;
    drop(other);

    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    assert!(client.command(&interrupted).is_err());
    assert!(
        matches!(client.command(&Command::McpServers {})?, Reply::McpServers {servers} if servers.is_empty())
    );
    let grant = approve(propose_sse(&mut client, &url, false)?);
    client.command(&grant)?;
    assert!(client.command(&grant).is_err());
    assert!(
        client
            .command(&Command::RegisterMcp {
                server: sse_server(&url, true)
            })
            .is_err()
    );
    client.command(&Command::RemoveMcp { id: "local".into() })?;
    assert!(client.command(&grant).is_err());
    no_connection(&listener)?;
    drop(client);
    server.shutdown()?;
    temp.close()?;
    Ok(())
}

#[test]
fn sse_discovery_never_follows_redirects_or_a_cross_port_route() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let model = TcpListener::bind(("127.0.0.1", 0))?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let trap = TcpListener::bind(("127.0.0.1", 0))?;
    let url = format!("http://{}/sse", listener.local_addr()?);
    let other = format!("http://{}/other", trap.local_addr()?);
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let session = workspace(&mut client, &root, &model)?;
    let grant = approve(propose_sse(&mut client, &url, false)?);
    client.command(&grant)?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    for turn in ["redirect", "port", "post", "bad-id", "route-change"] {
        client.command(&send(&session, turn, "test"))?;
        let (mut stream, _) = mcp_http(&listener, b"GET /sse HTTP/1.1\r\n")?;
        let location =
            format!("Location: {other}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        if turn == "redirect" {
            write!(stream, "HTTP/1.1 302 Found\r\n{location}")?;
        } else {
            let route = if turn == "port" {
                &other
            } else {
                "/messages?slot=1"
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: {route}\n\n"
            )?;
            if turn == "post" {
                let (mut socket, _) = mcp_http(&listener, b"POST /messages?slot=1 HTTP/1.1\r\n")?;
                write!(socket, "HTTP/1.1 307 Temporary Redirect\r\n{location}")?;
            } else if turn != "port" {
                assert_eq!(sse_request(&listener)?["method"], "initialize");
                if turn == "route-change" {
                    write!(stream, "event: endpoint\ndata: {other}\n\n")?;
                } else {
                    let reply = json!({"jsonrpc":"2.0","id":2,"result":{"protocolVersion":"2024-11-05",
                        "capabilities":{"tools":{}},"serverInfo":{"name":"fixture"}}});
                    write!(stream, "data: {reply}\n\n")?;
                }
            }
        }
        let mut failed = false;
        workflow(&mut client, &mut cursor, |event| {
            if let Payload::Error {
                code,
                message,
                retryable,
            } = &event
            {
                assert!(!message.contains(&other));
                failed |= code == "mcp_discovery_failed" && !retryable;
            }
            matches!(
                event,
                Payload::TaskStateChanged {
                    state: TaskState::Failed
                }
            )
        })?;
        assert!(failed);
        no_connection(&trap)?;
        no_connection(&model)?;
        no_connection(&listener)?;
    }
    drop(client);
    server.shutdown()?;
    temp.close()?;
    Ok(())
}

#[test]
fn sse_reviewed_service_survives_restart_and_dispatches_paged_tool() -> Test {
    reviewed_service("127.0.0.1")
}

#[test]
fn sse_ipv6_accepts_an_absolute_same_origin_message_route() -> Test {
    reviewed_service("::1")
}

fn reviewed_service(host: &str) -> Test {
    const NAME: &str = "mcp__local__echo";
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("store");
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let model = TcpListener::bind(("127.0.0.1", 0))?;
    let listener = TcpListener::bind((host, 0))?;
    let url = format!("http://{}/sse", listener.local_addr()?);
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let session = workspace(&mut client, &root, &model)?;
    let request_id = propose_sse(&mut client, &url, false)?;
    client.command(&Command::ResolveMcp {
        request_id,
        approved: true,
    })?;
    drop(client);
    server.shutdown()?;

    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let Reply::McpServers { servers } = client.command(&Command::McpServers {})? else {
        panic!("expected registered SSE service")
    };
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0].endpoint.as_deref(), Some(url.as_str()));
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    client.command(&send(&session, "review", "test"))?;
    let mut stream = sse_discovery(&listener)?;
    let request = model_reply(&model, &calls(&[(NAME, json!({"n":4097}))]))?;
    assert!(has_tool(&request, NAME));
    let mut ticket = None;
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::ApprovalRequested {
            request_id,
            operation,
            target,
            arguments,
            ..
        } = event
        {
            assert_eq!(operation, NAME);
            assert_eq!(target, url);
            assert!(arguments.contains(&json!({"n":4097}).to_string()));
            ticket = Some(request_id);
            return true;
        }
        false
    })?;
    no_connection(&listener)?;
    let allow = Command::Control {
        session_id: session.clone(),
        command: BackendControl::Reply {
            task_id: "review".into(),
            request_id: ticket.expect("tool approval"),
            approved: true,
        },
    };
    client.command(&allow)?;
    assert!(client.command(&allow).is_err());
    let call = sse_request(&listener)?;
    assert_eq!(call["method"], "tools/call");
    assert_eq!(call["id"], 4);
    assert_eq!(
        call["params"],
        json!({"name":"echo","arguments":{"n":4097}})
    );
    sse_reply(
        &mut stream,
        4,
        json!({"content":[{"type":"text","text":"x".repeat(4097)}]}),
    )?;
    stream.write_all(b"0\r\n\r\n")?;
    let result = model_reply(&model, &full_body())?;
    let messages = result["messages"].as_array().expect("messages");
    assert_eq!(
        messages.last().expect("tool result")["content"],
        "x".repeat(4097)
    );
    let mut external = false;
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::BlobRef { call_id, blob } = &event {
            assert_eq!(call_id, "tool-1");
            assert_eq!(blob.bytes.0, 4097);
            external = true;
        }
        if let Payload::ToolCompleted {
            success, output, ..
        } = &event
        {
            assert!(*success && output.is_none());
        }
        completed(event)
    })?;
    assert!(external);
    assert!(
        matches!(client.command(&read(&session,"review","tool-1",0))?,
        Reply::ArtifactPage{text,..} if text == "x".repeat(4097))
    );
    no_connection(&listener)?;
    drop(client);
    server.shutdown()?;
    temp.close()?;
    Ok(())
}

#[test]
fn sse_read_only_filters_private_input_denies_free_text_and_cancels_in_flight() -> Test {
    const NAME: &str = "mcp__local__echo";
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let model = TcpListener::bind(("127.0.0.1", 0))?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let url = format!("http://{}/sse", listener.local_addr()?);
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let session = workspace(&mut client, &root, &model)?;
    let grant = approve(propose_sse(&mut client, &url, true)?);
    client.command(&grant)?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    client.command(&send(&session, "readonly", "test"))?;
    let mut stream = sse_discovery(&listener)?;
    let canonical = fs::canonicalize(&root)?;
    let root = dunce::simplified(&canonical);
    let path = root.to_string_lossy().replace('\\', "/").to_uppercase();
    let request = model_reply(
        &model,
        &calls(&[
            (NAME, json!({"nested":[{(path):false}]})),
            (NAME, json!({"n":[root]})),
            (NAME, json!({"n":credential()})),
            (NAME, json!({"n":"free"})),
            (NAME, json!({"n":4096})),
        ]),
    )?;
    assert!(has_tool(&request, NAME));
    let mut ticket = None;
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::ApprovalRequested {
            request_id,
            call_id,
            operation,
            target,
            arguments,
            ..
        } = event
        {
            assert_eq!(operation, NAME);
            assert_eq!(call_id, "tool-4");
            assert_eq!(target, url);
            assert!(arguments.contains(&json!({"n":"free"}).to_string()));
            ticket = Some(request_id);
            return true;
        }
        false
    })?;
    no_connection(&listener)?;
    let deny = Command::Control {
        session_id: session.clone(),
        command: BackendControl::Reply {
            task_id: "readonly".into(),
            request_id: ticket.ok_or("missing approval")?,
            approved: false,
        },
    };
    client.command(&deny)?;
    assert!(client.command(&deny).is_err());
    let call = sse_request(&listener)?;
    assert_eq!(call["method"], "tools/call");
    assert_eq!(call["id"], 4);
    assert_eq!(
        call["params"],
        json!({"name":"echo","arguments":{"n":4096}})
    );
    sse_reply(
        &mut stream,
        4,
        json!({"content":[{"type":"text","text":"x".repeat(4096)}]}),
    )?;
    let result = model_reply(&model, &full_body())?;
    let messages = result["messages"]
        .as_array()
        .ok_or("missing tool outputs")?;
    let outputs = &messages[messages.len() - 5..];
    assert!(outputs[..4].iter().all(|m| {
        m["content"]
            .as_str()
            .is_some_and(|s| s.contains("MCP operation refused."))
    }));
    assert_eq!(outputs[4]["content"], "x".repeat(4096));
    let mut inline = false;
    workflow(&mut client, &mut cursor, |event| {
        assert!(!matches!(
            event,
            Payload::BlobRef { .. } | Payload::ApprovalRequested { .. }
        ));
        if let Payload::ToolCompleted {
            success: true,
            output: Some(text),
            ..
        } = &event
        {
            inline = text.as_str().len() == 4096;
        }
        completed(event)
    })?;
    assert!(inline);
    assert_closed(stream)?;

    client.command(&send(&session, "stop", "test"))?;
    let mut stream = sse_discovery(&listener)?;
    model_reply(&model, &calls(&[(NAME, json!({"n":0}))]))?;
    let call = sse_request(&listener)?;
    assert_eq!(call["method"], "tools/call");
    event_chunk(&mut stream, b"event: message\ndata: {")?;
    let start = Instant::now();
    client.command(&Command::Control {
        session_id: session.clone(),
        command: BackendControl::Cancel {
            task_id: "stop".into(),
        },
    })?;
    workflow(&mut client, &mut cursor, |event| {
        assert!(!matches!(
            event,
            Payload::ApprovalRequested { .. } | Payload::ToolCompleted { .. }
        ));
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Cancelled
            }
        )
    })?;
    assert_closed(stream)?;
    assert!(start.elapsed() < Duration::from_secs(5));
    no_connection(&listener)?;
    no_connection(&model)?;
    drop(client);
    server.shutdown()?;
    temp.close()?;
    Ok(())
}

#[test]
fn stdio_reviews_pin_discovery_calls_blobs_and_cancel_the_tree() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let bin = temp.path().join("bin");
    let program = calculator(&bin)?;
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let approve = |request_id| Command::ResolveMcp {
        request_id,
        approved: true,
    };
    let stale = approve(propose(&mut client, &program, false)?);
    let mut other = LocalHistoryClient::connect(server.endpoint())?;
    assert!(other.command(&stale).is_err());
    drop(other);
    let bytes = fs::metadata(&program)?.len();
    fs::OpenOptions::new()
        .append(true)
        .open(&program)?
        .write_all(b"changed")?;
    assert!(client.command(&stale).is_err());
    fs::OpenOptions::new()
        .write(true)
        .open(&program)?
        .set_len(bytes)?;
    let request_id = propose(&mut client, &program, false)?;
    client.command(&Command::ResolveMcp {
        request_id,
        approved: false,
    })?;
    assert!(
        matches!(client.command(&Command::McpServers{})?,Reply::McpServers{servers} if servers.is_empty())
    );
    let register = approve(propose(&mut client, &program, false)?);
    client.command(&register)?;
    assert!(client.command(&register).is_err());
    let inspect = Command::InspectMcpServer { id: "calc".into() };
    let Reply::McpServerHealth { health } = client.command(&inspect)? else {
        panic!("expected stdio health")
    };
    assert_eq!(
        health.status,
        McpServerStatus::Online,
        "stdio probe failed: {:?}",
        health.last_error
    );
    assert_eq!(health.tools[0].name, "echo");
    assert!(!bin.join("calls").exists());
    fs::OpenOptions::new()
        .append(true)
        .open(&program)?
        .write_all(b"changed")?;
    let Reply::McpServerHealth { health } = client.command(&inspect)? else {
        panic!("expected changed image status")
    };
    assert_eq!(health.status, McpServerStatus::ConfigError);
    assert!(health.tools.is_empty());
    assert!(
        !health
            .last_error
            .ok_or("missing config error")?
            .contains("calculator.exe")
    );
    fs::OpenOptions::new()
        .write(true)
        .open(&program)?
        .set_len(bytes)?;
    drop(client);
    server.shutdown()?;

    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    assert!(
        matches!(client.command(&Command::McpServers{})?,Reply::McpServers{servers} if servers.len()==1)
    );
    const NAME: &str = "mcp__calc__echo";
    let worker = thread::spawn(move || {
        let first = respond(
            &listener,
            &calls(&[(NAME, json!({"n":7})), (NAME, json!({"n":4097}))]),
        );
        assert!(has_tool(&first, NAME));
        let result = respond(&listener, &full_body());
        let messages = result["messages"].as_array().expect("replayed messages");
        assert!(
            !messages[messages.len() - 2]["content"]
                .as_str()
                .expect("refused result")
                .contains("xxxxxxx")
        );
        assert_eq!(
            messages.last().expect("approved result")["content"],
            "x".repeat(4097)
        );
        respond(&listener, &calls(&[(NAME, json!({"n":4096}))]));
        respond(&listener, &full_body());
        respond(&listener, &calls(&[(NAME, json!({"n":0}))]));
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    client.command(&send(&session, "once", "test"))?;
    for (approved, n) in [(false, 7), (true, 4097)] {
        let mut ticket = None;
        workflow(&mut client, &mut cursor, |event| {
            if let Payload::ApprovalRequested {
                request_id,
                operation,
                target,
                arguments,
                ..
            } = event
            {
                assert_eq!(operation, NAME);
                assert!(target.ends_with("calculator.exe"));
                assert!(arguments.contains(&json!({"n":n}).to_string()));
                ticket = Some(request_id);
                return true;
            }
            false
        })?;
        assert!(!bin.join("calls").exists());
        let reply = Command::Control {
            session_id: session.clone(),
            command: BackendControl::Reply {
                task_id: "once".into(),
                request_id: ticket.expect("MCP approval"),
                approved,
            },
        };
        client.command(&reply)?;
        assert!(client.command(&reply).is_err());
    }
    let mut external = false;
    workflow(&mut client, &mut cursor, |event| {
        external |= matches!(event, Payload::BlobRef { .. });
        completed(event)
    })?;
    assert!(external);
    assert_eq!(fs::metadata(bin.join("calls"))?.len(), 1);
    assert!(
        matches!(client.command(&read(&session,"once","tool-2",0))?,Reply::ArtifactPage{text,..} if text.len()==4097)
    );
    client.command(&Command::RemoveMcp { id: "calc".into() })?;
    let global = approve(propose(&mut client, &program, true)?);
    client.command(&global)?;
    client.command(&send(&session, "readonly", "test"))?;
    workflow(&mut client, &mut cursor, |event| {
        assert!(!matches!(
            event,
            Payload::ApprovalRequested { .. } | Payload::BlobRef { .. }
        ));
        completed(event)
    })?;
    client.command(&send(&session, "stop", "test"))?;
    let until = Instant::now() + Duration::from_secs(8);
    let address = loop {
        if let Ok(port) = fs::read_to_string(bin.join("port"))
            && !port.is_empty()
        {
            break port;
        }
        assert!(
            Instant::now() < until,
            "descendant did not start calls={:?} child={:?} socket={:?}",
            fs::metadata(bin.join("calls")).ok().map(|m| m.len()),
            fs::read_to_string(bin.join("child-error")).ok(),
            fs::read_to_string(bin.join("socket-error")).ok()
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert!(TcpListener::bind(&address).is_err());
    client.command(&Command::Control {
        session_id: session.clone(),
        command: BackendControl::Cancel {
            task_id: "stop".into(),
        },
    })?;
    workflow(&mut client, &mut cursor, |event| {
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Cancelled
            }
        )
    })?;
    let _released = TcpListener::bind(address)?;
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn templates_merge_by_name_and_shortcuts_survive_restart() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    let store = temp.path().join("store");
    let local = root.join(".flint/prompts");
    let global = store.join("prompts");
    fs::create_dir_all(&local)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    fs::create_dir_all(&global)?;
    fs::write(local.join("review.md"), "本地")?;
    fs::write(global.join("review.md"), "默认")?;
    fs::write(global.join("check.md"), "检查")?;
    fs::write(local.join("ignore.txt"), "ignore")?;
    client.command(&Command::AddWorkspace {
        root_path: root.to_string_lossy().into_owned(),
    })?;
    let query = Command::PromptTemplates {
        workspace_id: Some(1),
    };
    let Reply::PromptTemplates { templates } = client.command(&query)? else {
        panic!("templates")
    };
    assert_eq!(templates.len(), 2);
    assert_eq!(templates[0].name, "check");
    assert_eq!(templates[1].content, "本地");
    assert_eq!(templates[1].workspace_id, Some(1));
    fs::hard_link(global.join("check.md"), local.join("alias.md"))?;
    assert!(client.command(&query).is_err());
    let shortcut = |action: &str, chord: &str| ShortcutBinding {
        action: action.into(),
        chord: chord.into(),
    };
    client.command(&Command::SetShortcuts {
        shortcuts: Some(vec![shortcut("search", "Ctrl+K")]),
    })?;
    assert!(
        client
            .command(&Command::SetShortcuts {
                shortcuts: Some(vec![shortcut("one", "Ctrl+K"), shortcut("two", "ctrl+k")])
            })
            .is_err()
    );
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    assert!(
        matches!(client.command(&Command::Sessions{before:None,archived:None})?,Reply::Sessions{settings,..} if settings.shortcuts.as_ref().is_some_and(|s|s.len()==1 && s[0].chord=="Ctrl+K"))
    );
    drop(client);
    server.shutdown()?;
    Ok(())
}
