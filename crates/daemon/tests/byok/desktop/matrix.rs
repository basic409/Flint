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
