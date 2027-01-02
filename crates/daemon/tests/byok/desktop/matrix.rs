//! Desktop IPC through the production owner, process approvals and local SSE peer.
use super::*;
use flint_protocol::{CliEngineKind, CliEngineProfile};
use std::time::Instant;

fn register(client: &mut LocalHistoryClient, bin: &Path) -> Test {
    fs::create_dir(bin)?;
    let file = bin.join(format!("local{}", std::env::consts::EXE_SUFFIX));
    assert!(
        std::process::Command::new("rustc")
            .args(["--edition=2024", "tests/fixtures/engines.rs", "-o"])
            .arg(&file)
            .status()?
            .success()
    );
    for name in ["planner", "worker", "wait", "broken", "memo", "plain"] {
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

fn matrix(planner: &str, executor: &str) -> Command {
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

fn approve(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    turn: &str,
    role: &str,
) -> Test {
    let reply = approval(client, cursor, turn, role)?;
    client.command(&reply)?;
    Ok(())
}

fn approval(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    turn: &str,
    role: &str,
) -> Result<Command, Box<dyn std::error::Error>> {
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
    Ok(Command::Control {
        session_id: cursor.session_id.clone(),
        command: BackendControl::Reply {
            task_id: turn.into(),
            request_id: id.ok_or("approval")?,
            approved: true,
        },
    })
}

fn answer(client: &mut LocalHistoryClient, cursor: &mut SessionCursor, expected: &str) -> Test {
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
    let mut reply = approval(client, cursor, turn, role)?;
    let Command::Control {
        command: BackendControl::Reply { approved, .. },
        ..
    } = &mut reply
    else {
        panic!("approval reply")
    };
    *approved = false;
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
    fs::create_dir(&root)?;
    let store = tmp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    register(&mut client, &tmp.path().join("bin"))?;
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
        let child = respond(&listener, &full_body());
        assert!(!has_tool(&child, "delegate_task") && has_tool(&child, "read_file"));
        assert!(child["messages"].to_string().contains("inspect once"));
        let review = respond(&listener, &full_body());
        assert!(
            review["messages"]
                .to_string()
                .contains("workspace_verified")
        );
        let parent = respond(
            &listener,
            &calls(&[(
                "delegate_task",
                json!({"description":"read task","paths":[],"read_only":true}),
            )]),
        );
        assert!(has_tool(&parent, "delegate_task"));
        let review = respond(&listener, &full_body());
        assert!(review["messages"].to_string().contains("read only report"));
        let child = respond(
            &listener,
            &calls(&[("create_file", json!({"path":"result.txt","text":"via api"}))]),
        );
        assert!(has_tool(&child, "create_file"));
        assert!(child["messages"].to_string().contains("Review result"));
        respond(&listener, &full_body());
    });
    client.command(&matrix("api", "api"))?;
    client.command(&orchestrate(&session, "baseline", "inspect"))?;
    answer(&mut client, &mut cursor, "你好")?;
    client.command(&matrix("api", "worker"))?;
    client.command(&orchestrate(&session, "read", "inspect"))?;
    approve(&mut client, &mut cursor, "read", "worker")?;
    answer(&mut client, &mut cursor, "你好")?;
    client.command(&matrix("planner", "api"))?;
    client.command(&orchestrate(&session, "write", "write"))?;
    for _ in 0..3 {
        approve(&mut client, &mut cursor, "write", "planner")?;
    }
    answer(&mut client, &mut cursor, "reviewed")?;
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
    assert_eq!(sessions[0].planner, Some(true));
    client.command(&orchestrate(&session, "local", "work"))?;
    for role in ["planner", "planner", "worker", "worker", "planner"] {
        approve(&mut client, &mut cursor, "local", role)?;
    }
    answer(&mut client, &mut cursor, "reviewed")?;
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
    let reply = approval(&mut client, &mut cursor, "stale", "wait")?;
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
            let start = Instant::now();
            while !bin.join("ready").exists() {
                assert!(start.elapsed() < Duration::from_secs(8));
                thread::sleep(Duration::from_millis(10));
            }
            let lock = fs::File::open(bin.join("child"))?;
            assert!(lock.try_lock().is_err());
            client.command(&Command::Cancel {
                session_id: session.clone(),
                task_id: name.into(),
            })?;
            workflow(&mut client, &mut cursor, |e| {
                matches!(
                    e,
                    Payload::TaskStateChanged {
                        state: TaskState::Cancelled
                    }
                )
            })?;
            lock.try_lock()?;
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
