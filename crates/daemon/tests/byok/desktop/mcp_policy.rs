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

fn probe(client: &mut LocalHistoryClient, listener: &TcpListener, enabled: bool) -> Test {
    let health = thread::scope(|scope| {
        let service = scope.spawn(|| discovery(listener));
        let result = inspect(client);
        let _stream = service.join().expect("discovery")?;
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
    assert_eq!(health.disabled_tools.len(), usize::from(!enabled));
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
    client.command(&policy(&["reset"]))?;
    assert!(client.command(&policy(&["bad name"])).is_err());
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
    let mut pending = None;
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::ApprovalRequested {
            request_id,
            operation,
            ..
        } = event
        {
            assert_eq!(operation, ECHO);
            pending = Some(request_id);
            return true;
        }
        false
    })?;
    client.command(&policy(&["echo", "reset"]))?;
    client.command(&Command::Control {
        session_id: session.clone(),
        command: BackendControl::Reply {
            task_id: "disabled".into(),
            request_id: pending.ok_or("missing approval")?,
            approved: true,
        },
    })?;
    let result = model_reply(&model, &full_body())?;
    assert!(!has_tool(&result, RESET) && !has_tool(&result, ECHO));
    let messages = result["messages"].as_array().ok_or("tool results")?;
    for message in &messages[messages.len() - 2..] {
        assert!(
            message["content"]
                .as_str()
                .is_some_and(|s| s.contains("MCP tool disabled"))
        );
    }
    workflow(&mut client, &mut cursor, completed)?;
    no_connection(&listener)?;
    client.command(&policy(&[]))?;
    probe(&mut client, &listener, true)?;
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
    let timeout = inspect(&mut client)?;
    assert!(start.elapsed() < Duration::from_secs(4));
    assert_eq!(timeout.status, McpServerStatus::Offline);
    assert!(
        timeout
            .last_error
            .as_deref()
            .is_some_and(|s| s.contains("超时"))
    );
    drop(accept_local(&listener)?);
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
        Ok(())
    })?;
    drop(client);
    server.shutdown()?;
    temp.close()?;
    Ok(())
}
