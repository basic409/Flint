//! Desktop IPC through the production owner, process approvals and local SSE peer.
use super::*;
use flint_protocol::{BudgetConfig, CliEngineKind, CliEngineProfile};
use std::time::Instant;

pub(super) fn register(client: &mut LocalHistoryClient, bin: &Path) -> Test {
    fs::create_dir(bin)?;
    let file = bin.join(format!("local{}", std::env::consts::EXE_SUFFIX));
    ENGINE_FIXTURE.install(&file)?;
    for name in [
        "planner", "worker", "wait", "broken", "memo", "plain", "command",
    ] {
        client.command(&Command::SaveCliEngineProfile {
            profile: CliEngineProfile {
                id: name.into(),
                name: name.into(),
                kind: CliEngineKind::Custom,
                program: file.to_string_lossy().into_owned(),
                args: vec![name.into()],
                detected_version: None,
                verified_digest_short: None,
                enabled: true,
            },
        })?;
    }
    Ok(())
}

pub(super) fn matrix(planner: &str, executor: &str) -> Command {
    Command::SetRouting {
        routing: RoleRouting {
            planner: (planner == "api").then(|| reference("p", "local")),
            executor: (executor == "api").then(|| reference("p", "local")),
            planner_cli: (planner != "api").then(|| planner.into()),
            executor_cli: (executor != "api").then(|| executor.into()),
            ..Default::default()
        },
    }
}

// The fixture model has a separate cache rate. Explicitly report zero
// cached tokens so the ledger can price the entire input.
fn priced_answer() -> Vec<u8> {
    String::from_utf8(full_body())
        .expect("fixture SSE")
        .replace(
            r#""prompt_tokens":12"#,
            r#""prompt_tokens":12,"prompt_tokens_details":{"cached_tokens":0}"#,
        )
        .into_bytes()
}

fn session_spend(client: &mut LocalHistoryClient, id: &str) -> Result<u64, LocalIpcError> {
    let Reply::BudgetSummary {
        session_id,
        summary,
    } = client.command(&Command::GetBudgetSummary {
        session_id: Some(id.into()),
    })?
    else {
        panic!("budget summary")
    };
    assert_eq!(session_id.as_deref(), Some(id));
    assert!(summary.session_has_unknown_cost, "unpriced CLI requests");
    Ok(summary.session_usd_micros.0)
}

pub(super) fn approve(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    turn: &str,
    role: &str,
) -> Test {
    let id = cli_ticket(client, cursor, role)?;
    client.command(&decision(cursor, turn, &id, true))?;
    Ok(())
}

fn decision(cursor: &SessionCursor, task: &str, id: &str, approved: bool) -> Command {
    Command::Control {
        session_id: cursor.session_id.clone(),
        command: BackendControl::Reply {
            task_id: task.into(),
            request_id: id.into(),
            approved,
        },
    }
}

fn cli_ticket(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    role: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut id = None;
    workflow(client, cursor, |e| match e {
        Payload::ApprovalRequested {
            request_id,
            operation,
            impact,
            arguments,
            ..
        } => {
            assert_eq!(operation, "cli_engine");
            assert_eq!(arguments, [role]);
            assert!(impact.contains("标准输入"));
            id = Some(request_id);
            true
        }
        Payload::Error { message, .. } => panic!("{message}"),
        Payload::TextDelta { .. } => panic!("intermediate output leaked"),
        _ => false,
    })?;
    id.ok_or("approval".into())
}

pub(super) fn answer(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    expected: &str,
) -> Test {
    let mut text = String::new();
    workflow(client, cursor, |e| {
        match &e {
            Payload::TextDelta { text: part } => text.push_str(part),
            Payload::Error { message, .. } => panic!("{message}"),
            _ => (),
        }
        completed(e)
    })?;
    assert_eq!(text, expected);
    Ok(())
}

fn deny(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    turn: &str,
    role: &str,
) -> Test {
    let id = cli_ticket(client, cursor, role)?;
    let reply = decision(cursor, turn, &id, false);
    client.command(&reply)?;
    assert!(client.command(&reply).is_err());
    let mut denied = false;
    let mut errors = Vec::new();
    workflow(client, cursor, |event| {
        match event {
            Payload::ApprovalResolved { approved, .. } => {
                assert!(!approved);
                denied = true;
            }
            Payload::Error { code, .. } => errors.push(code),
            Payload::TextDelta { .. } | Payload::ApprovalRequested { .. } => {
                panic!("continued after denial")
            }
            Payload::TaskStateChanged {
                state: TaskState::Failed,
            } => return true,
            _ => (),
        }
        false
    })?;
    assert!(denied);
    assert_eq!(errors, ["cli_approval_denied"]);
    Ok(())
}

#[test]
fn matrix_without_workspace_accepts_only_the_pending_local_approval() -> Test {
    let tmp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    register(&mut client, &tmp.path().join("bin"))?;
    let Reply::Created { session } = client.command(&Command::Create { workspace_id: None })?
    else {
        panic!("chat")
    };
    let id = session.session_id;
    let mut cursor = SessionCursor {
        session_id: id.clone(),
        after: None,
    };
    client.command(&matrix("plain", "worker"))?;
    client.command(&orchestrate(&id, "deny", "read"))?;
    deny(&mut client, &mut cursor, "deny", "plain")?;
    client.command(&orchestrate(&id, "allow", "read"))?;
    approve(&mut client, &mut cursor, "allow", "plain")?;
    answer(&mut client, &mut cursor, "plain answer")?;
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn matrix_delegates_both_directions_reviews_and_restores() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    let store = tmp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = memory::setup_with_note(&mut client, &root, &listener, "matrix-note")?;
    register(&mut client, &tmp.path().join("bin"))?;
    let budget = BudgetConfig {
        session_budget_usd_micros: Some(100),
        daily_budget_usd_micros: Some(200),
        ..Default::default()
    };
    client.command(&Command::SetBudgetConfig { budget })?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let worker = thread::spawn(move || {
        let api = respond(
            &listener,
            &calls(&[(
                "delegate_task",
                json!({"description":"inspect once","paths":[],"read_only":true}),
            )]),
        );
        assert!(has_tool(&api, "delegate_task"));
        let child = respond(&listener, &priced_answer());
        assert!(!has_tool(&child, "delegate_task") && has_tool(&child, "read_file"));
        assert!(child["messages"].to_string().contains("inspect once"));
        let review = respond(&listener, &priced_answer());
        assert!(
            review["messages"]
                .to_string()
                .contains("workspace_verified")
        );
        let parent = respond(
            &listener,
            &calls(&[(
                "delegate_task",
                json!({"description":"read task with memory","paths":[],"read_only":true}),
            )]),
        );
        assert!(has_tool(&parent, "delegate_task"));
        assert_eq!(parent.to_string().matches("matrix-note").count(), 1);
        let review = respond(&listener, &priced_answer());
        assert!(review["messages"].to_string().contains("read only report"));
        let child = respond(
            &listener,
            &calls(&[("create_file", json!({"path":"result.txt","text":"via api"}))]),
        );
        assert!(has_tool(&child, "create_file"));
        assert!(child["messages"].to_string().contains("Review result"));
        assert_eq!(child.to_string().matches("matrix-note").count(), 1);
        respond(&listener, &priced_answer());
    });
    client.command(&matrix("api", "api"))?;
    client.command(&orchestrate(&session, "baseline", "inspect"))?;
    answer(&mut client, &mut cursor, "你好")?;
    client.command(&matrix("api", "worker"))?;
    client.command(&orchestrate(&session, "read", "inspect"))?;
    approve(&mut client, &mut cursor, "read", "worker")?;
    answer(&mut client, &mut cursor, "你好")?;
    // Each full API response reports 12 input and 4 output tokens. The
    // configured rates and multiplier yield 50 microdollars per response.
    let read_cost = session_spend(&mut client, &session)?;
    assert_eq!(read_cost, 150);
    client.command(&matrix("planner", "api"))?;
    client.command(&orchestrate(&session, "write", "write with memory"))?;
    for _ in 0..3 {
        approve(&mut client, &mut cursor, "write", "planner")?;
    }
    answer(&mut client, &mut cursor, "reviewed")?;
    let write_cost = session_spend(&mut client, &session)?;
    assert_eq!(write_cost, read_cost + 50);
    worker.join().expect("loopback peer");
    assert_eq!(fs::read_to_string(root.join("result.txt"))?, "via api");
    fs::remove_file(root.join("result.txt"))?;
    client.command(&matrix("planner", "worker"))?;
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let Reply::Sessions {
        settings, sessions, ..
    } = client.command(&Command::Sessions {
        before: None,
        archived: None,
    })?
    else {
        panic!("sessions")
    };
    assert_eq!(settings.routing.planner_cli.as_deref(), Some("planner"));
    assert_eq!(settings.routing.executor_cli.as_deref(), Some("worker"));
    assert_eq!(settings.budget, budget);
    assert_eq!(session_spend(&mut client, &session)?, write_cost);
    assert_eq!(sessions[0].planner, Some(true));
    client.command(&orchestrate(&session, "local", "work"))?;
    for role in ["planner", "planner", "worker", "worker", "planner"] {
        approve(&mut client, &mut cursor, "local", role)?;
    }
    answer(&mut client, &mut cursor, "reviewed")?;
    assert_eq!(session_spend(&mut client, &session)?, write_cost);
    assert_eq!(fs::read_to_string(root.join("result.txt"))?, "via host");
    let Reply::UsagePage { records, .. } = client.command(&Command::ReadUsage {
        session_id: session,
        before_sequence: None,
        limit: 20,
    })?
    else {
        panic!("usage")
    };
    for (id, role) in [
        ("planner", ModelRole::Planner),
        ("worker", ModelRole::Executor),
    ] {
        assert!(
            records
                .iter()
                .any(|record| record.usage.provider == "local-cli"
                    && record.usage.role == role
                    && record.usage.model == id
                    && record.usage.cost.is_none())
        );
    }
    drop(client);
    server.shutdown()?;
    Ok(())
}

fn cancel_running_child(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    bin: &Path,
    task: &str,
) -> Test {
    let start = Instant::now();
    while !bin.join("ready").exists() {
        assert!(start.elapsed() < Duration::from_secs(8));
        thread::sleep(Duration::from_millis(10));
    }
    let lock = fs::File::open(bin.join("child"))?;
    assert!(lock.try_lock().is_err());
    let cancel = Instant::now();
    client.command(&Command::Cancel {
        session_id: cursor.session_id.clone(),
        task_id: task.into(),
    })?;
    workflow(client, cursor, |e| {
        assert!(!matches!(
            e,
            Payload::ApprovalRequested { .. } | Payload::TextDelta { .. }
        ));
        matches!(
            e,
            Payload::TaskStateChanged {
                state: TaskState::Cancelled
            }
        )
    })?;
    // A descendant can release its lock just after the leader is reaped.
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) if cancel.elapsed() < Duration::from_secs(6) => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error.into()),
        }
    }
    assert!(cancel.elapsed() < Duration::from_secs(6));
    Ok(())
}

#[test]
fn matrix_cancel_reaps_child_and_failure_is_terminal() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    fs::create_dir(&root)?;
    let bin = tmp.path().join("bin");
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let session = workspace(&mut client, &root, &TcpListener::bind(("127.0.0.1", 0))?)?;
    register(&mut client, &bin)?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    assert!(client.command(&matrix("missing", "worker")).is_err());
    client.command(&matrix("planner", "wait"))?;
    client.command(&orchestrate(&session, "deny", "work"))?;
    for _ in 0..2 {
        approve(&mut client, &mut cursor, "deny", "planner")?;
    }
    deny(&mut client, &mut cursor, "deny", "wait")?;
    assert!(!bin.join("ready").exists());
    client.command(&orchestrate(&session, "stale", "work"))?;
    for _ in 0..2 {
        approve(&mut client, &mut cursor, "stale", "planner")?;
    }
    let id = cli_ticket(&mut client, &mut cursor, "wait")?;
    let reply = decision(&cursor, "stale", &id, true);
    // The session is locked while approval is pending. Changing the global
    // executor must still invalidate the ticket for the previous engine.
    assert!(
        client
            .command(&Command::SelectPlanner {
                session_id: session.clone(),
                enabled: false,
            })
            .is_err()
    );
    client.command(&matrix("planner", "worker"))?;
    client.command(&reply)?;
    workflow(&mut client, &mut cursor, |e| {
        assert!(!matches!(
            e,
            Payload::ApprovalResolved { approved: true, .. }
        ));
        matches!(
            e,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    })?;
    assert!(!bin.join("ready").exists());
    for name in ["wait", "broken"] {
        client.command(&matrix("planner", name))?;
        client.command(&orchestrate(&session, name, "work"))?;
        for role in ["planner", "planner", name] {
            approve(&mut client, &mut cursor, name, role)?;
        }
        if name == "wait" {
            cancel_running_child(&mut client, &mut cursor, &bin, name)?;
        } else {
            let mut error = false;
            workflow(&mut client, &mut cursor, |e| {
                if let Payload::Error { code, message, .. } = &e {
                    error |= code == "cli_engine_failed" && message.contains("CLI");
                }
                matches!(
                    e,
                    Payload::TaskStateChanged {
                        state: TaskState::Failed
                    }
                )
            })?;
            assert!(error);
        }
    }
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn matrix_cli_to_api_command_is_isolated_from_concurrent_cli_approval() -> Test {
    concurrent_approvals("api")
}

#[test]
fn matrix_cli_to_cli_command_is_isolated_from_concurrent_cli_approval() -> Test {
    concurrent_approvals("command")
}

fn concurrent_approvals(executor: &'static str) -> Test {
    let tmp = tempfile::tempdir()?;
    let store = tmp.path().join("store");
    let bin = tmp.path().join("bin");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let project = tmp.path().join("project");
    let other = tmp.path().join("other");
    fs::create_dir(&project)?;
    fs::create_dir(&other)?;
    fs::write(
        project.join("check.py"),
        "with open('result.txt', 'a') as f: f.write('x')\nprint('checked-once')\n",
    )?;
    let mut shell = SessionCursor {
        session_id: workspace(&mut client, &project, &listener)?,
        after: None,
    };
    let mut local = SessionCursor {
        session_id: workspace(&mut client, &other, &listener)?,
        after: None,
    };
    register(&mut client, &bin)?;
    client.command(&Command::SetBudgetConfig {
        budget: BudgetConfig {
            daily_budget_usd_micros: Some(50),
            ..Default::default()
        },
    })?;
    let peer = thread::spawn(move || {
        if executor == "api" {
            let python = if cfg!(windows) { "python" } else { "python3" };
            let child = respond(
                &listener,
                &calls(&[(
                    "run_workspace_command",
                    json!({"program":python,"args":["check.py"]}),
                )]),
            );
            assert!(has_tool(&child, "run_workspace_command"));
        }
        let parent = respond(
            &listener,
            &calls(&[(
                "delegate_task",
                json!({"description":"inspect","paths":[],"read_only":true}),
            )]),
        );
        assert!(has_tool(&parent, "delegate_task"));
        assert!(!has_tool(&parent, "run_workspace_command"));
        if executor == "api" {
            let result = respond(&listener, &priced_answer());
            assert!(result["messages"].to_string().contains("checked-once"));
        }
    });

    // Reuse the task ID deliberately. Only the session and the one-shot
    // request ID distinguish these approvals at the control boundary.
    let task = "concurrent";
    client.command(&matrix("planner", executor))?;
    client.command(&orchestrate(&shell.session_id, task, "check"))?;
    for _ in 0..2 {
        approve(&mut client, &mut shell, task, "planner")?;
    }
    if executor != "api" {
        approve(&mut client, &mut shell, task, executor)?;
    }
    let mut ticket = None;
    workflow(&mut client, &mut shell, |event| {
        if let Payload::ApprovalRequested {
            request_id,
            operation,
            arguments,
            ..
        } = event
        {
            assert_eq!(operation, "run_workspace_command");
            assert_eq!(arguments[1], "check.py");
            ticket = Some(request_id);
            return true;
        }
        false
    })?;
    let ticket = ticket.ok_or("command approval")?;
    client.command(&matrix("api", "wait"))?;
    client.command(&orchestrate(&local.session_id, task, "inspect"))?;
    let cli = cli_ticket(&mut client, &mut local, "wait")?;
    assert!(
        client
            .command(&decision(&local, task, &ticket, true))
            .is_err()
    );
    assert!(client.command(&decision(&shell, task, &cli, true)).is_err());
    let launch = decision(&local, task, &cli, true);
    assert!(!bin.join("ready").exists());
    client.command(&launch)?;
    cancel_running_child(&mut client, &mut local, &bin, task)?;
    assert!(!project.join("result.txt").exists());
    assert_eq!(session_spend(&mut client, &local.session_id)?, 0);

    client.command(&matrix("planner", executor))?;
    let run = decision(&shell, task, &ticket, true);
    client.command(&run)?;
    assert!(client.command(&run).is_err());
    if executor != "api" {
        approve(&mut client, &mut shell, task, executor)?;
    }
    approve(&mut client, &mut shell, task, "planner")?;
    answer(&mut client, &mut shell, "reviewed")?;
    peer.join().expect("loopback peer");
    assert_eq!(fs::read(project.join("result.txt"))?, b"x");
    let spent = session_spend(&mut client, &shell.session_id)?;
    assert_eq!(spent, if executor == "api" { 50 } else { 0 });
    drop(client);
    server.shutdown()?;

    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    assert!(client.command(&launch).is_err());
    assert!(client.command(&run).is_err());
    assert_eq!(session_spend(&mut client, &shell.session_id)?, spent);
    assert_eq!(session_spend(&mut client, &local.session_id)?, 0);
    assert_eq!(fs::read(project.join("result.txt"))?, b"x");

    // The cancelled session can start a fresh turn after restart. This time
    // the process to reap is the planner, before any API delegation.
    fs::remove_file(bin.join("ready"))?;
    client.command(&matrix("wait", "api"))?;
    client.command(&orchestrate(&local.session_id, "retry", "inspect"))?;
    approve(&mut client, &mut local, "retry", "wait")?;
    cancel_running_child(&mut client, &mut local, &bin, "retry")?;
    assert_eq!(session_spend(&mut client, &local.session_id)?, 0);
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn matrix_local_summary_requires_approval_and_returns_only_the_memo() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    register(&mut client, &tmp.path().join("bin"))?;
    client.command(&Command::SetRouting {
        routing: RoleRouting {
            executor: Some(reference("p", "local")),
            summarizer_cli: Some("memo".into()),
            ..Default::default()
        },
    })?;
    let peer = thread::spawn(move || {
        for i in 0..3 {
            let request = respond(&listener, &full_body());
            assert_eq!(
                request["messages"].to_string().contains("local memo"),
                i == 2
            );
        }
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    for (turn, prompt) in [
        ("first", "x".repeat(3100)),
        ("second", "more".into()),
        ("third", "continue".into()),
    ] {
        client.command(&send(&session, turn, &prompt))?;
        if turn == "third" {
            approve(&mut client, &mut cursor, turn, "memo")?;
        }
        answer(&mut client, &mut cursor, "你好")?;
    }
    peer.join().expect("loopback peer");
    drop(client);
    server.shutdown()?;
    Ok(())
}

// The fixture uses the real pinned Codex profile, stdin and JSONL pipes. The
// test controls the next reply at the one-shot approval boundary. A gate lets
// us prove publication before exit without relying on a race against sleep.
fn register_codex(client: &mut LocalHistoryClient, bin: &Path) -> Test {
    static CODEX: std::sync::OnceLock<Fixture> = std::sync::OnceLock::new();
    fs::create_dir(bin)?;
    let source = bin.join("mock.rs");
    fs::write(
        &source,
        r#"
use std::{fs, io::{self, Read, Write}, path::Path, process::Command, thread, time::Duration};
fn main() -> io::Result<()> {
    let mut request = String::new();
    io::stdin().read_to_string(&mut request)?;
    fs::write("request", request)?;
    if Path::new("diagnostics").exists() {
        io::stderr().write_all(&vec![b'x'; 4 * 1024 * 1024])?;
    }
    for line in fs::read_to_string("response")?.split_inclusive('\n') {
        // The test must see the progress before we even write the answer.
        if line.contains("agent_message") {
            while Path::new("hold").exists() {
                thread::sleep(Duration::from_millis(5));
            }
        }
        for part in line.as_bytes().chunks(17) {
            io::stdout().write_all(part)?;
        }
        io::stdout().flush()?;
    }
    if Path::new("stall").exists() {
        Command::new(std::env::current_exe()?.with_file_name("descendant.exe"))
            .arg("child").status()?;
    }
    Ok(())
}
"#,
    )?;
    let file = bin.join(format!("codex{}", std::env::consts::EXE_SUFFIX));
    CODEX
        .get_or_init(|| Fixture::compile(&source.to_string_lossy()))
        .install(&file)?;
    client.command(&Command::SaveCliEngineProfile {
        profile: CliEngineProfile {
            id: "codex".into(),
            name: "Mock Codex".into(),
            kind: CliEngineKind::Codex,
            program: file.to_string_lossy().into_owned(),
            args: vec![],
            detected_version: None,
            verified_digest_short: None,
            enabled: true,
        },
    })?;
    Ok(())
}

fn authorize(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    turn: &str,
    operation: &str,
    response: Option<(&Path, &str)>,
) -> Test {
    let mut pending = None;
    workflow(client, cursor, |event| {
        assert!(!serde_json::to_string(&event).is_ok_and(|s| s.contains("private-marker")));
        match event {
            Payload::ApprovalRequested {
                request_id,
                operation: op,
                arguments,
                ..
            } => {
                assert_eq!(op, operation);
                if response.is_some() {
                    assert!(arguments.iter().any(|arg| arg == "--json"));
                    assert!(arguments.iter().any(|arg| arg == "read-only"));
                }
                pending = Some(request_id);
                true
            }
            Payload::TextDelta { .. } => panic!("draft leaked before review"),
            Payload::Error { code, .. } => panic!("unexpected error {code}"),
            _ => false,
        }
    })?;
    if let Some((bin, answer)) = response {
        let rows = [
            json!({"type":"item.completed","item":{"type":"reasoning","summary":[{"text":"检查目标文件"}],"text":"private-marker"}}),
            json!({"type":"item.completed","item":{"type":"reasoning","text":"token=private-marker"}}),
            json!({"type":"item.completed","item":{"type":"reasoning","summary":"检查 private-marker"}}),
            json!({"type":"item.completed","item":{"type":"reasoning","summary":"HOME=private-marker"}}),
            json!({"type":"item.completed","item":{"type":"reasoning","summary":"private-marker\","}}),
            json!({"type":"item.started","item":{"type":"command_execution","id":"private-marker","command":"private-marker"}}),
            json!({"type":"item.completed","item":{"type":"command_execution","id":"private-marker","aggregated_output":"private-marker","exit_code":0}}),
            json!({"type":"item.completed","item":{"type":"agent_message","text":"private-marker"}}),
            json!({"type":"item.completed","item":{"type":"agent_message","text":answer}}),
            json!({"type":"turn.completed"}),
        ];
        let count = if bin.join("stall").exists() && answer.is_empty() {
            // Leave a tool open when cancelling the executor. The planner
            // cancellation case instead emits turn.completed before stalling.
            rows.iter()
                .position(|r| r["type"] == "item.started")
                .ok_or("missing tool start")?
                + 1
        } else {
            rows.len()
        };
        let data = rows[..count]
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(bin.join("response"), format!("{data}\n"))?;
    }
    client.command(&decision(cursor, turn, &pending.ok_or("approval")?, true))?;
    Ok(())
}

fn codex_request(bin: &Path) -> Result<Value, Box<dyn std::error::Error>> {
    let input = fs::read_to_string(bin.join("request"))?;
    let (_, json) = input.split_once('\n').ok_or("missing CLI context")?;
    Ok(serde_json::from_str(json)?)
}

fn last_message(request: &Value) -> Result<Value, Box<dyn std::error::Error>> {
    let content = request["messages"]
        .as_array()
        .and_then(|m| m.last())
        .and_then(|m| m["content"].as_str())
        .ok_or("missing handoff")?;
    Ok(serde_json::from_str(content)?)
}

#[test]
fn matrix_planner_shares_output_budget_and_waits_for_process_exit() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    fs::create_dir(&root)?;
    let bin = tmp.path().join("bin");
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let session = workspace(&mut client, &root, &TcpListener::bind(("127.0.0.1", 0))?)?;
    register_codex(&mut client, &bin)?;
    client.command(&matrix("codex", "api"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };

    // Each approved call fits individually. Together their diagnostic bytes
    // and JSONL exceed the turn budget even though both answers are tiny.
    fs::write(bin.join("diagnostics"), [])?;
    client.command(&orchestrate(&session, "burst", "work"))?;
    for response in [two_steps().to_string(), "must not publish".into()] {
        authorize(
            &mut client,
            &mut cursor,
            "burst",
            "cli_engine",
            Some((&bin, &response)),
        )?;
    }
    let mut limited = false;
    workflow(&mut client, &mut cursor, |event| {
        match event {
            Payload::Error { message, .. } => limited |= message.contains("超出处理上限"),
            Payload::TextDelta { .. } | Payload::ApprovalRequested { .. } => {
                panic!("accepted over-budget reply")
            }
            Payload::TaskStateChanged {
                state: TaskState::Failed,
            } => return true,
            _ => {}
        }
        false
    })?;
    assert!(limited);
    fs::remove_file(bin.join("diagnostics"))?;

    ENGINE_FIXTURE.install(&bin.join("descendant.exe"))?;
    fs::write(bin.join("stall"), [])?;
    client.command(&orchestrate(&session, "cancel-plan", "work"))?;
    authorize(
        &mut client,
        &mut cursor,
        "cancel-plan",
        "cli_engine",
        Some((&bin, "must not publish")),
    )?;
    cancel_running_child(&mut client, &mut cursor, &bin, "cancel-plan")?;
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[cfg(windows)]
#[test]
fn matrix_codex_plans_live_deepseek_repairs_and_codex_reviews_diff() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("工作区");
    let store = tmp.path().join("store");
    let bin = tmp.path().join("bin");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    register_codex(&mut client, &bin)?;
    client.command(&model("p", "deepseek-chat", true))?;
    client.command(&Command::SetRouting {
        routing: RoleRouting {
            planner_cli: Some("codex".into()),
            executor: Some(reference("p", "deepseek-chat")),
            ..Default::default()
        },
    })?;
    drop(client);
    server.shutdown()?;
    verification::install(&store, &root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let peer = thread::spawn(move || {
        let first = respond(
            &listener,
            &calls(&[(
                "create_file",
                json!({"path":"src.rs","text":"pub const VALUE: u8 = 1;"}),
            )]),
        );
        respond(&listener, &full_body());
        let retry = respond(
            &listener,
            &calls(&[(
                "replace_in_file",
                json!({"path":"src.rs","old_text":"= 1;","new_text":"= 2;"}),
            )]),
        );
        respond(&listener, &full_body());
        (first, retry)
    });
    let task = "repair";
    client.command(&orchestrate(&session, task, "supply value"))?;
    fs::write(bin.join("hold"), [])?;
    let outline = format!("~~~ JSON\r\n{}\r\n~~~", two_steps());
    authorize(
        &mut client,
        &mut cursor,
        task,
        "cli_engine",
        Some((&bin, &outline)),
    )?;
    let mut planning = false;
    let mut thinking = false;
    let mut activity = None;
    workflow(&mut client, &mut cursor, |event| {
        assert!(!serde_json::to_string(&event).is_ok_and(|s| s.contains("private-marker")));
        match event {
            Payload::TaskStateChanged {
                state: TaskState::Planning,
            } => planning = true,
            Payload::ThinkingDelta { text } => thinking |= text.contains("检查目标文件"),
            Payload::ToolStarted { call_id, tool, .. } if tool == "cli_command" => {
                activity = Some(call_id)
            }
            Payload::ToolCompleted {
                call_id, success, ..
            } if activity.as_ref() == Some(&call_id) => return success,
            Payload::TextDelta { .. }
            | Payload::PlanUpdated { .. }
            | Payload::ApprovalRequested { .. } => panic!("published before process exit"),
            _ => {}
        }
        false
    })?;
    assert!(planning && thinking);
    fs::remove_file(bin.join("hold"))?;
    let assignment = json!({"name":"delegate_task","args":{
        "description":"Supply value","paths":["src.rs"],"outline_step_id":"read",
        "acceptance_criteria":["VALUE equals 2"],"constraints":["Keep the u8 type"],
        "findings":"The suite reads src.rs"
    }});
    authorize(
        &mut client,
        &mut cursor,
        task,
        "cli_engine",
        Some((&bin, &assignment.to_string())),
    )?;
    for check in ["build", "test", "build", "test"] {
        authorize(&mut client, &mut cursor, task, check, None)?;
    }
    authorize(
        &mut client,
        &mut cursor,
        task,
        "cli_engine",
        Some((&bin, "reviewed diff")),
    )?;
    answer(&mut client, &mut cursor, "reviewed diff")?;
    let (first, retry) = peer.join().map_err(|_| "mock API failed")?;
    assert_eq!(first["model"], "deepseek-chat");
    let brief = last_message(&first)?;
    assert_eq!(brief["paths"], json!(["src.rs"]));
    assert_eq!(
        brief["acceptance_criteria"],
        assignment["args"]["acceptance_criteria"]
    );
    assert_eq!(brief["constraints"], assignment["args"]["constraints"]);
    assert_eq!(brief["findings"], json!(["The suite reads src.rs"]));
    let repair = retry["messages"].to_string();
    assert!(repair.contains("FailedCheck") && repair.contains("expected_value failed"));
    assert!(!repair.contains("hidden-diagnostic"));
    let review = last_message(&codex_request(&bin)?)?;
    assert_eq!(review["changed_files"], json!(["src.rs"]));
    assert_eq!(review["turn_diff_stat"]["added"], 1);
    assert_eq!(review["turn_diff_stat"]["removed"], 0);
    assert_eq!(review["checks"], json!({"build":"passed","test":"passed"}));
    assert_eq!(review["verification_repairs"], json!(["test"]));
    assert_eq!(review["workspace_verified"], true);
    assert!(!review.to_string().contains("expected_value"));
    assert_eq!(
        fs::read_to_string(root.join("src.rs"))?,
        "pub const VALUE: u8 = 2;"
    );
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn matrix_api_fenced_plan_codex_edits_api_reviews_and_cancel_reaps_tree() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    let bin = tmp.path().join("bin");
    fs::create_dir(&root)?;
    fs::write(root.join("result.txt"), "first\ndraft\nlast\n")?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    register_codex(&mut client, &bin)?;
    client.command(&matrix("api", "codex"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let peer = thread::spawn(move || {
        respond(
            &listener,
            &calls(&[(
                "delegate_task",
                json!({"description":"Inspect the file","paths":[],"read_only":true}),
            )]),
        );
        let plan = json!({"tool":"delegate_task","arguments":{
            "description":"Replace draft","paths":["result.txt"],
            "constraints":"Preserve surrounding lines","acceptance_criteria":["Middle line is final"]
        }});
        let mut body = String::new();
        for part in ["`", &format!("``JsOn\n{plan}\n```")] {
            let chunk = json!({"choices":[{"delta":{"content":part}}]});
            body.push_str(&format!("data: {chunk}\n\n"));
        }
        body.push_str("data: [DONE]\n\n");
        respond(&listener, body.as_bytes());
        let review = respond(&listener, &full_body());
        respond(
            &listener,
            &calls(&[(
                "delegate_task",
                json!({"description":"inspect","paths":[],"read_only":true}),
            )]),
        );
        review
    });
    client.command(&orchestrate(&session, "edit", "edit one line"))?;
    authorize(
        &mut client,
        &mut cursor,
        "edit",
        "cli_engine",
        Some((&bin, "draft is on line two")),
    )?;
    let edit = json!({"tool":"replace_in_file","arguments":{"path":"result.txt","old_text":"draft","new_text":"final"}});
    authorize(
        &mut client,
        &mut cursor,
        "edit",
        "cli_engine",
        Some((&bin, &edit.to_string())),
    )?;
    authorize(
        &mut client,
        &mut cursor,
        "edit",
        "cli_engine",
        Some((&bin, "changed the middle line")),
    )?;
    answer(&mut client, &mut cursor, "你好")?;
    let request = codex_request(&bin)?;
    let brief: Value =
        serde_json::from_str(request["messages"][0]["content"].as_str().ok_or("brief")?)?;
    assert_eq!(brief["paths"], json!(["result.txt"]));
    assert_eq!(
        brief["prior_inspection"],
        json!({"step_id":"step-1","summary":"draft is on line two"})
    );
    assert_eq!(brief["constraints"], json!(["Preserve surrounding lines"]));
    assert_eq!(
        brief["acceptance_criteria"],
        json!(["Middle line is final"])
    );
    assert_eq!(
        fs::read_to_string(root.join("result.txt"))?,
        "first\nfinal\nlast\n"
    );

    ENGINE_FIXTURE.install(&bin.join("descendant.exe"))?;
    fs::write(bin.join("stall"), [])?;
    client.command(&orchestrate(&session, "cancel", "inspect only"))?;
    authorize(
        &mut client,
        &mut cursor,
        "cancel",
        "cli_engine",
        Some((&bin, "")),
    )?;
    workflow(&mut client, &mut cursor, |event| {
        assert!(!matches!(
            event,
            Payload::TextDelta { .. } | Payload::ApprovalRequested { .. }
        ));
        matches!(event,Payload::ToolStarted {tool,..} if tool=="cli_command")
    })?;
    cancel_running_child(&mut client, &mut cursor, &bin, "cancel")?;
    assert!(
        !codex_request(&bin)?["tools"]
            .to_string()
            .contains("create_file")
    );
    let review = last_message(&peer.join().map_err(|_| "mock API failed")?)?;
    assert_eq!(review["summary"], "changed the middle line");
    assert_eq!(review["changed_files"], json!(["result.txt"]));
    assert_eq!(
        review["turn_diff_stat"]["step_ranges"],
        json!([{
            "path":"result.txt","old_start":2,"new_start":2,"added":1,"removed":1
        }])
    );
    assert_eq!(
        review["checks"],
        json!({"build":"not_configured","test":"not_configured"})
    );
    assert_eq!(review["workspace_verified"], true);
    drop(client);
    server.shutdown()?;
    Ok(())
}
