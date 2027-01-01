use super::*;
use flint_protocol::{CliEngineKind as Kind, CliEngineProfile};
use std::{env, process::Command as Process, time::Instant};

fn request_approval(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    turn: &str,
    prompt: &str,
) -> Result<Command, Box<dyn std::error::Error>> {
    client.command(&Command::SendCli {
        session_id: cursor.session_id.clone(),
        turn_id: turn.into(),
        prompt: prompt.into(),
    })?;
    pending_approval(client, cursor, turn, prompt)
}

fn pending_approval(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    turn: &str,
    prompt: &str,
) -> Result<Command, Box<dyn std::error::Error>> {
    let mut request = None;
    workflow(client, cursor, |payload| match payload {
        Payload::ApprovalRequested {
            request_id,
            operation,
            arguments,
            ..
        } => {
            assert_eq!(operation, "cli_engine");
            assert!(!arguments.iter().any(|a| a.contains(prompt)));
            request = Some(request_id);
            true
        }
        Payload::TextDelta { .. } => panic!("unapproved output"),
        _ => false,
    })?;
    Ok(Command::Control {
        session_id: cursor.session_id.clone(),
        command: BackendControl::Reply {
            task_id: turn.into(),
            request_id: request.ok_or("missing approval")?,
            approved: true,
        },
    })
}

fn start(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    turn: &str,
    prompt: &str,
) -> Test {
    let reply = request_approval(client, cursor, turn, prompt)?;
    client.command(&reply)?;
    Ok(())
}

fn select(id: &str) -> Command {
    Command::SelectSessionCliEngine {
        session_id: "chat-1".into(),
        profile_id: Some(id.into()),
    }
}

#[test]
fn subscription_engines() -> Test {
    // Isolate PATH in a separate test process. Never probe the host PATH.
    if env::var_os("FLINT_ENGINE_FIXTURE").is_none() {
        let tmp = tempfile::tempdir()?;
        let bin = tmp.path().join("bin");
        fs::create_dir(&bin)?;
        let file = |name: &str| bin.join(format!("{name}{}", env::consts::EXE_SUFFIX));
        assert!(
            Process::new("rustc")
                .args(["--edition=2024", "tests/fixtures/engines.rs", "-o"])
                .arg(file("codex"))
                .status()?
                .success()
        );
        for stem in ["claude", "gemini", "plain"] {
            fs::copy(file("codex"), file(stem))?;
        }
        // Inherit both output pipes, block on stdin, and hold a file lock.
        // Neither an early leader exit nor a timeout may strand a descendant.
        for mode in ["exit-early", "stall"] {
            let dir = tmp.path().join(mode);
            fs::create_dir(&dir)?;
            let mut command = Process::new(file("plain"));
            command.arg(mode).current_dir(&dir).env_clear();
            let start = Instant::now();
            let result = flint_cli_host::stream(
                command,
                if mode == "stall" { &[0; 65536] } else { &[] },
                start + Duration::from_secs(3),
                || false,
                |_, _| Ok(()),
            );
            if mode == "exit-early" {
                assert_eq!(result?.code(), Some(2));
            } else {
                assert_eq!(
                    result.expect_err("blocked CLI must time out").kind(),
                    std::io::ErrorKind::TimedOut
                );
            }
            assert!(start.elapsed() < Duration::from_secs(6));
            assert!(dir.join("ready").exists());
            fs::File::open(dir.join("child"))?.try_lock()?;
        }
        assert!(
            Process::new(env::current_exe()?)
                .args([
                    "--exact",
                    thread::current().name().ok_or("test name")?,
                    "--nocapture"
                ])
                .env("FLINT_ENGINE_FIXTURE", tmp.path())
                .env("PATH", &bin)
                .status()?
                .success()
        );
        assert!(tmp.path().join("tested").is_file());
        return Ok(());
    }
    let tmp = std::path::PathBuf::from(env::var_os("FLINT_ENGINE_FIXTURE").ok_or("fixture")?);
    let store = tmp.join("store");
    let bin = tmp.join("bin");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let Reply::DetectedCliEngines { engines } = client.command(&Command::ProbeCliEngines {})?
    else {
        panic!("probe")
    };
    assert_eq!(
        engines
            .iter()
            .filter(|e| e.available && e.version_hint.as_deref() == Some("1.2.3"))
            .count(),
        3
    );
    assert!(
        !engines
            .iter()
            .find(|e| e.name == "Antigravity")
            .ok_or("missing status")?
            .available
    );
    let executable = |name: &str| bin.join(format!("{name}{}", env::consts::EXE_SUFFIX));
    fs::copy(executable("plain"), executable("antigravity"))?;
    let before = Instant::now();
    let Reply::DetectedCliEngines { engines } = client.command(&Command::ProbeCliEngines {})?
    else {
        panic!("probe")
    };
    assert!(before.elapsed() < Duration::from_secs(5));
    assert!(
        engines
            .iter()
            .any(|e| e.name == "Antigravity" && e.available && e.version_hint.is_none())
    );
    client.command(&Command::Create { workspace_id: None })?;
    let mut cursor = SessionCursor {
        session_id: "chat-1".into(),
        after: None,
    };
    for (id, kind) in [
        ("plain", Kind::Custom),
        ("codex", Kind::Codex),
        ("claude", Kind::ClaudeCode),
        ("gemini", Kind::Antigravity),
    ] {
        let profile = CliEngineProfile {
            id: id.into(),
            name: id.into(),
            kind,
            program: bin
                .join(format!("{id}{}", env::consts::EXE_SUFFIX))
                .to_string_lossy()
                .into_owned(),
            args: if kind == Kind::Custom {
                vec!["--plain".into()]
            } else {
                vec![]
            },
            detected_version: None,
            verified_digest_short: None,
            enabled: true,
        };
        client.command(&Command::SaveCliEngineProfile {
            profile: profile.clone(),
        })?;
        client.command(&select(id))?;
        client.command(&Command::SaveCliEngineProfile { profile })?;
        start(&mut client, &mut cursor, id, "检查")?;
        let mut answer = String::new();
        let mut thinking = String::new();
        let mut calls = Vec::new();
        let mut usage = false;
        workflow(&mut client, &mut cursor, |event| {
            match event {
                Payload::TextDelta { text } => answer.push_str(&text),
                Payload::ThinkingDelta { text } => thinking.push_str(&text),
                Payload::ToolStarted { call_id, .. } if call_id.starts_with("cli-step-") => {
                    calls.push(call_id)
                }
                Payload::ToolCompleted {
                    call_id,
                    success: true,
                    ..
                } if call_id.starts_with("cli-step-") => calls.push(call_id),
                Payload::UsageUpdated { usage: row } => {
                    usage = row.input_tokens == Some(8)
                        && row.output_tokens == Some(3)
                        && row.cost.is_none()
                }
                Payload::TaskStateChanged {
                    state: TaskState::Completed,
                } => return true,
                _ => (),
            }
            false
        })?;
        assert_eq!(answer, "完成");
        if kind != Kind::Custom {
            assert_eq!(thinking, "思考");
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[0], calls[1]);
            assert!(usage);
        }
    }
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let sessions = Command::Sessions {
        before: None,
        archived: None,
    };
    let Reply::Sessions {
        sessions: rows,
        settings,
        ..
    } = client.command(&sessions)?
    else {
        panic!("sessions")
    };
    assert_eq!(rows[0].cli_engine_id.as_deref(), Some("gemini"));
    assert_eq!(settings.cli_engines.len(), 4);
    assert!(settings.cli_engines.iter().all(|p| {
        p.verified_digest_short
            .as_ref()
            .is_some_and(|s| s.len() == 12)
    }));
    start(&mut client, &mut cursor, "split", "split")?;
    let mut redacted = String::new();
    let mut thinking = String::new();
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::TextDelta { text } = &event {
            redacted.push_str(text);
        }
        if let Payload::ThinkingDelta { text } = &event {
            thinking.push_str(text);
        }
        completed(event)
    })?;
    assert_eq!(redacted, "[redacted sensitive output]");
    assert_eq!(thinking, redacted);
    start(&mut client, &mut cursor, "error", "error")?;
    let mut errors = Vec::new();
    let mut interrupted = Vec::new();
    workflow(&mut client, &mut cursor, |event| {
        match &event {
            Payload::Error { code, .. } => errors.push(code.clone()),
            Payload::ToolStarted { call_id, .. }
            | Payload::ToolCompleted {
                call_id,
                success: false,
                ..
            } if call_id.starts_with("cli-step-") => interrupted.push(call_id.clone()),
            _ => (),
        }
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    })?;
    assert_eq!(errors, ["cli_ask_failed"]);
    assert_eq!(interrupted.len(), 2);
    assert_eq!(interrupted[0], interrupted[1]);
    start(&mut client, &mut cursor, "cancel", "cancel")?;
    workflow(
        &mut client,
        &mut cursor,
        |e| matches!(e,Payload::TextDelta{text} if text=="live\n"),
    )?;
    let file = fs::File::open(bin.join("child"))?;
    assert!(file.try_lock().is_err());
    let before = Instant::now();
    client.command(&Command::Cancel {
        session_id: "chat-1".into(),
        task_id: "cancel".into(),
    })?;
    workflow(&mut client, &mut cursor, |event| {
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Cancelled
            }
        )
    })?;
    assert!(before.elapsed() < Duration::from_secs(6));
    file.try_lock()?;
    client.command(&Command::SetRouting {
        routing: RoleRouting {
            planner_cli: Some("gemini".into()),
            ..Default::default()
        },
    })?;
    client.command(&Command::SelectPlanner {
        session_id: cursor.session_id.clone(),
        enabled: true,
    })?;
    for turn in ["final-only", "bad-frame"] {
        client.command(&orchestrate(&cursor.session_id, turn, turn))?;
        let reply = pending_approval(&mut client, &mut cursor, turn, turn)?;
        client.command(&reply)?;
        let mut text = String::new();
        let mut errors = Vec::new();
        workflow(&mut client, &mut cursor, |event| {
            match event {
                Payload::TextDelta { text: part } => text.push_str(&part),
                Payload::Error { code, .. } => errors.push(code),
                Payload::TaskStateChanged {
                    state: TaskState::Completed,
                } => return turn == "final-only",
                Payload::TaskStateChanged {
                    state: TaskState::Failed,
                } => return turn == "bad-frame",
                _ => (),
            }
            false
        })?;
        if turn == "final-only" {
            assert_eq!(text, "final reply");
            assert!(errors.is_empty());
        } else {
            assert!(text.is_empty());
            assert_eq!(errors, ["cli_engine_failed"]);
        }
    }
    client.command(&select("gemini"))?;
    let reply = request_approval(&mut client, &mut cursor, "disabled", "检查")?;
    let mut profile = settings
        .cli_engines
        .into_iter()
        .find(|p| p.id == "gemini")
        .ok_or("gemini")?;
    profile.enabled = false;
    client.command(&Command::SaveCliEngineProfile {
        profile: profile.clone(),
    })?;
    client.command(&reply)?;
    workflow(&mut client, &mut cursor, |event| {
        assert!(!matches!(
            event,
            Payload::TextDelta { .. } | Payload::ApprovalResolved { approved: true, .. }
        ));
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    })?;
    assert!(client.command(&select("gemini")).is_err());
    profile.enabled = true;
    client.command(&Command::SaveCliEngineProfile { profile })?;
    client.command(&select("gemini"))?;
    // Change the registered bytes while preserving the executable name.
    fs::OpenOptions::new()
        .append(true)
        .open(executable("gemini"))?
        .write_all(b"changed")?;
    client.command(&Command::SendCli {
        session_id: cursor.session_id.clone(),
        turn_id: "changed".into(),
        prompt: "检查".into(),
    })?;
    workflow(&mut client, &mut cursor, |event| {
        assert!(!matches!(
            event,
            Payload::TextDelta { .. } | Payload::ApprovalRequested { .. }
        ));
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    })?;
    client.command(&Command::RemoveCliEngineProfile {
        id: "gemini".into(),
    })?;
    assert!(client.command(&select("gemini")).is_err());
    let Reply::Sessions { sessions: rows, .. } = client.command(&sessions)? else {
        panic!("sessions")
    };
    assert!(rows[0].cli.is_none() && rows[0].cli_engine_id.is_none());
    drop(client);
    server.shutdown()?;
    fs::write(tmp.join("tested"), [])?;
    Ok(())
}
