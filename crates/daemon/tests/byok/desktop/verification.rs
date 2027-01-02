use super::*;

#[test]
fn review_counts_external_hunks_without_sending_file_contents() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("工作区");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&model("p", "planner", true))?;
    client.command(&route(Some(reference("p", "planner"))))?;
    let worker = thread::spawn(move || {
        respond(
            &listener,
            &calls(&[(
                "delegate_task",
                json!({"description":"write","paths":["long.txt"]}),
            )]),
        );
        respond(
            &listener,
            &calls(&[(
                "create_file",
                json!({"path":"long.txt","text":"private-file-line\n".repeat(3000)}),
            )]),
        );
        respond(&listener, &full_body());
        let request = respond(&listener, &full_body());
        let messages = &request["messages"];
        assert!(messages.to_string().len() < 4096);
        assert!(!messages.to_string().contains("private-file-line"));
        let summary: Value = serde_json::from_str(
            messages
                .as_array()
                .expect("messages")
                .last()
                .expect("review")["content"]
                .as_str()
                .expect("summary"),
        )
        .expect("json");
        assert_eq!(summary["turn_diff_stat"]["added"], 3000);
        assert_eq!(summary["turn_diff_stat"]["uncounted_files"], 0);
    });
    client.command(&orchestrate(&session, "long", "write"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    workflow(&mut client, &mut cursor, completed)?;
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    let history = flint_storage::History::read_only(&store)?;
    let diffs = history.turn_diffs(&session, 1)?;
    assert!(matches!(
        diffs.as_slice(),
        [(_, flint_storage::StoredText::External { .. })]
    ));
    Ok(())
}

#[test]
fn missing_required_program_blocks_completion_and_keeps_pending_test() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let dir = tmp.path().canonicalize()?.join("missing-adapters");
    flint_storage::History::open(&store)?.register_verifiers(
        1,
        dir.to_str().ok_or("path")?,
        [[0; 32]; 2],
    )?;
    let worker = thread::spawn(move || {
        respond(
            &listener,
            &calls(&[(
                "create_file",
                json!({"path":"src.rs","text":"fn main() {}"}),
            )]),
        );
        respond(&listener, &full_body());
    });
    client.command(&send(&session, "missing", "edit"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let mut failed = false;
    workflow(&mut client, &mut cursor, |payload| {
        if let Payload::Error { code, message, .. } = &payload {
            failed |= code == "workspace_verification_failed" && message.contains("build");
        }
        assert!(
            !matches!(payload, Payload::TextDelta { .. }),
            "unverified answer was published"
        );
        matches!(
            payload,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    })?;
    assert!(failed);
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    let history = flint_storage::History::read_only(&store)?;
    let run = history
        .stop_hook_run(&format!("{session}:missing"))?
        .ok_or("no evidence")?;
    assert_eq!(run.state, flint_storage::StopHookRunState::Failed);
    assert_eq!(run.checks[1].check_id, "build");
    assert_eq!(run.checks[1].exit_code, None);
    assert_eq!(
        run.checks[2].state,
        flint_storage::StopHookCheckState::Pending
    );
    Ok(())
}

// Compile reviewed fixture adapters outside the project. Only the fixture's
// source goes to rustc; the test executable is built from the fixed suite below.
pub(super) fn install(store: &Path, root: &Path) -> Test {
    use std::process::Command as Process;
    let dir = store.with_file_name("adapters");
    fs::create_dir_all(&dir)?;
    let output = Process::new("rustup").args(["which", "rustc"]).output()?;
    assert!(output.status.success());
    let compiler = String::from_utf8(output.stdout)?;
    let compiler = compiler.trim();
    fs::write(
        dir.join("suite.rs"),
        r#"
        #[test]
        fn expected_value() {
            let source = std::fs::read_to_string("src.rs").expect("source");
            if source.trim() != "pub const VALUE: u8 = 2;" {
                println!("{} {}", ["pass","word"].concat(), "hidden-diagnostic");
                panic!("expected_value failed");
            }
        }
    "#,
    )?;
    fs::write(
        dir.join("adapter.rs"),
        r#"
        use std::{env, path::PathBuf, process::{Command, exit}};
        fn main() {
            let root = PathBuf::from(env::args_os().nth(1).expect("root"));
            let program = env::current_exe().expect("program");
            if root.ends_with("apps/service") {
                assert_eq!(env::args().skip(2).collect::<Vec<_>>(), ["go", "test", "./..."]);
                std::fs::write("preset-started", b"ready").expect("record invocation");
            }
            if root.join("slow").exists() {
                println!("\x1b[32m验证进行中\x1b[0m");
                eprintln!("{} {}", ["pass","word"].concat(), "hidden-terminal");
                std::fs::write("started", b"ready").expect("ready");
                std::thread::sleep(std::time::Duration::from_secs(30));
            }
            let status = if program.file_stem().expect("name") == "build" {
                Command::new(env!("FIXTURE_RUSTC"))
                    .args(["--edition=2024","--crate-type=lib","--emit=metadata","-o","check.rmeta"])
                    .arg(root.join("src.rs")).status()
            } else {
                Command::new(program.with_file_name("suite.exe")).current_dir(root).status()
            };
            exit(status.expect("verification").code().expect("exit"));
        }
    "#,
    )?;
    for args in [
        ["--test", "suite.rs", "-o", "suite.exe"],
        ["--edition=2024", "adapter.rs", "-o", "build.exe"],
    ] {
        let build = Process::new(compiler)
            .env("FIXTURE_RUSTC", compiler)
            .current_dir(&dir)
            .args(args)
            .output()?;
        assert!(build.status.success(), "fixture compiler failed");
    }
    fs::copy(dir.join("build.exe"), dir.join("test.exe"))?;
    let status = Process::new(env!("CARGO_BIN_EXE_flint-daemon"))
        .arg("register-verification")
        .arg(store)
        .arg(root)
        .arg(&dir)
        .status()?;
    assert!(status.success(), "adapter registration failed");
    Ok(())
}

fn approve_check(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    turn: &str,
    expected: &str,
    allow: bool,
) -> Test {
    let mut pending = None;
    workflow(client, cursor, |event| match event {
        Payload::ApprovalRequested {
            request_id,
            operation,
            target,
            arguments,
            ..
        } => {
            assert_eq!(operation, expected);
            assert!(target.ends_with(&format!("{operation}.exe")));
            assert_eq!(arguments.len(), 1);
            assert!(arguments[0].ends_with("工作区"));
            pending = Some(request_id);
            true
        }
        Payload::TextDelta { .. } => panic!("unverified answer"),
        Payload::Error { code, message, .. } => {
            assert!(!message.contains("hidden-diagnostic"));
            assert_eq!(code, "workspace_verification_failed");
            false
        }
        _ => false,
    })?;
    let reply = Command::Control {
        session_id: cursor.session_id.clone(),
        command: BackendControl::Reply {
            task_id: turn.into(),
            request_id: pending.ok_or("approval")?,
            approved: allow,
        },
    };
    client.command(&reply)?;
    assert!(client.command(&reply).is_err());
    Ok(())
}

fn source(value: &str) -> String {
    format!("pub const VALUE: u8 = {value};")
}
fn create(value: &str) -> Vec<u8> {
    calls(&[("create_file", json!({"path":"src.rs","text":source(value)}))])
}
fn patch(before: &str, after: &str) -> Vec<u8> {
    let diff = format!("@@ -1,1 +1,1 @@\n-{}\n+{}\n", source(before), source(after));
    calls(&[("apply_patch", json!({"path":"src.rs","patch":diff}))])
}

#[test]
fn saved_preset_is_frozen_for_the_reviewed_adapter_and_still_needs_approval() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("工作区");
    let store = tmp.path().join("private");
    let project = root.join("apps/service");
    fs::create_dir_all(&project)?;
    fs::write(project.join("go.mod"), [])?;
    fs::write(project.join("src.rs"), source("2"))?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&Command::SaveStopHook {
        workspace_id: 1,
        preset_id: "go-test@apps/service".into(),
        timeout_secs: 120,
    })?;
    drop(client);
    server.shutdown()?;
    install(&store, &root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    assert!(matches!(
        client.command(&Command::GetStopHook { workspace_id: 1 })?,
        Reply::StopHook {
            preset: Some(_),
            verifier_registered: true
        }
    ));
    let worker = thread::spawn(move || {
        respond(&listener, &create("1"));
        respond(&listener, &full_body());
        respond(&listener, &full_body());
    });
    client.command(&send(&session, "preset", "edit"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    approve_check(&mut client, &mut cursor, "preset", "build", true)?;
    let mut pending = None;
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::ApprovalRequested {
            operation,
            target,
            arguments,
            request_id,
            impact,
            ..
        } = event
        {
            assert_eq!(operation, "test");
            assert!(target.ends_with("test.exe"));
            assert!(Path::new(&arguments[0]).ends_with("apps/service"));
            assert_eq!(arguments[1..], ["go", "test", "./..."]);
            assert!(impact.contains("120"));
            pending = Some(request_id);
            return true;
        }
        false
    })?;
    let started = store.with_file_name("adapters").join("preset-started");
    assert!(!started.exists());
    client.command(&Command::ClearStopHook { workspace_id: 1 })?;
    client.command(&Command::Control {
        session_id: session.clone(),
        command: BackendControl::Reply {
            task_id: "preset".into(),
            request_id: pending.ok_or("approval")?,
            approved: true,
        },
    })?;
    workflow(&mut client, &mut cursor, completed)?;
    assert!(started.is_file());
    fs::remove_file(&started)?;

    // A manifest can disappear while the approval is on screen. The
    // unchanged project directory alone must not authorize an adapter run.
    client.command(&Command::SaveStopHook {
        workspace_id: 1,
        preset_id: "go-test@apps/service".into(),
        timeout_secs: 120,
    })?;
    client.command(&send(&session, "stale", "check"))?;
    approve_check(&mut client, &mut cursor, "stale", "build", true)?;
    let mut pending = None;
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::ApprovalRequested {
            operation,
            request_id,
            ..
        } = event
        {
            assert_eq!(operation, "test");
            pending = Some(request_id);
            return true;
        }
        false
    })?;
    fs::remove_file(project.join("go.mod"))?;
    client.command(&Command::Control {
        session_id: session,
        command: BackendControl::Reply {
            task_id: "stale".into(),
            request_id: pending.ok_or("approval")?,
            approved: true,
        },
    })?;
    let mut blocked = false;
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::Error { ref message, .. } = event {
            blocked |= message.contains("project marker unavailable");
        }
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    })?;
    assert!(blocked && !started.exists());
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn direct_planner_answers_require_the_registered_checks_and_honor_repair_limits() -> Test {
    use flint_storage::{StopHookCheckState, StopHookRunState};
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("工作区");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    fs::write(root.join("src.rs"), source("1"))?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&model("p", "planner", true))?;
    client.command(&route(Some(reference("p", "planner"))))?;
    drop(client);
    server.shutdown()?;
    install(&store, &root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let worker = thread::spawn(move || {
        for step in ["deny", "fail", "retry", "pass", "missing"] {
            let body = respond(&listener, &full_body());
            assert_eq!(body["model"], "planner");
            assert!(has_tool(&body, "delegate_task"));
            assert!(!has_tool(&body, "apply_patch"));
            let messages = body["messages"].to_string();
            assert_eq!(messages.contains("FailedCheck"), step == "retry");
            assert!(
                !messages.contains("expected_value") && !messages.contains("hidden-diagnostic")
            );
        }
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    for (turn, expected) in [
        ("deny", TaskState::Failed),
        ("fail", TaskState::BudgetExceeded),
        ("pass", TaskState::Completed),
        ("missing", TaskState::Failed),
    ] {
        if turn == "pass" {
            fs::write(root.join("src.rs"), source("2"))?;
        } else if turn == "missing" {
            fs::remove_file(tmp.path().join("adapters/test.exe"))?;
        }
        client.command(&orchestrate(&session, turn, "verify the project"))?;
        for _ in 0..if turn == "fail" { 2 } else { 1 } {
            approve_check(&mut client, &mut cursor, turn, "build", true)?;
            if turn != "missing" {
                approve_check(&mut client, &mut cursor, turn, "test", turn != "deny")?;
            }
        }
        let mut answer = String::new();
        let mut limit = false;
        workflow(&mut client, &mut cursor, |event| match event {
            Payload::TextDelta { text } => {
                answer.push_str(&text);
                false
            }
            Payload::Error { code, .. } => {
                limit |= code == "verification_repair_limit";
                false
            }
            Payload::ApprovalRequested { .. } => panic!("unexpected extra check"),
            Payload::TaskStateChanged { state } => state == expected,
            _ => false,
        })?;
        assert_eq!(limit, turn == "fail");
        assert_eq!(answer, if turn == "pass" { "你好" } else { "" });
    }
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    let history = flint_storage::History::read_only(&store)?;
    for id in ["deny", "fail", "fail:1", "pass", "missing"] {
        let run = history
            .stop_hook_run(&format!("{session}:{id}"))?
            .ok_or("missing run")?;
        assert_eq!(run.checks.len(), 4);
        assert_eq!(run.checks[1].exit_code, Some(0));
        let test = &run.checks[2];
        assert_eq!(test.check_id, "test");
        if id == "pass" {
            assert_eq!(test.exit_code, Some(0));
            assert_eq!(run.state, StopHookRunState::Passed);
        } else {
            assert_eq!(run.state, StopHookRunState::Failed);
            assert_eq!(run.checks[3].state, StopHookCheckState::Pending);
            if id.starts_with("fail") {
                assert!(test.exit_code.is_some_and(|code| code != 0));
                let diagnostic = test.summary.as_deref().ok_or("missing diagnostic")?;
                assert!(diagnostic.contains("expected_value failed"));
                assert!(!diagnostic.contains("hidden-diagnostic"));
            } else {
                assert_eq!(test.exit_code, None);
            }
        }
    }
    Ok(())
}

#[test]
fn read_only_check_failure_returns_to_planner_for_a_new_approved_repair() -> Test {
    use flint_storage::StopHookRunState;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("工作区");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    fs::write(root.join("src.rs"), source("1"))?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&model("p", "planner", true))?;
    client.command(&route(Some(reference("p", "planner"))))?;
    drop(client);
    server.shutdown()?;
    install(&store, &root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let worker = thread::spawn(move || {
        let delegate = |args| calls(&[("delegate_task", args)]);
        respond(
            &listener,
            &calls(&[(
                "propose_plan",
                json!({
                    "steps":[{"description":"verify and repair","paths":["src.rs"]}]
                }),
            )]),
        );
        respond(
            &listener,
            &delegate(json!({"description":"verify","read_only":true,"paths":[]})),
        );
        let inspect = respond(&listener, &full_body());
        assert_eq!(inspect["model"], "local");
        assert!(!has_tool(&inspect, "apply_patch"));
        let repair = json!({"description":"repair","paths":["src.rs"]});
        let mut retry = repair.clone();
        retry["retry_of"] = json!("step-1");
        let review = respond(&listener, &delegate(retry));
        assert_eq!(review["model"], "planner");
        assert_eq!(review["max_tokens"], 1024);
        let messages = review["messages"].as_array().expect("messages");
        let error = messages.last().expect("failed check")["content"]
            .as_str()
            .expect("report");
        let report: Value =
            serde_json::from_str(error.strip_prefix("Error: ").expect("failed step"))
                .expect("report JSON");
        assert_eq!(report["workspace_verified"], false);
        assert_eq!(report["checks"], json!({"build":"passed","test":"failed"}));
        assert_eq!(report["failed_check"]["check"], "test");
        assert_eq!(report["failed_check"]["timed_out"], false);
        assert!(
            report["failed_check"]["exit_code"]
                .as_i64()
                .is_some_and(|n| n != 0)
        );
        assert!(
            error.contains("FailedCheck")
                && !error.contains("expected_value")
                && !error.contains("hidden-diagnostic")
        );
        let wrong_retry = respond(
            &listener,
            &delegate(json!({"description":"repair","paths":["other.rs"]})),
        );
        assert_eq!(wrong_retry["model"], "planner");
        assert!(
            wrong_retry["messages"]
                .to_string()
                .contains("Delegate a new repair")
        );
        let outside = respond(&listener, &delegate(repair));
        assert_eq!(outside["model"], "planner");
        assert!(
            outside["messages"]
                .to_string()
                .contains("plan approval for every exact path")
        );
        let writer = respond(&listener, &patch("1", "2"));
        assert_eq!(writer["model"], "local");
        assert!(has_tool(&writer, "apply_patch"));
        respond(&listener, &full_body());
        let final_request = respond(&listener, &full_body());
        assert_eq!(final_request["model"], "planner");
        assert_eq!(final_request["max_tokens"], 4096);
        let report: Value = serde_json::from_str(
            final_request["messages"]
                .as_array()
                .expect("messages")
                .last()
                .expect("report")["content"]
                .as_str()
                .expect("summary"),
        )
        .expect("report JSON");
        assert_eq!(report["step_id"], "step-2");
        assert_eq!(report["workspace_verified"], true);
        assert_eq!(report["checks"], json!({"build":"passed","test":"passed"}));
    });
    client.command(&Command::Send {
        session_id: session.clone(),
        turn_id: "verify".into(),
        mode: Some(AgentMode::Plan),
        role: ModelRole::Planner,
        prompt: "verify and repair".into(),
    })?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    approve_next(&mut client, &mut cursor, "verify", "approve_plan")?;
    for op in ["build", "test", "build", "test"] {
        approve_check(&mut client, &mut cursor, "verify", op, true)?;
    }
    workflow(&mut client, &mut cursor, completed)?;
    worker.join().expect("provider");
    assert_eq!(fs::read_to_string(root.join("src.rs"))?.trim(), source("2"));
    assert!(!root.join("other.rs").exists());
    drop(client);
    server.shutdown()?;
    let history = flint_storage::History::read_only(&store)?;
    for (suffix, state) in [
        ("", StopHookRunState::Failed),
        (":1", StopHookRunState::Passed),
    ] {
        let run = history
            .stop_hook_run(&format!("{session}:verify{suffix}"))?
            .ok_or("missing evidence")?;
        assert_eq!(run.state, state);
    }
    Ok(())
}

#[test]
fn compiler_and_test_failures_repair_under_fresh_approvals_before_final_review() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("工作区");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    drop(client);
    server.shutdown()?;
    install(&store, &root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    client.command(&model("p", "planner", true))?;
    client.command(&route(Some(reference("p", "planner"))))?;
    let worker = thread::spawn(move || {
        respond(
            &listener,
            &calls(&[(
                "delegate_task",
                json!({"description":"supply value","paths":["src.rs"]}),
            )]),
        );
        respond(&listener, &create("false"));
        for (old, new, diagnostic) in [("false", "1", "E0308"), ("1", "2", "expected_value failed")]
        {
            respond(&listener, &full_body());
            let correction = respond(&listener, &patch(old, new));
            assert_eq!(correction["model"], "local");
            let message = correction["messages"]
                .as_array()
                .expect("messages")
                .last()
                .expect("repair")["content"]
                .as_str()
                .expect("evidence");
            assert!(
                message.contains("FailedCheck") && message.contains(diagnostic),
                "expected {diagnostic}"
            );
            assert!(!message.contains("hidden-diagnostic"));
        }
        respond(&listener, &full_body());
        let review = respond(&listener, &full_body());
        assert_eq!(review["model"], "planner");
        assert_eq!(review["max_tokens"], 4096);
        let last = review["messages"]
            .as_array()
            .expect("messages")
            .last()
            .expect("report")["content"]
            .as_str()
            .expect("json");
        let report: Value = serde_json::from_str(last).expect("summary");
        assert_eq!(report["checks"], json!({"build":"passed","test":"passed"}));
        assert_eq!(report["turn_diff_stat"]["added"], 1);
        assert_eq!(report["turn_diff_stat"]["removed"], 0);
        assert_eq!(report["turn_diff_stat"]["paths"], json!(["src.rs"]));
        assert!(!last.contains("E0308") && !last.contains("expected_value"));
    });
    client.command(&orchestrate(&session, "fix", "repair"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    for op in ["build", "build", "test", "build", "test"] {
        approve_check(&mut client, &mut cursor, "fix", op, true)?;
    }
    let mut answer = String::new();
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::TextDelta { text } = &event {
            answer.push_str(text);
        }
        completed(event)
    })?;
    worker.join().expect("provider");
    assert_eq!(answer, "你好");
    let read = |after| Command::ReadTerminal {
        session_id: session.clone(),
        turn_id: "fix".into(),
        after: WireU64(after),
    };
    let Reply::TerminalPage {
        text,
        next,
        dropped,
        more,
        ..
    } = client.command(&read(0))?
    else {
        panic!("missing completed verification terminal")
    };
    assert!(!more && dropped.0 == 0 && next.0 == text.len() as u64);
    assert!(text.contains("E0308") && text.contains("test result: ok"));
    assert!(!text.contains("hidden-diagnostic"));
    assert!(client.command(&read(1)).is_err());
    assert!(client.command(&read(next.0 + 1)).is_err());
    assert!(
        matches!(client.command(&read(next.0))?, Reply::TerminalPage {text, more:false, ..} if text.is_empty())
    );
    assert_eq!(fs::read_to_string(root.join("src.rs"))?.trim(), source("2"));
    drop(client);
    server.shutdown()?;
    let history = flint_storage::History::read_only(&store)?;
    for (suffix, index, marker) in [
        ("", 1, "E0308"),
        (":1", 2, "expected_value failed"),
        (":2", 2, "test result: ok"),
    ] {
        let run = history
            .stop_hook_run(&format!("{session}:fix{suffix}"))?
            .ok_or("missing evidence")?;
        let item = &run.checks[index];
        assert_eq!(item.exit_code == Some(0), suffix == ":2");
        let summary = item.summary.as_deref().ok_or("missing summary")?;
        assert!(summary.contains(marker) && !summary.contains("hidden-diagnostic"));
        assert_eq!(run.checks.len(), 4);
    }
    assert_eq!(
        history
            .usage_page(flint_storage::UsageScope::Session(&session), None, 12)?
            .len(),
        8
    );
    Ok(())
}

#[test]
fn verification_denial_repeated_failure_and_image_changes_never_pass() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("工作区");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    drop(client);
    server.shutdown()?;
    install(&store, &root)?;
    let dir = store.with_file_name("adapters");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    assert!(
        client
            .command(&Command::AddWorkspace {
                root_path: dir.to_string_lossy().into_owned()
            })
            .is_err()
    );
    let worker = thread::spawn(move || {
        respond(&listener, &create("false"));
        respond(&listener, &full_body());
        respond(&listener, &full_body());
        let retry = respond(&listener, &full_body());
        assert!(retry["messages"].to_string().contains("E0308"));
        for _ in 0..3 {
            respond(&listener, &full_body());
        }
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let terminal =
        |client: &mut LocalHistoryClient, cursor: &mut SessionCursor, expected: TaskState| {
            workflow(client, cursor, |event| {
                assert!(!matches!(event, Payload::TextDelta { .. }));
                matches!(event,Payload::TaskStateChanged{state} if state==expected)
            })
        };
    client.command(&send(&session, "deny", "create"))?;
    approve_check(&mut client, &mut cursor, "deny", "build", false)?;
    terminal(&mut client, &mut cursor, TaskState::Failed)?;
    assert!(!dir.join("check.rmeta").exists());
    let read = |turn: &str, after| Command::ReadTerminal {
        session_id: session.clone(),
        turn_id: turn.into(),
        after: WireU64(after),
    };
    assert!(
        matches!(client.command(&read("deny",0))?, Reply::TerminalPage {text, ..} if text.is_empty())
    );
    client.command(&send(&session, "repeat", "check"))?;
    for _ in 0..2 {
        approve_check(&mut client, &mut cursor, "repeat", "build", true)?;
    }
    terminal(&mut client, &mut cursor, TaskState::BudgetExceeded)?;
    fs::write(root.join("slow"), "")?;
    client.command(&send(&session, "stop", "check"))?;
    approve_check(&mut client, &mut cursor, "stop", "build", true)?;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !dir.join("started").exists() {
        assert!(std::time::Instant::now() < deadline, "check did not start");
        thread::sleep(Duration::from_millis(10));
    }
    drop(client);
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    assert!(matches!(
        client.command(&read("repeat", 0))?,
        Reply::NoTerminal {}
    ));
    let mut offset = 0;
    let mut display = String::new();
    while !display.contains("验证进行中") || !display.contains("[redacted sensitive output]") {
        assert!(std::time::Instant::now() < deadline, "live output missing");
        let Reply::TerminalPage {
            text,
            next,
            dropped,
            more,
            ..
        } = client.command(&read("stop", offset))?
        else {
            panic!("live verification terminal")
        };
        assert!(more && dropped.0 == 0);
        assert_eq!(next.0, offset + text.len() as u64);
        offset = next.0;
        display.push_str(&text);
        thread::sleep(Duration::from_millis(12));
    }
    assert!(!display.contains("hidden-terminal") && !display.contains('\x1b'));
    assert_eq!(display.matches("验证进行中").count(), 1);
    client.command(&Command::Cancel {
        session_id: session.clone(),
        task_id: "stop".into(),
    })?;
    terminal(&mut client, &mut cursor, TaskState::Cancelled)?;
    fs::remove_file(root.join("slow"))?;
    client.command(&send(&session, "replace", "check"))?;
    let mut pending = None;
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::ApprovalRequested { request_id, .. } = event {
            pending = Some(request_id);
            return true;
        }
        false
    })?;
    fs::rename(dir.join("build.exe"), dir.join("previous.exe"))?;
    fs::copy(dir.join("previous.exe"), dir.join("build.exe"))?;
    let request_id = pending.ok_or("missing approval")?;
    client.command(&Command::Control {
        session_id: session.clone(),
        command: BackendControl::Reply {
            task_id: "replace".into(),
            request_id: request_id.clone(),
            approved: true,
        },
    })?;
    terminal(&mut client, &mut cursor, TaskState::Failed)?;
    fs::write(dir.join("build.exe"), "changed program")?;
    client.command(&send(&session, "tamper", "check"))?;
    workflow(&mut client, &mut cursor, |event| {
        assert!(!matches!(
            event,
            Payload::ApprovalRequested { .. } | Payload::TextDelta { .. }
        ));
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    })?;
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    let history = flint_storage::History::read_only(&store)?;
    for (id, state) in [
        ("deny", flint_storage::StopHookCheckState::Failed),
        ("stop", flint_storage::StopHookCheckState::Cancelled),
        ("replace", flint_storage::StopHookCheckState::Failed),
        ("tamper", flint_storage::StopHookCheckState::Failed),
    ] {
        let run = history
            .stop_hook_run(&format!("{session}:{id}"))?
            .ok_or("missing run")?;
        assert_eq!(run.checks[1].state, state);
        assert_eq!(run.checks[1].exit_code, None);
        assert_eq!(
            run.checks[2].state,
            flint_storage::StopHookCheckState::Pending
        );
    }
    assert_ne!(
        history
            .permission_request(&request_id)?
            .ok_or("missing approval")?
            .state,
        flint_storage::PermissionRequestState::Consumed
    );
    assert!(
        history
            .stop_hook_run(&format!("{session}:repeat:2"))?
            .is_none()
    );
    Ok(())
}
