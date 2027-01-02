//! Exercise both context reductions in one persisted workspace session.
//! The local SSE fixture checks request contents, not real model recall.
use super::*;

const CONSTRAINT: &str = "保留原文";
const MEMO: &str = "保留原文，索引.txt 已写入";

fn original() -> String {
    format!("开头\n{}仅供执行模型读取", "数据".repeat(5000))
}

fn first_turn(listener: &TcpListener) {
    let task = calls(&[(
        "delegate_task",
        json!({"description":"生成索引","paths":["索引.txt"]}),
    )]);
    assert_eq!(respond(listener, &task)["model"], "planner");
    let read = calls(&[("read_file", json!({"path":"资料.txt","max_bytes":32768}))]);
    assert_eq!(respond(listener, &read)["model"], "local");
    let write = calls(&[("create_file", json!({"path":"索引.txt","text":"已收录"}))]);
    let expanded = respond(listener, &write);
    let result = expanded["messages"]
        .as_array()
        .expect("messages")
        .last()
        .expect("read");
    let text = original();
    assert_eq!(result["role"], "tool");
    assert_eq!(result["content"], text);

    // The 30 KB read fits the first request but exceeds the 24 KiB cold
    // replay allowance. No manual TrimTools command is sent.
    let replay = respond(listener, &full_body());
    let tool = replay["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|m| m["role"] == "tool")
        .expect("replayed read");
    assert_eq!(tool["tool_call_id"], result["tool_call_id"]);
    let brief = tool["content"].as_str().expect("reference");
    assert!(brief.contains(&blake3::hash(text.as_bytes()).to_hex().to_string()));
    assert!(brief.contains("开头") && !brief.contains("仅供执行模型读取"));
    let review = respond(listener, &full_body());
    assert_eq!(review["model"], "planner");
    assert!(!review["messages"].to_string().contains("仅供执行模型读取"));
}

#[test]
fn successive_large_reads_keep_tool_pairs_and_prefixes_in_order() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("项目");
    let store = tmp.path().join("private");
    fs::create_dir(&root)?;
    let files = ["甲.txt", "資料.txt", "ملف.txt"];
    let content = |name: &str| format!("{name}\n{}\nEND-{name}", "α界𠮷".repeat(3300));
    for name in files {
        fs::write(root.join(name), content(name))?;
    }
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        for _ in 0..2 {
            for step in 0..=files.len() {
                let reply = if let Some(name) = files.get(step) {
                    let call = calls(&[("read_file", json!({"path":name,"max_bytes":32768}))]);
                    String::from_utf8(call)
                        .expect("SSE")
                        .replace("read_file-0", &format!("read-{step}"))
                        .into_bytes()
                } else {
                    full_body()
                };
                let body = respond(&listener, &reply);
                let messages = body["messages"].as_array().expect("messages");
                let mut results = messages
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m["role"] == "tool");
                for (index, name) in files[..step].iter().enumerate() {
                    let (pos, result) = results.next().expect("ordered tool result");
                    let id = format!("read-{index}");
                    assert_eq!(messages[pos - 1]["tool_calls"][0]["id"], id);
                    assert_eq!(result["tool_call_id"], id);
                    let text = result["content"].as_str().expect("read content");
                    let original = content(name);
                    if index + 1 == step {
                        assert!(text == original, "newest read must remain expanded");
                    } else {
                        let hash = blake3::hash(original.as_bytes()).to_hex();
                        assert!(text.contains(hash.as_str()) && text.contains(name));
                        assert!(!text.contains("END-"));
                    }
                }
                assert!(results.next().is_none());
            }
        }
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    for id in ["first", "again"] {
        client.command(&send(&session, id, "按顺序读取"))?;
        workflow(&mut client, &mut cursor, completed)?;
    }
    worker.join().expect("multi-read provider");
    drop(client);
    server.shutdown()?;
    let db = flint_storage::History::read_only(&store)?;
    let entries = db.usage_page(flint_storage::UsageScope::Session(&session), None, 10)?;
    assert_eq!(entries.len(), 8);
    for (index, entry) in entries.iter().rev().enumerate() {
        let changes = if index == 0 { "initial" } else { "unchanged" };
        assert_eq!(entry.prefix_changes.as_deref(), Some(changes));
        assert_eq!(entry.turn_no as usize, 1 + index / 4);
    }
    Ok(())
}

fn serve(listener: TcpListener, pending: std::sync::mpsc::SyncSender<()>) {
    first_turn(&listener);
    let mut through = 0;
    let mut interrupted = None;
    let mut summaries = 0;
    let answer = full_body();
    let memo = String::from_utf8(full_body())
        .expect("SSE")
        .replace("你好", MEMO);
    let mut answered = 1;
    while answered < 100 {
        let (mut socket, _) = listener.accept().expect("fixture");
        let body: Value = serde_json::from_slice(&read_request(&mut socket)).expect("body");
        let messages = &body["messages"];
        let text = messages.to_string();
        assert!(!text.contains("仅供执行模型读取") && !text.contains("已取消的问题"));
        if body["model"] == "local" {
            assert!(text.contains(CONSTRAINT));
            assert_eq!(text.contains(MEMO), through != 0);
            if through != 0 {
                assert!(text.contains(&format!("through #{through}.")));
            }
            reply_sse(&mut socket, &answer);
            answered += 1;
            continue;
        }
        assert_eq!(body["model"], "summary");
        assert!(body["tools"].is_null());
        let source = messages
            .as_array()
            .expect("messages")
            .last()
            .expect("source");
        let data: Value =
            serde_json::from_str(source["content"].as_str().expect("input")).expect("summary JSON");
        assert_eq!(data["previous_through"], through);
        let turns = data["turns"].as_array().expect("turns");
        assert_eq!(turns.len(), 8);
        if through == 0 {
            assert_eq!(answered, 16);
            assert_eq!(turns[0]["user"], CONSTRAINT);
            assert_eq!(turns[0]["paths"], json!(["索引.txt"]));
            let plan = turns[0]["plan"].to_string();
            assert!(plan.contains("生成索引") && plan.contains("Completed"));
            if let Some(previous) = interrupted.take() {
                assert_eq!(body, previous);
            } else {
                interrupted = Some(body);
                pending.send(()).expect("cancel");
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .expect("timeout");
                match std::io::Read::read(&mut socket, &mut [0]) {
                    Ok(n) => assert_eq!(n, 0),
                    Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset),
                }
                continue;
            }
        } else {
            assert_eq!(data["previous"], MEMO);
        }
        for item in turns {
            through += 1;
            if through == 17 {
                through += 1; // Cancelled attempt, no answer to summarize.
            }
            assert_eq!(item["number"], through);
            assert_eq!(item["assistant"], "你好");
        }
        reply_sse(&mut socket, memo.as_bytes());
        summaries += 1;
    }
    assert_eq!((summaries, through), (11, 89));
}

// Replay twice after restart, reconnecting at the last answer before the
// first summary attempt. The next turn can include a cancelled request.
pub(super) fn replay_without_rebilling(
    server: &LocalHistoryServer,
    live: &SessionCursor,
    before: &Reply,
    expected_measured: usize,
    expected_cancelled: usize,
) -> Test {
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let mut first_pass = None;
    for _ in 0..2 {
        let mut cursor = SessionCursor {
            session_id: live.session_id.clone(),
            after: None,
        };
        let mut measured = std::collections::HashSet::new();
        let mut summaries = 0;
        let mut answers = 0;
        let mut cancelled = 0;
        for stop_after in [16, 100] {
            until_pages(&mut client, &mut cursor, 128, |event| {
                match event {
                    Payload::UsageUpdated { usage } if usage.input_tokens.is_some() => {
                        assert_eq!(
                            (usage.input_tokens, usage.output_tokens),
                            (Some(12), Some(4))
                        );
                        summaries += usize::from(usage.role == ModelRole::Summarizer);
                        assert!(measured.insert(usage.request_id));
                    }
                    Payload::TaskStateChanged {
                        state: TaskState::Cancelled,
                    } => {
                        assert_eq!(answers, 16);
                        cancelled += 1;
                    }
                    Payload::TaskStateChanged {
                        state: TaskState::Completed,
                    } => {
                        answers += 1;
                        return answers == stop_after;
                    }
                    _ => {}
                }
                false
            })?;
            assert_eq!(answers, stop_after);
            if stop_after == 16 {
                drop(client);
                client = LocalHistoryClient::connect(server.endpoint())?;
            }
        }
        assert_eq!(cursor.after, live.after);
        assert_eq!(cancelled, expected_cancelled);
        assert_eq!(
            (answers, summaries, measured.len()),
            (100, 11, expected_measured)
        );
        if let Some(previous) = &first_pass {
            assert_eq!(&measured, previous);
        } else {
            first_pass = Some(measured);
        }
        let after = client.command(&Command::ReadUsageTotals {
            session_id: cursor.session_id,
        })?;
        assert_eq!(serde_json::to_value(&after)?, serde_json::to_value(before)?);
    }
    Ok(())
}

#[test]
fn automatic_trim_and_interrupted_summary_preserve_one_hundred_answers() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("项目");
    let store = temp.path().join("private");
    fs::create_dir(&root)?;
    fs::write(root.join("资料.txt"), original())?;
    let mut server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let mut executor = model("p", "local", true);
    if let Command::SaveModel { model } = &mut executor {
        model.context_limit = Some(65_536);
    }
    client.command(&executor)?;
    client.command(&model("p", "planner", true))?;
    client.command(&model("p", "summary", true))?;
    client.command(&Command::SetRouting {
        routing: RoleRouting {
            executor: Some(reference("p", "local")),
            planner: Some(reference("p", "planner")),
            summarizer: Some(reference("p", "summary")),
            ..RoleRouting::default()
        },
    })?;
    let (pending, ready) = std::sync::mpsc::sync_channel(1);
    let worker = thread::spawn(move || serve(listener, pending));

    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let mut published = 0;
    for n in 1..=100 {
        if n == 17 {
            client.command(&send(&session, "cancel", "已取消的问题"))?;
            ready.recv_timeout(Duration::from_secs(5))?;
            client.command(&Command::Cancel {
                session_id: session.clone(),
                task_id: "cancel".into(),
            })?;
            workflow(&mut client, &mut cursor, |event| {
                assert!(
                    !matches!(&event, Payload::ToolCompleted { call_id, success: true, .. }
                    if call_id == "context-summary")
                );
                matches!(
                    event,
                    Payload::TaskStateChanged {
                        state: TaskState::Cancelled
                    }
                )
            })?;
            drop(client);
            server.shutdown()?;
            server = LocalHistoryServer::desktop(&store)?;
            client = LocalHistoryClient::connect(server.endpoint())?;
        }
        let command = if n == 1 {
            orchestrate(&session, "first", CONSTRAINT)
        } else {
            send(&session, &format!("q{n}"), &format!("继续 {n}"))
        };
        client.command(&command)?;
        let mut answer = String::new();
        workflow(&mut client, &mut cursor, |event| {
            match &event {
                Payload::TextDelta { text } => answer.push_str(text),
                Payload::ToolCompleted {
                    call_id, success, ..
                } if call_id == "context-summary" => {
                    assert!(success);
                    published += 1;
                }
                _ => {}
            }
            completed(event)
        })?;
        assert_eq!(answer, "你好");
    }
    worker.join().expect("provider");
    assert_eq!(published, 11);
    let mut restored = String::new();
    loop {
        let Reply::ArtifactPage { text, next_offset } =
            client.command(&read(&session, "first", "tool-2", restored.len() as u32))?
        else {
            panic!("original tool result")
        };
        assert!(!text.is_empty());
        restored.push_str(&text);
        let Some(next) = next_offset else { break };
        assert_eq!(next as usize, restored.len());
    }
    assert_eq!(restored, original());
    assert_eq!(fs::read_to_string(root.join("索引.txt"))?, "已收录");
    let before_replay = client.command(&Command::ReadUsageTotals {
        session_id: session.clone(),
    })?;
    let Reply::UsageTotals { totals, .. } = &before_replay else {
        panic!("session totals")
    };
    // 101 admitted turns, four extra tool steps, 11 memos and one cancelled summary.
    assert_eq!(totals.request_count, WireU64(117));
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    // Two measured steps on the first turn, 99 plain answers and 11 memos.
    replay_without_rebilling(&server, &cursor, &before_replay, 112, 1)?;
    server.shutdown()?;
    let db = flint_storage::History::read_only(&store)?;
    let mut history = db.bounded_page(&session, None, 100)?;
    history.extend(db.bounded_page(&session, Some(2), 1)?);
    assert_eq!(history.len(), 101);
    for (n, turn) in (1..=101).zip(history.iter().rev()) {
        assert_eq!(turn.number, n);
        if n == 17 {
            assert_eq!(turn.ask_state, Some(flint_protocol::AskState::Cancelled));
            assert_eq!(turn.user_text, "已取消的问题");
            assert!(turn.assistant_text.is_empty());
            continue;
        }
        assert_eq!(turn.ask_state, Some(flint_protocol::AskState::Answered));
        assert_eq!(turn.assistant_text, "你好");
        if n == 1 {
            assert_eq!(turn.user_text, CONSTRAINT);
        } else {
            assert_eq!(turn.user_text, format!("继续 {}", n - u32::from(n > 17)));
        }
    }
    let mut before = None;
    let mut requests = std::collections::HashSet::new();
    loop {
        let page = db.usage_page(flint_storage::UsageScope::Session(&session), before, 50)?;
        let Some(last) = page.last() else { break };
        assert!(before.is_none_or(|cursor| last.sequence < cursor));
        before = Some(last.sequence);
        for entry in page {
            if entry.usage.role == ModelRole::Summarizer {
                assert!(requests.insert(entry.usage.request_id));
            }
        }
    }
    assert_eq!(requests.len(), published + 1); // Includes the cancelled attempt.
    assert_eq!(db.chat_context(&session)?[0].1, MEMO);
    assert_eq!(db.event_head(&session)?, cursor.after.ok_or("cursor")?.0);
    Ok(())
}
