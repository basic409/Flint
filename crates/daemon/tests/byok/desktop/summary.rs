use super::*;
use flint_protocol::{CompactionState, CompressionConfig};

fn await_compaction(
    client: &mut LocalHistoryClient,
    session: &str,
) -> Result<CompactionState, Box<dyn std::error::Error>> {
    for _ in 0..300 {
        let Reply::ContextCompaction { state } = client.command(&Command::CompactionStatus {
            session_id: session.into(),
        })?
        else {
            return Err("missing status".into());
        };
        if state != CompactionState::Running {
            return Ok(state);
        }
        thread::sleep(Duration::from_millis(20));
    }
    Err("summary did not finish".into())
}

#[test]
fn manual_compaction_is_tool_free_metered_and_keeps_the_original_turn() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    configure_summary(&mut client)?;
    super::s38::set_goal(&mut client, &session)?;
    client.command(&Command::SetCompression {
        compression: CompressionConfig {
            auto_enabled: false,
            threshold_tokens: Some(1),
            threshold_percent: None,
        },
    })?;
    let compact = || Command::CompactContext {
        session_id: session.clone(),
    };
    assert!(matches!(
        client.command(&compact())?,
        Reply::ContextCompaction {
            state: CompactionState::Empty
        }
    ));
    let mut db = flint_storage::History::open(&store)?;
    let usage = serde_json::from_value(json!({
        "request_id":"seed","provider":"p","model":"local","role":"Executor","confidence":"Unknown"
    }))?;
    let original = concat!("只改 src/main.rs\n", "密", "码", "字段需要隐藏");
    db.start_streamed_ask(&session, "seed", "seed", original, &usage, 1)?
        .finish(flint_storage::AskOutcome::Answered("完成检查"), 2)?;
    let before = db.event_head(&session)?;
    assert!(db.automatic_summary_batch(&session, 4096, 4096)?.is_none());
    assert!(matches!(
        client.command(&compact())?,
        Reply::ContextCompaction {
            state: CompactionState::Running
        }
    ));
    let (mut socket, _) = listener.accept()?;
    let body: Value = serde_json::from_slice(&read_request(&mut socket))?;
    assert_eq!(body["model"], "summary");
    assert!(body["tools"].is_null());
    let messages = body["messages"].to_string();
    assert!(messages.contains("工程交接单") && messages.contains("只改 src/main.rs"));
    assert!(messages.contains("- [ ] test 保留记录"));
    assert!(!messages.contains("字段需要隐藏"));
    assert!(matches!(
        client.command(&compact())?,
        Reply::ContextCompaction {
            state: CompactionState::Running
        }
    ));
    assert!(client.command(&send(&session, "busy", "wait")).is_err());
    for command in [
        Command::SelectModel {
            session_id: session.clone(),
            model: Some(reference("p", "local")),
        },
        Command::SelectPlanner {
            session_id: session.clone(),
            enabled: false,
        },
        Command::SelectCli {
            session_id: session.clone(),
        },
        Command::DeleteSession {
            session_id: session.clone(),
        },
    ] {
        assert!(matches!(
            client.command(&command),
            Err(LocalIpcError::Backend(BackendError::Rejected { reason }))
                if reason.contains("正在压缩")
        ));
    }
    assert!(matches!(
        client.command(&Command::Shutdown { force: false })?,
        Reply::ShutdownBusy { active_tasks: 1 }
    ));
    let answer = String::from_utf8(full_body())?
        .replace("你好", concat!("交接摘要\\n", "密", "码", "字段不应回放"));
    reply_sse(&mut socket, answer.as_bytes());
    assert_eq!(
        await_compaction(&mut client, &session)?,
        CompactionState::Completed
    );
    let context = db.chat_context(&session)?;
    assert_eq!(context.len(), 1);
    assert!(context[0].0.contains("through #1"));
    assert!(context[0].1.contains("交接摘要") && !context[0].1.contains("字段不应回放"));
    assert_eq!(db.last_turn(&session)?, 1);
    assert_eq!(db.event_head(&session)?, before);
    assert_eq!(db.next_export_turn(&session, 0, 1)?.user_text, original);
    let ledger = db.usage_page(flint_storage::UsageScope::Session(&session), None, 10)?;
    assert_eq!(ledger.len(), 2);
    assert_eq!(ledger[0].usage.role, ModelRole::Summarizer);
    assert_eq!(ledger[0].usage.input_tokens, Some(12));
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn s38_goal_survives_manual_and_auto_compaction_with_truncated_tool_output() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    fs::create_dir(&root)?;
    let padding = "中🚀".repeat(8000);
    fs::write(
        root.join("large.txt"),
        format!("HEAD{padding}MIDDLE{padding}TAIL"),
    )?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    configure_summary(&mut client)?;
    s38::set_goal(&mut client, &session)?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let worker = thread::spawn(move || {
        let read = calls(&[("read_file", json!({"path":"large.txt"}))]);
        let answer = full_body();
        let first = respond(&listener, &read);
        let before = respond(&listener, &answer);
        let manual = respond(&listener, &answer);
        let middle = respond(&listener, &answer);
        let auto = respond(&listener, &answer);
        let last = respond(&listener, &read);
        let after = respond(&listener, &answer);
        for (index, request) in [&first, &before, &manual, &middle, &auto, &last, &after]
            .into_iter()
            .enumerate()
        {
            let system = &request["messages"][0];
            assert_eq!(system["role"], "system");
            let anchor = system["content"].as_str().expect("system prompt");
            let mark = if index < 3 { "[ ]" } else { "[x]" };
            assert_eq!(anchor.matches("交付清单").count(), 1);
            assert_eq!(anchor.matches("test 保留记录").count(), 1);
            assert!(anchor.contains(&format!("- {mark} test 保留记录")));
        }
        for request in [&manual, &auto] {
            assert_eq!(request["model"], "summary");
            assert!(request["tools"].is_null());
        }
        assert!(middle["messages"].to_string().contains("through #1"));
        assert!(last["messages"].to_string().contains("through #2"));
        for request in [&before, &after] {
            let result = request["messages"]
                .as_array()
                .expect("messages")
                .last()
                .expect("tool");
            assert_eq!(result["role"], "tool");
            let text = result["content"].as_str().expect("excerpt");
            assert!(text.contains("Retained output lines") && !text.contains("MIDDLE"));
            assert!(text.contains("\nHEAD中🚀") && text.ends_with("中🚀TAIL"));
        }
    });
    client.command(&send(&session, "first", "读取文件"))?;
    workflow(&mut client, &mut cursor, completed)?;
    client.command(&Command::CompactContext {
        session_id: session.clone(),
    })?;
    assert_eq!(
        await_compaction(&mut client, &session)?,
        CompactionState::Completed
    );
    client.command(&Command::ToggleGoalCriterion {
        chat_id: session.clone(),
        criterion_id: "test".into(),
        done: true,
    })?;
    client.command(&send(&session, "middle", "继续"))?;
    workflow(&mut client, &mut cursor, completed)?;
    client.command(&Command::SetCompression {
        compression: CompressionConfig {
            auto_enabled: true,
            threshold_tokens: Some(1),
            threshold_percent: None,
        },
    })?;
    client.command(&send(&session, "last", "重新读取文件"))?;
    workflow(&mut client, &mut cursor, completed)?;
    worker.join().expect("provider");
    let Reply::Exported {
        mut content,
        through: 3,
        next_after: Some(1),
    } = client.command(&Command::ExportSession {
        session_id: session.clone(),
        format: flint_protocol::ExportFormat::Json,
    })?
    else {
        panic!("first export page")
    };
    content.push_str("]}");
    let page: Value = serde_json::from_str(&content)?;
    assert_eq!(
        page["goal"],
        json!({
            "objective":"交付清单", "status":"active",
            "criteria":[{"text":"保留记录","done":true}]
        })
    );
    assert_eq!(page["turns"][0]["user"], "读取文件");
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn configured_waterlines_use_reported_tokens_and_ignore_disabled_or_invalid_settings() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    configure_summary(&mut client)?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let worker = thread::spawn(move || {
        let reply = String::from_utf8(full_body())
            .expect("fixture")
            .replace("12,", "6140,");
        let first = respond(&listener, reply.as_bytes());
        let second = respond(&listener, &full_body());
        let third = respond(&listener, &full_body());
        [first, second, third]
    });
    client.command(&send(&session, "initial", "任务"))?;
    workflow(&mut client, &mut cursor, completed)?;
    let db = flint_storage::History::open(&store)?;
    let set = |auto_enabled, threshold_tokens, threshold_percent| Command::SetCompression {
        compression: CompressionConfig {
            auto_enabled,
            threshold_tokens,
            threshold_percent,
        },
    };
    for invalid in [
        set(true, Some(0), None),
        set(true, None, Some(101)),
        set(true, Some(1), Some(1)),
    ] {
        assert!(client.command(&invalid).is_err());
    }
    for (command, expected) in [
        (set(false, Some(1), None), false),
        (set(true, Some(100_000), None), false),
        (set(true, Some(6145), None), false),
        (set(true, Some(6144), None), true),
        (set(true, None, Some(76)), false),
        (set(true, None, Some(75)), true),
    ] {
        client.command(&command)?;
        assert_eq!(
            db.automatic_summary_batch(&session, 4096, 4096)?.is_some(),
            expected
        );
    }
    client.command(&send(&session, "after", "继续"))?;
    workflow(&mut client, &mut cursor, completed)?;
    let [first, summary, primary] = worker.join().expect("provider");
    assert_eq!(first["model"], "local");
    assert_eq!(summary["model"], "summary");
    assert!(primary["messages"].to_string().contains("through #1"));
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn tool_replay_respects_custom_waterline_and_off_switch() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    fs::create_dir(&root)?;
    fs::write(
        root.join("notes.txt"),
        format!("{}sentinel", "x".repeat(15_000)),
    )?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("private"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let worker = thread::spawn(move || {
        let mut replays = Vec::new();
        for _ in 0..3 {
            let read = |size| calls(&[("read_file", json!({"path":"notes.txt","max_bytes":size}))]);
            respond(&listener, &read(20_000));
            let first = respond(&listener, &read(10));
            let replay = respond(&listener, &full_body());
            replays.push((
                first["messages"].to_string().contains("sentinel"),
                replay["messages"].to_string().contains("sentinel"),
            ));
        }
        replays
    });
    for (turn, auto_enabled, threshold) in [
        ("off", false, 1),
        ("high", true, 100_000),
        ("low", true, 100),
    ] {
        client.command(&Command::SetCompression {
            compression: CompressionConfig {
                auto_enabled,
                threshold_tokens: Some(threshold),
                threshold_percent: None,
            },
        })?;
        client.command(&send(&session, turn, "检查"))?;
        workflow(&mut client, &mut cursor, completed)?;
    }
    assert_eq!(
        worker.join().expect("tool replay"),
        [(true, true), (true, true), (true, false)]
    );
    drop(client);
    server.shutdown()?;
    Ok(())
}

fn long_model(id: &str) -> Command {
    let mut command = model("p", id, true);
    if let Command::SaveModel { model } = &mut command {
        model.context_limit = Some(1_000_000);
    }
    command
}

#[test]
fn long_context_reserves_plain_chat_output_before_dispatch() -> Test {
    let tmp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("private"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    client.command(&configure(
        format!("http://{}/v1", listener.local_addr()?),
        Some(credential()),
    ))?;
    let mut command = long_model("local");
    if let Command::SaveModel { model } = &mut command {
        // 4096 output tokens fit. The full 16,384 allowance exceeds $50.
        model.output_price = Some("3000".into());
    }
    client.command(&command)?;
    client.command(&route(None))?;
    let Reply::Created { session } = client.command(&Command::Create { workspace_id: None })?
    else {
        panic!("session")
    };
    let mut cursor = SessionCursor {
        session_id: session.session_id,
        after: None,
    };
    client.command(&send(&cursor.session_id, "budget", "hello"))?;
    workflow(&mut client, &mut cursor, |event| {
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::BudgetExceeded
            }
        )
    })?;
    listener.set_nonblocking(true)?;
    assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn long_context_keeps_seventeen_turns_until_the_byte_threshold() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    configure_summary(&mut client)?;
    client.command(&long_model("local"))?;
    client.command(&long_model("summary"))?;
    // One byte below 75% of (1,000,000 - 16,384). The next answer crosses it.
    let mut db = flint_storage::History::open(&store)?;
    for n in 1..=17 {
        let id = format!("seed-{n}");
        let usage = serde_json::from_value(json!({
            "request_id":id,"provider":"p","model":"local","role":"Executor","confidence":"Unknown"
        }))?;
        let size = if n == 17 { 97_711 } else { 40_000 };
        db.start_streamed_ask(&session, &id, &id, "q", &usage, 1)?
            .finish(
                flint_storage::AskOutcome::Answered(&"x".repeat(size - 1)),
                2,
            )?;
    }
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: Some(WireU64(db.event_head(&session)?)),
    };
    drop(db);
    let worker = thread::spawn(move || {
        let mut requests = Vec::new();
        let mut primary = 0;
        while primary < 2 {
            let body = respond(&listener, &full_body());
            primary += usize::from(body["model"] == "local");
            requests.push(body);
        }
        requests
    });
    for turn in ["below", "above"] {
        client.command(&send(&session, turn, "q"))?;
        workflow(&mut client, &mut cursor, completed)?;
    }
    let requests = worker.join().expect("provider");
    assert_eq!(requests[0]["model"], "local", "premature summary");
    assert_eq!(requests[0]["max_tokens"], 16_384);
    assert_eq!(
        requests[0]["messages"].as_array().ok_or("messages")?.len(),
        35
    );
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1]["model"], "summary");
    assert_eq!(requests[1]["max_tokens"], 1024);
    assert!(requests[1]["messages"].to_string().len() > 128 * 1024);
    let after = requests[2]["messages"]
        .as_array()
        .ok_or("history after summary")?;
    assert!(
        after[0]["content"]
            .as_str()
            .ok_or("memo")?
            .contains("through #8")
    );
    assert_eq!(after.len(), 2 + 10 * 2 + 1);
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn long_context_expands_large_reads_and_stop_hook_still_blocks_completion() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    fs::write(
        root.join("data.txt"),
        format!("{}END", "x".repeat(96 * 1024)),
    )?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&long_model("local"))?;
    let dir = tmp.path().canonicalize()?.join("missing-adapters");
    flint_storage::History::open(&store)?.register_verifiers(
        1,
        dir.to_str().ok_or("path")?,
        [[0; 32]; 2],
    )?;
    let worker = thread::spawn(move || {
        let read = |size| calls(&[("read_file", json!({"path":"data.txt","max_bytes":size}))]);
        respond(&listener, &read(100_000));
        let first = respond(&listener, &read(10));
        let replay = respond(&listener, &full_body());
        for body in [first, replay] {
            assert!(
                body["messages"]
                    .as_array()
                    .expect("messages")
                    .iter()
                    .any(|m| m["role"] == "tool"
                        && m["content"].as_str().is_some_and(|s| s.ends_with("END"))),
                "lost the large tool result"
            );
        }
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    client.command(&send(&session, "inspect", "inspect"))?;
    workflow(&mut client, &mut cursor, |payload| {
        assert!(!matches!(payload, Payload::TextDelta { .. }));
        matches!(
            payload,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    })?;
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    let db = flint_storage::History::read_only(&store)?;
    let run = db
        .stop_hook_run(&format!("{session}:inspect"))?
        .ok_or("missing hook")?;
    assert_eq!(run.state, flint_storage::StopHookRunState::Failed);
    assert_eq!(run.checks[1].check_id, "build");
    assert_eq!(run.checks[1].exit_code, None);
    Ok(())
}

fn configure_summary(client: &mut LocalHistoryClient) -> Test {
    client.command(&model("p", "summary", true))?;
    let mut routing = route(None);
    if let Command::SetRouting { routing } = &mut routing {
        routing.summarizer = Some(reference("p", "summary"));
    }
    client.command(&routing)?;
    Ok(())
}

#[test]
fn summary_timeout_empty_and_oversized_replies_keep_the_memo_sources_and_usage() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    let mut server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    configure_summary(&mut client)?;
    let worker = thread::spawn(move || {
        let answer = String::from_utf8(full_body()).expect("SSE");
        let mut retry = None;
        for turn in 1..=29 {
            if turn == 17 || turn >= 25 {
                let (mut socket, _) = listener.accept().expect("summary");
                let body: Value = serde_json::from_slice(&read_request(&mut socket)).expect("body");
                assert_eq!(body["model"], "summary");
                if turn == 25 {
                    assert!(body["messages"].to_string().contains("saved-memo"));
                    retry = Some(body);
                } else if turn > 25 {
                    assert_eq!(retry.as_ref(), Some(&body), "source range changed");
                }
                match turn {
                    17 => reply_sse(&mut socket, answer.replace("你好", "saved-memo").as_bytes()),
                    25 => {
                        // Report usage, then withhold the final frame until the real
                        // summary deadline closes the connection.
                        let sse = answer.replace("你好", "discard-timeout");
                        let partial = sse.strip_suffix("data: [DONE]\n\n").expect("final frame");
                        socket
                            .set_read_timeout(Some(Duration::from_secs(20)))
                            .expect("deadline");
                        let started = std::time::Instant::now();
                        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{partial}").expect("partial response");
                        match std::io::Read::read(&mut socket, &mut [0]) {
                            Ok(n) => assert_eq!(n, 0),
                            Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset),
                        }
                        assert!(started.elapsed() >= Duration::from_secs(14));
                    }
                    26 => reply_sse(&mut socket, answer.replace("你好", "").as_bytes()),
                    27 => reply_sse(&mut socket, answer.replace("你好", "   ").as_bytes()),
                    28 => reply_sse(
                        &mut socket,
                        answer.replace("你好", &"x".repeat(4097)).as_bytes(),
                    ),
                    29 => reply_sse(&mut socket, answer.replace("你好", "new-memo").as_bytes()),
                    _ => unreachable!(),
                }
            }
            let primary = respond(&listener, answer.as_bytes());
            assert_eq!(primary["model"], "local");
            let messages = primary["messages"].as_array().expect("messages");
            assert_eq!(
                messages.last().expect("prompt")["content"],
                format!("question-{turn}")
            );
            if turn >= 17 {
                let memo = if turn == 29 { "new-memo" } else { "saved-memo" };
                assert_eq!(messages[1]["content"], memo);
                let text = primary["messages"].to_string();
                assert_eq!(text.contains("question-16"), turn < 29);
                assert!(!text.contains("discard-timeout") && !text.contains("xxxxxxxx"));
            }
        }
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let mut measured = std::collections::HashSet::new();
    for turn in 1..=29 {
        if turn == 26 {
            drop(client);
            server.shutdown()?;
            server = LocalHistoryServer::desktop(&store)?;
            client = LocalHistoryClient::connect(server.endpoint())?;
        }
        client.command(&send(
            &session,
            &format!("t{turn}"),
            &format!("question-{turn}"),
        ))?;
        let mut status = Vec::new();
        // Subscribe returns one-second heartbeats while the 15s summary timer runs.
        until_pages(&mut client, &mut cursor, 32, |payload| {
            match payload {
                Payload::ToolCompleted {
                    call_id, success, ..
                } if call_id == "context-summary" => {
                    status.push(success);
                }
                Payload::UsageUpdated { usage }
                    if usage.role == ModelRole::Summarizer && usage.input_tokens.is_some() =>
                {
                    assert_eq!(
                        (usage.input_tokens, usage.output_tokens),
                        (Some(12), Some(4))
                    );
                    assert!(measured.insert(usage.request_id));
                }
                Payload::TaskStateChanged {
                    state: TaskState::Completed,
                } => return true,
                Payload::TaskStateChanged {
                    state: TaskState::Cancelled | TaskState::Failed | TaskState::BudgetExceeded,
                } => panic!("primary failed on turn {turn}"),
                _ => {}
            }
            false
        })?;
        let expected = match turn {
            17 | 29 => Some(true),
            25..=28 => Some(false),
            _ => None,
        };
        assert!(status.into_iter().eq(expected), "turn {turn}");
    }
    worker.join().expect("summary provider");
    drop(client);
    server.shutdown()?;
    let db = flint_storage::History::read_only(&store)?;
    assert_eq!(db.chat_context(&session)?[0].1, "new-memo");
    let history = db.page(&session, None, 30)?;
    assert_eq!(history.len(), 29);
    for turn in history {
        assert_eq!(turn.user_text, format!("question-{}", turn.number));
        assert_eq!(turn.assistant_text, "你好");
    }
    assert_eq!(measured.len(), 6);
    let totals = db.usage_totals(flint_storage::UsageScope::Session(&session))?;
    assert_eq!(totals.request_count, 35);
    assert_eq!(totals.input_tokens, Some(35 * 12));
    assert_eq!(totals.output_tokens, Some(35 * 4));
    Ok(())
}

#[test]
fn escaped_final_summary_retries_after_restart_without_losing_source_or_usage() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    let mut server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    configure_summary(&mut client)?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let worker = thread::spawn(move || {
        for _ in 0..2 {
            assert_eq!(respond(&listener, &full_body())["model"], "local");
        }
        let mut previous = None;
        for memo in [
            "discard-me".to_owned() + &"\\".repeat(1800),
            "good-memo".into(),
        ] {
            let response = String::from_utf8(full_body())
                .expect("sse")
                .replace(r#""你好""#, &json!(memo).to_string());
            let body = respond(&listener, response.as_bytes());
            assert_eq!(body["model"], "summary");
            if let Some(old) = &previous {
                assert_eq!(old, &body["messages"]);
            }
            let primary = respond(&listener, &full_body());
            assert_eq!(primary["model"], "local");
            let text = primary["messages"].to_string();
            assert!(!text.contains("discard-me"));
            assert_eq!(text.contains("good-memo"), previous.is_some());
            assert_eq!(text.contains("source-only"), previous.is_none());
            assert!(text.contains("verbatim-tail"));
            previous = Some(body["messages"].clone());
        }
    });
    let source = format!("source-only {}", "x".repeat(3100));
    let mut billed = std::collections::HashSet::new();
    for (turn, prompt, expected) in [
        ("base", source.as_str(), None),
        ("tail", "verbatim-tail", None),
        ("bad", "try", Some(false)),
        ("retry", "retry", Some(true)),
    ] {
        if turn == "retry" {
            drop(client);
            server.shutdown()?;
            server = LocalHistoryServer::desktop(&store)?;
            client = LocalHistoryClient::connect(server.endpoint())?;
        }
        client.command(&send(&session, turn, prompt))?;
        let mut status = Vec::new();
        workflow(&mut client, &mut cursor, |event| match event {
            Payload::ToolCompleted {
                call_id, success, ..
            } if call_id == "context-summary" => {
                status.push(success);
                false
            }
            Payload::UsageUpdated { usage }
                if usage.role == ModelRole::Summarizer && usage.input_tokens.is_some() =>
            {
                billed.insert(usage.request_id);
                false
            }
            other => completed(other),
        })?;
        assert!(status.into_iter().eq(expected));
    }
    worker.join().expect("summary provider");
    drop(client);
    server.shutdown()?;
    let db = flint_storage::History::read_only(&store)?;
    assert_eq!(billed.len(), 2);
    assert_eq!(db.chat_context(&session)?[0].1, "good-memo");
    assert_eq!(db.page(&session, Some(2), 1)?[0].user_text, source);
    Ok(())
}

#[test]
fn unavailable_or_tool_calling_summarizer_cannot_change_the_workspace_or_cursor() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    configure_summary(&mut client)?;
    let worker = thread::spawn(move || {
        let answer = full_body();
        for _ in 0..16 {
            assert_eq!(respond(&listener, &answer)["model"], "local");
        }
        let mut first = None;
        for attempt in 0..3 {
            let (mut socket, _) = listener.accept().expect("summary");
            let request: Value = serde_json::from_slice(&read_request(&mut socket)).expect("body");
            assert_eq!(request["model"], "summary");
            assert!(request["tools"].is_null());
            assert_eq!(&request, first.get_or_insert_with(|| request.clone()));
            match attempt {
                0 => socket.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").expect("unavailable"),
                1 => reply_sse(&mut socket, &calls(&[("create_file",json!({"path":"unexpected.txt","text":"denied"}))])),
                _ => reply_sse(&mut socket, &answer),
            }
            drop(socket);
            let primary = respond(&listener, &answer);
            assert_eq!(primary["model"], "local");
            let context = primary["messages"].to_string();
            assert_eq!(context.contains("through #8."), attempt == 2);
            assert!(!context.contains("unexpected.txt"));
        }
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    for n in 1..=19 {
        client.command(&send(&session, &format!("q{n}"), "保留历史"))?;
        let mut status = Vec::new();
        workflow(&mut client, &mut cursor, |event| {
            match &event {
                Payload::ToolStarted { tool, .. } => assert_eq!(tool, "summarize_context"),
                Payload::ToolCompleted {
                    call_id, success, ..
                } => {
                    assert_eq!(call_id, "context-summary");
                    status.push(*success);
                }
                Payload::ApprovalRequested { .. } => panic!("unexpected summary side effect"),
                _ => {}
            }
            completed(event)
        })?;
        assert!(status.into_iter().eq((n >= 17).then_some(n == 19)));
    }
    worker.join().expect("summary provider");
    drop(client);
    server.shutdown()?;
    assert!(!root.join("unexpected.txt").try_exists()?);
    let db = flint_storage::History::read_only(&store)?;
    let ledger = db.usage_page(flint_storage::UsageScope::Session(&session), None, 30)?;
    assert_eq!(ledger.len(), 22);
    let summaries: Vec<_> = ledger
        .iter()
        .rev()
        .filter(|entry| entry.usage.role == ModelRole::Summarizer)
        .map(|entry| {
            (
                entry.turn_no,
                entry.usage.input_tokens,
                entry.usage.output_tokens,
            )
        })
        .collect();
    assert_eq!(
        summaries,
        [(17, None, None), (18, None, None), (19, Some(12), Some(4))]
    );
    assert_eq!(db.page(&session, None, 20)?.len(), 19);
    Ok(())
}

#[test]
fn oversized_summary_keeps_late_usage_and_retries_the_same_multilingual_source() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("项目");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    configure_summary(&mut client)?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let source = format!(
        "保留路径 src/𠮷.rs — مرحبا — e\u{301}\n{}",
        "界".repeat(1024)
    );
    let worker = thread::spawn(move || {
        for _ in 0..2 {
            assert_eq!(respond(&listener, &full_body())["model"], "local");
        }
        let mut previous = None;
        for overflow in [true, false] {
            let memo = "𠮷".repeat(1024);
            let mut events = vec![json!({"choices":[{"delta":{"content":memo}}]})];
            if overflow {
                events.push(json!({"choices":[{"delta":{"content":"!"}}]}));
                events.push(json!({"choices":[{"delta":{"content":"discard-suffix"}}]}));
            }
            // Usage arrives after the memo. A repeated cumulative frame is one charge.
            for _ in 0..2 {
                events
                    .push(json!({"choices":[],"usage":{"prompt_tokens":27,"completion_tokens":9}}));
            }
            let mut body = stream(events);
            body.extend_from_slice(b"data: [DONE]\n\n");
            let request = respond(&listener, &body);
            assert_eq!(request["model"], "summary");
            assert!(request["tools"].is_null());
            if let Some(first) = previous {
                assert_eq!(request["messages"], first);
            }
            previous = Some(request["messages"].clone());
            let primary = respond(&listener, &full_body());
            assert_eq!(primary["model"], "local");
            let text = primary["messages"].to_string();
            assert!(!text.contains("discard-suffix"));
            assert_eq!(text.contains(&memo), !overflow);
            assert_eq!(text.contains("src/𠮷.rs"), overflow);
            assert!(text.contains("verbatim-tail"));
        }
    });
    for (id, prompt) in [("base", source.as_str()), ("tail", "verbatim-tail")] {
        client.command(&send(&session, id, prompt))?;
        workflow(&mut client, &mut cursor, completed)?;
    }
    let mut measured = std::collections::HashSet::new();
    for (id, accepted) in [("overflow", false), ("retry", true)] {
        client.command(&send(&session, id, "继续"))?;
        let mut outcomes = Vec::new();
        workflow(&mut client, &mut cursor, |event| {
            match &event {
                Payload::ToolCompleted {
                    call_id, success, ..
                } if call_id == "context-summary" => outcomes.push(*success),
                Payload::UsageUpdated { usage }
                    if usage.role == ModelRole::Summarizer && usage.input_tokens.is_some() =>
                {
                    assert_eq!(
                        (usage.input_tokens, usage.output_tokens),
                        (Some(27), Some(9))
                    );
                    assert!(measured.insert(usage.request_id.clone()));
                }
                Payload::TextDelta { text } => assert_eq!(text, "你好"),
                _ => {}
            }
            completed(event)
        })?;
        assert_eq!(outcomes, [accepted]);
    }
    worker.join().expect("summary boundary");
    drop(client);
    server.shutdown()?;
    let db = flint_storage::History::read_only(&store)?;
    let scope = flint_storage::UsageScope::Session(&session);
    assert_eq!(measured.len(), 2);
    let totals = db.usage_totals(scope)?;
    assert_eq!(totals.request_count, 6);
    assert_eq!(
        (totals.input_tokens, totals.output_tokens),
        (Some(102), Some(34))
    );
    assert_eq!(db.page(&session, Some(2), 1)?[0].user_text, source);
    assert_eq!(db.chat_context(&session)?[0].1, "𠮷".repeat(1024));
    Ok(())
}

#[test]
fn segmented_summary_retries_the_same_range_and_only_publishes_the_final_memo() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    let mut server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    configure_summary(&mut client)?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let question = format!("保留 src/中文.rs\n{}", "𠮷\"\\\n".repeat(1400));
    let (notify, received) = std::sync::mpsc::sync_channel(1);
    let worker = thread::spawn(move || {
        let first = respond(&listener, &full_body());
        let original = first["messages"]
            .as_array()
            .expect("messages")
            .last()
            .expect("question")["content"]
            .as_str()
            .expect("text");
        assert_eq!(respond(&listener, &full_body())["model"], "local");
        let mut source = String::new();
        let mut retry = None;
        for attempt in 0..24 {
            let (mut socket, _) = listener.accept().expect("summary");
            let bytes = read_request(&mut socket);
            assert!(bytes.len() <= 8192 - 1024);
            let body: Value = serde_json::from_slice(&bytes).expect("summary body");
            assert_eq!(body["model"], "summary");
            assert!(body["tools"].is_null());
            let messages = &body["messages"];
            let input: Value = serde_json::from_str(
                messages
                    .as_array()
                    .expect("messages")
                    .last()
                    .expect("source")["content"]
                    .as_str()
                    .expect("text"),
            )
            .expect("input");
            assert_eq!(input["previous_through"], 0);
            assert_eq!(
                input["previous"],
                if attempt == 0 { "" } else { "private-draft" }
            );
            let item = &input["turns"][0];
            assert_eq!(item["number"], 1);
            assert_eq!(item["segment"]["start_byte"], source.len());
            if attempt == 1 {
                retry = Some(messages.clone());
                reply_sse(&mut socket, b"data: {\"choices\":[{\"delta\":{\"content\":\"discard-partial\"},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n");
            } else {
                if attempt == 2 || attempt == 3 {
                    assert_eq!(retry.as_ref(), Some(messages));
                }
                if attempt == 2 {
                    notify.send(None).expect("cancel pending");
                    // Let the client cancel a live SSE request before a restart.
                    let mut byte = [0];
                    socket
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .expect("timeout");
                    match std::io::Read::read(&mut socket, &mut byte) {
                        Ok(n) => assert_eq!(n, 0),
                        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset),
                    }
                    continue;
                }
                source.push_str(item["user"].as_str().expect("user"));
                source.push_str(item["assistant"].as_str().expect("answer"));
                assert_eq!(item["segment"]["end_byte"], source.len());
                let done = item["segment"]["total_bytes"] == source.len();
                let memo = if done {
                    "final-memo 保留 src/中文.rs"
                } else {
                    "private-draft"
                };
                let response = String::from_utf8(full_body())
                    .expect("sse")
                    .replace("你好", memo);
                reply_sse(&mut socket, response.as_bytes());
            }
            let primary = respond(&listener, &full_body());
            assert_eq!(primary["model"], "local");
            let messages = primary["messages"].to_string();
            assert!(!messages.contains("private-draft") && !messages.contains("discard-partial"));
            let done = source.len() == original.len() + "你好".len();
            assert_eq!(messages.contains("final-memo 保留 src/中文.rs"), done);
            assert_eq!(messages.contains("through #1"), done);
            assert!(messages.contains("verbatim-tail"));
            notify.send(Some(done)).expect("progress");
            if done {
                assert_eq!(source, format!("{original}你好"));
                return;
            }
        }
        panic!("summary stalled");
    });
    for (turn, prompt) in [("large", question.as_str()), ("tail", "verbatim-tail")] {
        client.command(&send(&session, turn, prompt))?;
        workflow(&mut client, &mut cursor, completed)?;
    }
    for n in 0..24 {
        let turn = format!("next-{n}");
        client.command(&send(&session, &turn, "continue"))?;
        let progress = received.recv_timeout(Duration::from_secs(5))?;
        if progress.is_none() {
            client.command(&Command::Cancel {
                session_id: session.clone(),
                task_id: turn,
            })?;
        }
        let mut billed = std::collections::HashSet::new();
        workflow(&mut client, &mut cursor, |event| match event {
            Payload::UsageUpdated { usage } if usage.role == ModelRole::Summarizer => {
                billed.insert(usage.request_id);
                false
            }
            Payload::TaskStateChanged {
                state: TaskState::Cancelled,
            } => progress.is_none(),
            other => progress.is_some() && completed(other),
        })?;
        assert_eq!(billed.len(), 1);
        if progress == Some(true) {
            assert!(n >= 3);
            break;
        }
        if n == 0 || n == 2 {
            drop(client);
            server.shutdown()?;
            server = LocalHistoryServer::desktop(&store)?;
            client = LocalHistoryClient::connect(server.endpoint())?;
        }
    }
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    let db = flint_storage::History::read_only(&store)?;
    assert_eq!(db.page(&session, Some(2), 1)?[0].user_text, question);
    assert_eq!(
        db.chat_context(&session)?[0].1,
        "final-memo 保留 src/中文.rs"
    );
    Ok(())
}

#[test]
fn cancel_during_summary_does_not_advance_the_source_cursor() -> Test {
    let tmp = tempfile::tempdir()?;
    let store = tmp.path().join("private");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    client.command(&configure(
        format!("http://{}/v1", listener.local_addr()?),
        Some(credential()),
    ))?;
    client.command(&model("p", "local", true))?;
    configure_summary(&mut client)?;
    let Reply::Created { session } = client.command(&Command::Create { workspace_id: None })?
    else {
        panic!("session")
    };
    let session = session.session_id;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let (entered, ready) = std::sync::mpsc::sync_channel(1);
    let worker = thread::spawn(move || {
        for _ in 0..16 {
            respond(&listener, &full_body());
        }
        let (mut socket, _) = listener.accept().expect("summary");
        let original: Value = serde_json::from_slice(&read_request(&mut socket)).expect("body");
        assert_eq!(original["model"], "summary");
        entered.send(()).expect("signal");
        let retry = respond(&listener, &full_body());
        assert_eq!(retry["model"], "summary");
        assert_eq!(original["messages"], retry["messages"]);
        let following = respond(&listener, &full_body());
        assert_eq!(following["model"], "local");
        assert!(following["messages"].to_string().contains("through #8"));
        assert!(!following["messages"].to_string().contains("abandoned"));
    });
    for n in 1..=16 {
        client.command(&send(&session, &format!("base{n}"), "preserve"))?;
        workflow(&mut client, &mut cursor, completed)?;
    }
    client.command(&send(&session, "cancel", "abandoned"))?;
    ready.recv_timeout(Duration::from_secs(5))?;
    client.command(&Command::Cancel {
        session_id: session.clone(),
        task_id: "cancel".into(),
    })?;
    workflow(&mut client, &mut cursor, |payload| {
        matches!(
            payload,
            Payload::TaskStateChanged {
                state: TaskState::Cancelled
            }
        )
    })?;
    drop(client);
    server.shutdown()?;
    let db = rusqlite::Connection::open(store.join("history.sqlite3"))?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM desktop_summaries", [], |row| row
            .get::<_, i64>(0))?,
        0
    );
    drop(db);
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    client.command(&send(&session, "again", "continue"))?;
    workflow(&mut client, &mut cursor, completed)?;
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn incremental_summary_keeps_the_first_constraint_across_one_hundred_turns() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    let mut server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    super::s38::set_goal(&mut client, &session)?;
    configure_summary(&mut client)?;
    let worker = thread::spawn(move || {
        let mut count = 0;
        let mut through = 0;
        let mut failed = false;
        while count < 100 {
            let (mut stream, _) = listener.accept().expect("loopback");
            let body: Value = serde_json::from_slice(&read_request(&mut stream)).expect("request");
            let system = &body["messages"][0];
            assert_eq!(system["role"], "system");
            let anchor = system["content"].as_str().expect("system prompt");
            assert_eq!(anchor.matches("交付清单").count(), 1);
            assert_eq!(anchor.matches("- [ ] test 保留记录").count(), 1);
            if body["model"] == "summary" {
                assert!(body["tools"].is_null());
                let payload = body["messages"]
                    .as_array()
                    .expect("input")
                    .last()
                    .expect("source");
                let data: Value =
                    serde_json::from_str(payload["content"].as_str().expect("content"))
                        .expect("sources");
                let items = data["turns"].as_array().expect("turns");
                assert_eq!(items[0]["number"], through + 1);
                assert!(items.len() <= 8);
                assert!(data.to_string().contains("preserve-constraint"));
                if !failed {
                    failed = true;
                    let truncated = b"data: {\"choices\":[{\"delta\":{\"content\":\"discard-partial\"},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n";
                    reply_sse(&mut stream, truncated);
                    continue;
                }
                through = items.last().expect("last source")["number"]
                    .as_u64()
                    .expect("number");
                let memo = String::from_utf8(full_body())
                    .expect("sse")
                    .replace("你好", "memo preserve-constraint");
                reply_sse(&mut stream, memo.as_bytes());
            } else {
                let text = body["messages"].to_string();
                assert!(text.contains("preserve-constraint"));
                assert!(!text.contains("discard-partial"));
                if count >= 17 {
                    assert!(text.contains("memo preserve-constraint"));
                    assert!(!text.contains("original-only"));
                }
                reply_sse(&mut stream, &full_body());
                count += 1;
            }
        }
        assert!(through >= 80);
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    for n in 1..=100 {
        if n == 18 || n == 53 {
            drop(client);
            server.shutdown()?;
            server = LocalHistoryServer::desktop(&store)?;
            client = LocalHistoryClient::connect(server.endpoint())?;
        }
        let prompt = if n == 1 {
            "preserve-constraint original-only"
        } else {
            "continue"
        };
        client.command(&send(&session, &format!("q{n}"), prompt))?;
        let mut answer = String::new();
        workflow(&mut client, &mut cursor, |payload| {
            if let Payload::TextDelta { text } = &payload {
                answer.push_str(text);
            }
            completed(payload)
        })?;
        assert_eq!(answer, "你好");
    }
    worker.join().expect("provider");
    let before = client.command(&Command::ReadUsageTotals {
        session_id: session.clone(),
    })?;
    let Reply::UsageTotals { totals, .. } = &before else {
        panic!("session totals")
    };
    // The truncated summary has an admission snapshot but no reported tokens.
    assert_eq!(totals.request_count, WireU64(112));
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    super::compression::replay_without_rebilling(&server, &cursor, &before, 111, 0)?;
    server.shutdown()?;
    let db = rusqlite::Connection::open(store.join("history.sqlite3"))?;
    let count: i64 = db.query_row(
        "SELECT count(*) FROM turns WHERE assistant_text='你好'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(count, 100);
    let first: String = db.query_row("SELECT user_text FROM turns WHERE turn_no=1", [], |row| {
        row.get(0)
    })?;
    assert_eq!(first, "preserve-constraint original-only");
    let billed:i64=db.query_row("SELECT count(*) FROM usage_snapshots WHERE json_extract(snapshot_json,'$.role')='Summarizer'",[],|row|row.get(0))?;
    assert!(billed >= 11);
    Ok(())
}
