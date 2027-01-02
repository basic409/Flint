use super::*;
use flint_protocol::{McpServerHealth, McpServerStatus};

const ECHO: &str = "mcp__local__echo";
const RESET: &str = "mcp__local__reset";

fn inspect(client: &mut LocalHistoryClient) -> Result<McpServerHealth, Box<dyn std::error::Error>> {
    let Reply::McpServerHealth { health } =
        client.command(&Command::InspectMcpServer { id: "local".into() })?
    else {
        panic!("expected MCP health")
    };
    assert_eq!(health.id, "local");
    Ok(health)
}

fn policy(names: &[&str]) -> Command {
    Command::SetMcpToolPolicy {
        server_id: "local".into(),
        disabled_tools: names.iter().map(|s| s.to_string()).collect(),
    }
}

fn discovery(listener: &TcpListener) -> std::io::Result<TcpStream> {
    sse_discovery_with(
        listener,
        json!([{
            "name":"reset", "description":"重置", "inputSchema":{"type":"object"}
        }]),
    )
}

fn assert_closed(mut stream: TcpStream) -> std::io::Result<()> {
    use std::io::ErrorKind;
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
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
        Ok(_) => panic!("unexpected data after discovery"),
    }
}

fn probe(client: &mut LocalHistoryClient, listener: &TcpListener, enabled: bool) -> Test {
    let health = thread::scope(|scope| {
        let service = scope.spawn(|| discovery(listener));
        let result = inspect(client);
        assert_closed(service.join().expect("discovery")?)?;
        no_connection(listener)?;
        result
    })?;
    assert_eq!(health.status, McpServerStatus::Online);
    assert!(health.latency_ms.is_some() && health.last_error.is_none());
    assert_eq!(health.tool_count, 2);
    let [echo, reset] = health.tools.as_slice() else {
        panic!("expected both pages")
    };
    assert_eq!(echo.name, "echo");
    assert!(echo.read_only_hint && echo.enabled);
    assert_eq!(echo.description, "回环");
    assert_eq!(reset.name, "reset");
    assert!(!reset.read_only_hint);
    assert_eq!(reset.enabled, enabled);
    if enabled {
        assert!(health.disabled_tools.is_empty());
    } else {
        assert_eq!(health.disabled_tools, ["reset"]);
    }
    Ok(())
}

fn pending_approval(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    expected: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut pending = None;
    workflow(client, cursor, |event| {
        if let Payload::ApprovalRequested {
            request_id,
            operation,
            ..
        } = event
        {
            assert_eq!(operation, expected);
            pending = Some(request_id);
            return true;
        }
        false
    })?;
    pending.ok_or_else(|| "missing approval".into())
}

fn assert_blocked(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    request_id: &str,
    result: &Value,
) -> Test {
    let messages = result["messages"].as_array().ok_or("missing results")?;
    for message in &messages[messages.len() - 2..] {
        assert_eq!(message["role"], "tool");
        assert!(
            message["content"]
                .as_str()
                .is_some_and(|s| s.contains("MCP tool disabled"))
        );
    }
    let mut resolved = false;
    workflow(client, cursor, |event| {
        match &event {
            Payload::ApprovalResolved {
                request_id: id,
                approved,
            } => {
                assert_eq!(id, request_id);
                assert!(!approved);
                resolved = true;
            }
            Payload::ApprovalRequested { .. } => panic!("unexpected approval"),
            Payload::ToolCompleted { success, .. } => assert!(!success),
            _ => {}
        }
        completed(event)
    })?;
    assert!(resolved);
    Ok(())
}

#[test]
fn probe_and_per_tool_policy_survive_restart_and_block_forced_calls() -> Test {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("store");
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let model = TcpListener::bind(("127.0.0.1", 0))?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let url = format!("http://{}/sse", listener.local_addr()?);
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let session = workspace(&mut client, &root, &model)?;
    assert!(inspect(&mut client).is_err());
    let grant = approve(propose_sse(&mut client, &url, false)?);
    assert_eq!(
        inspect(&mut client)?.status,
        McpServerStatus::PendingApproval
    );
    assert!(client.command(&policy(&["echo"])).is_err());
    no_connection(&listener)?;
    client.command(&grant)?;
    probe(&mut client, &listener, true)?;
    client.command(&policy(&["reset", "reset"]))?;
    probe(&mut client, &listener, false)?;
    client.command(&policy(&["reset"]))?;
    for name in [
        "",
        "bad name",
        "reset ",
        " reset",
        "reset\t",
        &"a".repeat(53),
    ] {
        assert!(client.command(&policy(&[name])).is_err());
    }
    assert!(client.command(&policy(&["echo"; 257])).is_err());
    no_connection(&listener)?;
    drop(client);
    server.shutdown()?;

    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    probe(&mut client, &listener, false)?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    client.command(&send(&session, "disabled", "test"))?;
    let _stream = discovery(&listener)?;
    let request = model_reply(&model, &calls(&[(RESET, json!({})), (ECHO, json!({}))]))?;
    assert!(!has_tool(&request, RESET));
    assert!(has_tool(&request, ECHO));
    // The forced reset must not even reach approval. Disable echo during its review.
    let request_id = pending_approval(&mut client, &mut cursor, ECHO)?;
    client.command(&policy(&["echo", "reset"]))?;
    client.command(&Command::Control {
        session_id: session.clone(),
        command: BackendControl::Reply {
            task_id: "disabled".into(),
            request_id: request_id.clone(),
            approved: true,
        },
    })?;
    let result = model_reply(&model, &full_body())?;
    assert!(!has_tool(&result, RESET) && !has_tool(&result, ECHO));
    assert_blocked(&mut client, &mut cursor, &request_id, &result)?;
    no_connection(&listener)?;
    client.command(&policy(&[]))?;
    probe(&mut client, &listener, true)?;
    client.command(&policy(&["reset"]))?;
    client.command(&Command::RemoveMcp { id: "local".into() })?;
    assert!(client.command(&policy(&[])).is_err());
    assert!(inspect(&mut client).is_err());
    let grant = approve(propose_sse(&mut client, &url, false)?);
    client.command(&grant)?;
    probe(&mut client, &listener, true)?;
    drop(client);
    server.shutdown()?;
    temp.close()?;
    Ok(())
}

#[test]
fn reenable_restores_visibility_without_restoring_a_pending_approval() -> Test {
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
    client.command(&policy(&["echo", "Reset"]))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    client.command(&send(&session, "toggle", "test"))?;
    let _stream = discovery(&listener)?;
    let request = model_reply(
        &model,
        &calls(&[(ECHO, json!({"n":1})), (RESET, json!({}))]),
    )?;
    // The read-only grant does not override a disabled tool. Names are case-sensitive.
    assert!(!has_tool(&request, ECHO) && has_tool(&request, RESET));
    let request_id = pending_approval(&mut client, &mut cursor, RESET)?;
    client.command(&policy(&["echo", "reset"]))?;
    client.command(&policy(&[]))?;
    client.command(&Command::Control {
        session_id: session.clone(),
        command: BackendControl::Reply {
            task_id: "toggle".into(),
            request_id: request_id.clone(),
            approved: true,
        },
    })?;
    let result = model_reply(&model, &full_body())?;
    assert!(has_tool(&result, RESET) && has_tool(&result, ECHO));
    assert_blocked(&mut client, &mut cursor, &request_id, &result)?;
    no_connection(&listener)?;
    drop(client);
    server.shutdown()?;
    temp.close()?;
    Ok(())
}

#[test]
fn cli_planner_delegation_obeys_live_tool_policy_after_workspace_restart() -> Test {
    use super::super::matrix;

    let temp = tempfile::tempdir()?;
    let store = temp.path().join("store");
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let model = TcpListener::bind(("127.0.0.1", 0))?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let url = format!("http://{}/sse", listener.local_addr()?);
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let session = workspace(&mut client, &root, &model)?;
    matrix::register(&mut client, &temp.path().join("bin"))?;
    let grant = approve(propose_sse(&mut client, &url, false)?);
    client.command(&grant)?;
    client.command(&policy(&["reset"]))?;
    let docker = WorkspaceRuntimeEnv::Docker {
        image: "ubuntu:24.04".into(),
        network_disabled: true,
        read_only_rootfs: true,
    };
    client.command(&Command::SetWorkspaceRuntimeEnv {
        workspace_id: 1,
        env: docker.clone(),
    })?;
    client.command(&matrix::matrix("planner", "api"))?;
    drop(client);
    server.shutdown()?;

    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    probe(&mut client, &listener, false)?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let task = "delegate";
    client.command(&orchestrate(&session, task, "inspect"))?;
    let _stream = discovery(&listener)?;
    for _ in 0..2 {
        matrix::approve(&mut client, &mut cursor, task, "planner")?;
    }
    let request = model_reply(&model, &calls(&[(ECHO, json!({}))]))?;
    assert!(has_tool(&request, ECHO) && !has_tool(&request, RESET));
    let ticket = pending_approval(&mut client, &mut cursor, ECHO)?;
    client.command(&policy(&["reset", "echo"]))?;
    client.command(&policy(&["reset"]))?;
    client.command(&Command::Control {
        session_id: session,
        command: BackendControl::Reply {
            task_id: task.into(),
            request_id: ticket.clone(),
            approved: true,
        },
    })?;
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::ApprovalResolved {
            request_id,
            approved,
        } = event
        {
            assert_eq!(request_id, ticket);
            assert!(!approved);
            return true;
        }
        false
    })?;
    let result = model_reply(&model, &full_body())?;
    assert!(has_tool(&result, ECHO) && !has_tool(&result, RESET));
    assert!(result["messages"].to_string().contains("MCP tool disabled"));
    matrix::approve(&mut client, &mut cursor, task, "planner")?;
    matrix::answer(&mut client, &mut cursor, "reviewed")?;
    no_connection(&listener)?;
    assert!(matches!(
        client.command(&Command::GetWorkspaceRuntimeEnv { workspace_id: 1 })?,
        Reply::WorkspaceRuntimeEnv { env, .. } if env == docker
    ));
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn timed_out_stdio_probe_releases_the_fixture_listener() -> Test {
    let temp = tempfile::tempdir()?;
    let bin = temp.path().join("bin");
    let program = calculator(&bin)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    // The existing child fixture holds a loopback port for 40 seconds and never replies.
    let config = McpServer {
        id: "local".into(),
        workspace_id: None,
        program: program.to_str().ok_or("path")?.to_owned(),
        arguments: vec!["--child".into()],
        read_only: false,
        endpoint: None,
    };
    let Reply::McpApproval { request_id, .. } =
        client.command(&Command::RegisterMcp { server: config })?
    else {
        panic!("expected review")
    };
    client.command(&approve(request_id))?;
    let start = Instant::now();
    let health = inspect(&mut client)?;
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(health.status, McpServerStatus::Offline);
    assert_eq!(health.last_error.as_deref(), Some("连接超时，请稍后重试"));
    assert!(health.tools.is_empty() && health.latency_ms.is_none());
    let _released = TcpListener::bind(fs::read_to_string(bin.join("port"))?)?;
    assert!(!bin.join("calls").exists());
    drop(client);
    server.shutdown()?;
    temp.close()?;
    Ok(())
}

#[test]
fn probe_bounds_silent_peer_and_never_returns_diagnostics() -> Test {
    let temp = tempfile::tempdir()?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let url = format!("http://{}/sse", listener.local_addr()?);
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let mut config = sse_server(&url, false);
    config.workspace_id = None;
    let Reply::McpApproval { request_id, .. } =
        client.command(&Command::RegisterMcp { server: config })?
    else {
        panic!("review")
    };
    client.command(&approve(request_id))?;
    let start = Instant::now();
    // Leave the GET unanswered until the single discovery deadline expires.
    let timeout = thread::scope(|scope| -> Result<_, Box<dyn std::error::Error>> {
        let service = scope.spawn(|| mcp_http(&listener, b"GET /sse HTTP/1.1\r\n"));
        let result = inspect(&mut client)?;
        let (stream, body) = service.join().expect("silent peer")?;
        assert!(body.is_empty());
        assert_closed(stream)?;
        Ok(result)
    })?;
    assert!(start.elapsed() >= Duration::from_millis(1800));
    assert!(start.elapsed() < Duration::from_secs(4));
    assert_eq!(timeout.status, McpServerStatus::Offline);
    assert!(
        timeout
            .last_error
            .as_deref()
            .is_some_and(|s| s.contains("超时"))
    );
    no_connection(&listener)?;
    thread::scope(|scope| -> Test {
        let service = scope.spawn(|| {
            let (mut stream, _) = mcp_http(&listener, b"GET /sse HTTP/1.1\r\n")?;
            write!(
                stream,
                "HTTP/1.1 503 internal-detail\r\nConnection: close\r\n\r\n{url}"
            )
        });
        let offline = inspect(&mut client)?;
        service.join().expect("offline")?;
        assert_eq!(offline.status, McpServerStatus::Offline);
        assert!(
            offline.latency_ms.is_none() && offline.tools.is_empty() && offline.tool_count == 0
        );
        let message = offline.last_error.ok_or("missing failure reason")?;
        assert!(!message.contains("internal-detail") && !message.contains(&url));
        assert_eq!(message, "无法连接或读取工具列表，请检查服务是否运行");
        Ok(())
    })?;
    // The second page contains "echo" too. Never publish a partial catalog.
    thread::scope(|scope| -> Test {
        let service = scope.spawn(|| {
            sse_discovery_with(
                &listener,
                json!([{"name":"echo","description":"first page","inputSchema":{"type":"object"}}]),
            )
        });
        let health = inspect(&mut client)?;
        assert_closed(service.join().expect("duplicate name")?)?;
        assert_eq!(health.status, McpServerStatus::Offline);
        assert_eq!(
            health.last_error.as_deref(),
            Some("无法连接或读取工具列表，请检查服务是否运行")
        );
        assert!(health.tools.is_empty() && health.tool_count == 0);
        no_connection(&listener)?;
        Ok(())
    })?;
    drop(client);
    server.shutdown()?;
    temp.close()?;
    Ok(())
}
