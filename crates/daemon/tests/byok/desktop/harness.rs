use super::*;
use flint_protocol::{AgentMode, BackendControl};
use serde_json::{Value, json};
use std::{fs, path::Path, sync::LazyLock};

#[cfg(windows)]
#[path = "cli.rs"]
mod cli;

#[cfg(windows)]
#[path = "verification.rs"]
mod verification;

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
#[path = "mcp.rs"]
mod mcp;

#[path = "s38.rs"]
mod s38;

#[path = "engines.rs"]
mod engines;

#[path = "matrix.rs"]
mod matrix;

#[path = "summary.rs"]
mod summary;

#[path = "compression.rs"]
mod compression;

#[path = "memory.rs"]
mod memory;

#[path = "resilience.rs"]
mod resilience;

#[path = "worktree.rs"]
mod worktree;

#[path = "worktree_cockpit.rs"]
mod worktree_cockpit;

#[path = "workspace_tools.rs"]
mod workspace_tools;

#[path = "snapshots.rs"]
mod snapshots;

#[path = "shell_policy.rs"]
mod shell_policy;

// Don't run a linker per parallel test alongside time-bounded MCP discovery.
// Share only the bytes. Each test needs a fresh executable for pinning, mutation
// and process cleanup, even after another test's temporary directory is gone.
struct Fixture(Vec<u8>);

impl Fixture {
    fn compile(source: &str) -> Self {
        let dir = tempfile::tempdir().expect("fixture build directory");
        let program = dir.path().join("fixture.exe");
        assert!(
            std::process::Command::new("rustc")
                .args(["--edition=2024", source, "-o"])
                .arg(&program)
                .status()
                .expect("compile fixture")
                .success(),
            "failed to build {source}"
        );
        Self(fs::read(program).expect("read fixture"))
    }

    fn install(&self, path: &Path) -> std::io::Result<()> {
        let mut options = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o700);
        }
        options
            .write(true)
            .create_new(true)
            .open(path)?
            .write_all(&self.0)
    }
}

static ENGINE_FIXTURE: LazyLock<Fixture> =
    LazyLock::new(|| Fixture::compile("tests/fixtures/engines.rs"));

fn workspace(
    client: &mut LocalHistoryClient,
    root: &Path,
    listener: &TcpListener,
) -> Result<String, Box<dyn std::error::Error>> {
    client.command(&configure(
        format!("http://{}/v1", listener.local_addr()?),
        Some(credential()),
    ))?;
    client.command(&model("p", "local", true))?;
    client.command(&route(None))?;
    let Reply::WorkspaceAdded { workspace } = client.command(&Command::AddWorkspace {
        root_path: root.to_string_lossy().into_owned(),
    })?
    else {
        panic!("workspace")
    };
    let Reply::Created { session } = client.command(&Command::Create {
        workspace_id: Some(workspace.workspace_id),
    })?
    else {
        panic!("session")
    };
    Ok(session.session_id)
}

fn respond(listener: &TcpListener, response: &[u8]) -> Value {
    let (mut stream, _) = listener.accept().expect("loopback");
    let body = serde_json::from_slice(&read_request(&mut stream)).expect("request");
    reply_sse(&mut stream, response);
    body
}

fn orchestrate(session: &str, turn: &str, prompt: &str) -> Command {
    Command::Send {
        mode: None,
        session_id: session.into(),
        turn_id: turn.into(),
        role: ModelRole::Planner,
        prompt: prompt.into(),
    }
}

fn has_tool(request: &Value, name: &str) -> bool {
    request["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|tool| tool["function"]["name"] == name))
}

fn reply_sse(stream: &mut std::net::TcpStream, response: &[u8]) {
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", response.len()).expect("headers");
    stream.write_all(response).expect("response");
}

fn calls(items: &[(&str, Value)]) -> Vec<u8> {
    let tools = items
        .iter()
        .enumerate()
        .map(|(i, (name, args))| {
            json!({
                "index":i,"id":format!("{name}-{i}"),"type":"function",
                "function":{"name":name,"arguments":args.to_string()}
            })
        })
        .collect::<Vec<_>>();
    let delta = json!({"choices":[{"delta":{"tool_calls":tools},"finish_reason":"tool_calls"}]});
    format!("data: {delta}\n\ndata: [DONE]\n\n").into_bytes()
}

// An event can arrive in a page of its own. Even a three-tool round emits
// more than eight events (start, result, Blob, snapshot, usage, verification).
fn workflow(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    mut found: impl FnMut(Payload) -> bool,
) -> Test {
    let deadline = std::time::Instant::now() + Duration::from_secs(25);
    until_pages(client, cursor, 128, |event| {
        assert!(
            std::time::Instant::now() < deadline,
            "workflow exceeded deadline"
        );
        let terminal = matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Completed
                    | TaskState::Cancelled
                    | TaskState::Failed
                    | TaskState::BudgetExceeded
            }
        );
        let matched = found(event);
        assert!(!terminal || matched, "unexpected terminal event");
        matched
    })
}

fn completed(payload: Payload) -> bool {
    matches!(
        payload,
        Payload::TaskStateChanged {
            state: TaskState::Completed
        }
    )
}

fn read(session: &str, turn: &str, id: &str, offset: u32) -> Command {
    Command::ReadArtifact {
        session_id: session.into(),
        turn_id: turn.into(),
        call_id: id.into(),
        offset,
    }
}

fn stream(events: Vec<Value>) -> Vec<u8> {
    events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect::<String>()
        .into_bytes()
}

#[test]
fn responses_planner_recovers_from_parallel_and_invalid_calls_before_delegating() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir_all(root.join("src"))?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    s38::set_goal(&mut client, &session)?;
    let mut config = configure(
        format!("http://{}/v1", listener.local_addr()?),
        Some(credential()),
    );
    if let Command::SaveProvider { provider, .. } = &mut config {
        provider.format = ByokFormat::OpenAiResponses;
    }
    client.command(&config)?;
    client.command(&model("p", "planner", true))?;
    client.command(&route(Some(reference("p", "planner"))))?;
    let worker = thread::spawn(move || {
        let reply = |calls: &[(&str, &str, Value)]| {
            let mut items =
                vec![json!({"type":"reasoning","id":"ephemeral","summary":[],"status":null})];
            for (id, name, args) in calls {
                items.push(json!({"type":"function_call","name":name,"call_id":id,"arguments":args.to_string()}));
            }
            let mut frames = Vec::new();
            for (index, item) in items.into_iter().enumerate() {
                frames.push(json!({"type":"response.output_item.added","output_index":index,"item":{"type":item["type"],"id":null}}));
                frames.push(
                    json!({"type":"response.output_item.done","output_index":index,"item":item}),
                );
            }
            if calls.is_empty() {
                frames.push(json!({"type":"response.output_text.delta","delta":"done"}));
            }
            frames.push(json!({"type":"response.completed","response":{"status":null}}));
            let request = respond(&listener, &stream(frames));
            assert!(
                request["instructions"]
                    .as_str()
                    .is_some_and(|s| s.contains("- [ ] test 保留记录"))
            );
            assert_eq!(request["store"], false);
            assert!(!request["input"].to_string().contains("ephemeral"));
            request
        };
        let assign = |path: &str| json!({"description":"create","paths":[path]});
        reply(&[
            ("a", "delegate_task", assign("src/a.txt")),
            ("b", "delegate_task", assign("src/b.txt")),
        ]);
        let corrected = reply(&[("c", "delegate_task", assign("src"))]);
        assert_eq!(
            corrected["input"]
                .as_array()
                .expect("input array")
                .iter()
                .filter(|v| v["output"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("Error:")))
                .count(),
            2
        );
        let planner = reply(&[("d", "delegate_task", assign("./src/a.txt"))]);
        assert!(planner["input"].to_string().contains("relative file paths"));
        let child = reply(&[("e", "create_file", json!({"path":"src/a.txt","text":"ok"}))]);
        assert_eq!(child["model"], "local");
        assert_eq!(reply(&[])["model"], "local");
        let review = reply(&[]);
        assert_eq!(review["model"], "planner");
        assert!(review["input"].to_string().contains("workspace_verified"));
    });
    client.command(&orchestrate(&session, "correct", "create"))?;
    let mut cursor = SessionCursor {
        session_id: session,
        after: None,
    };
    let (mut started, mut rejected) = (0, 0);
    workflow(&mut client, &mut cursor, |event| {
        match &event {
            Payload::ToolStarted { tool, .. } if tool == "delegate_task" => started += 1,
            Payload::ToolCompleted { success: false, .. } => rejected += 1,
            _ => {}
        }
        completed(event)
    })?;
    worker.join().expect("provider");
    assert_eq!((started, rejected), (4, 3));
    assert_eq!(fs::read(root.join("src/a.txt"))?, b"ok");
    assert!(!root.join("src/b.txt").exists());
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn opening_retries_are_bounded_and_http_failures_replay_without_bodies() -> Test {
    for (statuses, succeeds) in [
        (vec![503, 429, 200], true),
        (vec![400], false),
        (vec![503; 3], false),
    ] {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        let store = temp.path().join("store");
        let server = LocalHistoryServer::desktop(&store)?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let session = workspace(&mut client, &root, &listener)?;
        let last = *statuses.last().expect("final HTTP status");
        let worker = thread::spawn(move || {
            let mut first = None;
            for status in statuses {
                let (mut socket, _) = listener.accept().expect("request");
                let request = read_request(&mut socket);
                assert!(first.get_or_insert_with(|| request.clone()) == &request);
                if status == 200 {
                    reply_sse(&mut socket, &full_body());
                } else {
                    write!(
                        socket,
                        "HTTP/1.1 {status} failed\r\nConnection: close\r\n\r\nprivate response body"
                    )
                    .expect("HTTP response");
                }
            }
        });
        client.command(&send(&session, "retry", "check"))?;
        let mut cursor = SessionCursor {
            session_id: session.clone(),
            after: None,
        };
        workflow(&mut client, &mut cursor, |event| {
            if succeeds {
                completed(event)
            } else {
                matches!(
                    event,
                    Payload::TaskStateChanged {
                        state: TaskState::Failed
                    }
                )
            }
        })?;
        worker.join().expect("provider");
        drop(client);
        server.shutdown()?;
        let history = flint_storage::History::read_only(&store)?;
        let errors: Vec<_> = history
            .events_after(&session, 0, 100)?
            .into_iter()
            .filter_map(|event| match event.payload {
                Payload::Error {
                    message, retryable, ..
                } => Some((message, retryable)),
                _ => None,
            })
            .collect();
        if succeeds {
            assert!(errors.is_empty());
        } else {
            assert_eq!(
                errors,
                [(format!("模型服务返回 HTTP {last}。"), last == 503)]
            );
        }
    }
    Ok(())
}

#[test]
fn recovers_from_early_eof_empty_final_text_and_length_truncation() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    fs::write(root.join("note.txt"), "hello world")?;
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        // Step 0: tool call emitted with finish_reason="stop" (real gateway quirk).
        let stop_tool = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"note.txt\"}"}}]}}]}),
            json!({"choices":[{"delta":{},"finish_reason":"stop"}]})
        );
        respond(&listener, stop_tool.as_bytes());

        // A heartbeat before EOF has no model output, so this attempt may replay.
        let (mut dropped, _) = listener.accept().expect("drop request");
        let original: Value = serde_json::from_slice(&read_request(&mut dropped)).expect("body");
        reply_sse(&mut dropped, b": keepalive\n\n");

        // Step 1 attempt 2: thinking only + empty visible text -> triggers 1 nudge instead of failing.
        let empty_after_tools = format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({"choices":[{"delta":{"reasoning_content":"done thinking"},"finish_reason":"stop"}]})
        );
        assert_eq!(respond(&listener, empty_after_tools.as_bytes()), original);

        // Step 2: reply hits finish_reason="length" -> continues instead of killing the turn.
        let truncated = format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({"choices":[{"delta":{"content":"First half. "},"finish_reason":"length"}]})
        );
        respond(&listener, truncated.as_bytes());

        // Step 3: concise final reply completes cleanly.
        let done = format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({"choices":[{"delta":{"content":"All done."},"finish_reason":"stop"}]})
        );
        respond(&listener, done.as_bytes());
    });

    client.command(&send(&session, "resilient", "inspect note"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    workflow(&mut client, &mut cursor, completed)?;
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    let history = flint_storage::History::read_only(&store)?;
    assert_eq!(history.turn_thinking(&session, 1)?, "done thinking");
    let events = history.events_after(&session, 0, 100)?;
    let text: String = events
        .iter()
        .filter_map(|e| match &e.payload {
            Payload::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(text.contains("First half."));
    assert!(text.contains("All done."));
    assert!(matches!(
        events.last().expect("terminal event").payload,
        Payload::TaskStateChanged {
            state: TaskState::Completed
        }
    ));
    Ok(())
}

#[test]
fn default_workspace_uses_tools_snapshots_and_shell_on_both_protocols() -> Test {
    for anthropic in [false, true] {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("工作区");
        fs::create_dir(&root)?;
        fs::write(root.join("数据.txt"), "a".repeat(4097))?;
        let store = temp.path().join("store");
        let server = LocalHistoryServer::desktop(&store)?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let session = workspace(&mut client, &root, &listener)?;
        if anthropic {
            let mut command = configure(
                format!("http://{}/v1", listener.local_addr()?),
                Some(credential()),
            );
            if let Command::SaveProvider { provider, .. } = &mut command {
                provider.format = ByokFormat::Anthropic;
            }
            client.command(&command)?;
        }
        let worker = thread::spawn(move || {
            let items = [
                ("read_file", json!({"path":"数据.txt"})),
                ("create_file", json!({"path":"新.txt","text":"有效"})),
                ("windows_shell", json!({"operation":"location"})),
            ];
            let (tools, done) = if anthropic {
                let mut blocks = Vec::new();
                for (i, (name, args)) in items.iter().enumerate() {
                    blocks.push(json!({"type":"content_block_start","index":i,"content_block":{"type":"tool_use","name":name,"id":format!("call-{i}"),"input":{}}}));
                    blocks.push(json!({"type":"content_block_delta","index":i,"delta":{"type":"input_json_delta","partial_json":args.to_string()}}));
                    blocks.push(json!({"type":"content_block_stop","index":i}));
                }
                blocks.extend([
                    json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
                    json!({"type":"message_stop"}),
                ]);
                (
                    stream(blocks),
                    stream(vec![
                        json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"done"}}),
                        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
                        json!({"type":"message_stop"}),
                    ]),
                )
            } else {
                (calls(&items), full_body())
            };
            let first = respond(&listener, &tools);
            assert!(
                first["tools"]
                    .as_array()
                    .is_some_and(|tools| tools.len() >= 7)
            );
            let next = respond(&listener, &done);
            let messages = next["messages"].as_array().expect("messages");
            let results = if anthropic {
                messages.last().expect("last")["content"]
                    .as_array()
                    .expect("results")
                    .as_slice()
            } else {
                &messages[messages.len() - 3..]
            };
            assert_eq!(results.len(), 3);
            assert_eq!(results[0]["content"].as_str().expect("output").len(), 4097);
            assert!(
                results[2]["content"]
                    .as_str()
                    .expect("shell result")
                    .contains("工作区")
            );
        });
        client.command(&send(&session, "run", "检查并写入文件"))?;
        let mut cursor = SessionCursor {
            session_id: session.clone(),
            after: None,
        };
        let mut blob = false;
        let mut checkpoint = false;
        workflow(&mut client, &mut cursor, |payload| {
            match &payload {
                Payload::BlobRef {
                    blob: reference, ..
                } => blob = reference.bytes.0 == 4097,
                Payload::CheckpointSaved { .. } => checkpoint = true,
                Payload::ToolCompleted { success, .. } => assert!(success),
                _ => {}
            }
            completed(payload)
        })?;
        assert!(blob && checkpoint);
        worker.join().expect("provider");
        assert_eq!(fs::read_to_string(root.join("新.txt"))?, "有效");
        drop(client);
        server.shutdown()?;
        let db = rusqlite::Connection::open(store.join("history.sqlite3"))?;
        for (table, expected) in [
            ("snapshots", 1),
            ("native_effects", 1),
            ("artifacts WHERE kind='tool'", 3),
            ("artifacts WHERE kind='diff'", 1),
            ("desktop_changes", 1),
            ("usage_snapshots", 2),
        ] {
            let count: u32 = db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })?;
            assert_eq!(count, expected, "{table}");
        }
    }
    Ok(())
}

#[test]
fn oversized_tool_outputs_keep_both_ends_and_full_artifacts() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let original = format!(
        "HEAD\n{}MIDDLE\n{}TAIL\n",
        "汉字𠮷".repeat(9000),
        "行\n".repeat(400)
    );
    fs::write(root.join("large.txt"), &original)?;
    let single = format!(
        "START{}HIDDEN{}END",
        "中🚀".repeat(9000),
        "🚀文".repeat(9000)
    );
    fs::write(root.join("single.txt"), &single)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        respond(
            &listener,
            &calls(&[
                ("read_file", json!({"path":"large.txt"})),
                ("read_lines", json!({"path":"large.txt","max_lines":500})),
                ("read_file", json!({"path":"large.txt","max_bytes":9})),
                ("read_file", json!({"path":"single.txt"})),
            ]),
        );
        let body = respond(&listener, &full_body());
        let tools: Vec<_> = body["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .filter(|m| m["role"] == "tool")
            .collect();
        assert_eq!(tools.len(), 4);
        // The ninth byte starts the next multibyte character.
        assert_eq!(tools[2]["content"], "HEAD\n汉");
        let text = tools[3]["content"].as_str().expect("single line");
        assert!(text.len() < 2400 && text.contains("START中🚀") && text.ends_with("🚀文END"));
        assert!(text.contains("lines 1-1 and 1-1.") && !text.contains("HIDDEN"));
        for msg in &tools[..2] {
            let text = msg["content"].as_str().expect("output");
            assert!(text.len() < 2400 && text.contains("HEAD") && text.contains("TAIL"));
            assert!(text.contains("Retained output lines 1-") && !text.contains("MIDDLE"));
        }
    });
    client.command(&send(&session, "large", "读取文件"))?;
    workflow(
        &mut client,
        &mut SessionCursor {
            session_id: session.clone(),
            after: None,
        },
        completed,
    )?;
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;

    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let mut numbered = String::new();
    for (index, line) in original.lines().enumerate() {
        use std::fmt::Write;
        writeln!(numbered, "{:>6}: {line}", index + 1)?;
    }
    numbered.push_str("[read_lines total_lines=403 start_line=1 max_lines=500 truncated=false]");
    for (call, expected) in [
        ("tool-1", original),
        ("tool-2", numbered),
        ("tool-4", single),
    ] {
        let mut cursor = 0;
        let mut artifact = String::new();
        loop {
            let Reply::ArtifactPage { text, next_offset } =
                client.command(&read(&session, "large", call, cursor))?
            else {
                panic!("artifact")
            };
            artifact.push_str(&text);
            let Some(next) = next_offset else { break };
            assert!(next > cursor);
            cursor = next;
        }
        assert_eq!(artifact.len(), expected.len(), "{call}");
        assert!(artifact == expected, "changed artifact: {call}");
    }
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn trim_only_affects_existing_expansions_in_next_model_request() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("项目");
    fs::create_dir(&root)?;
    let original = format!("{}unique tail", "汉字".repeat(1400));
    fs::write(root.join("read.txt"), &original)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let trim = Command::TrimTools {
        session_id: session.clone(),
    };
    let (ready, expanded) = std::sync::mpsc::sync_channel(1);
    let (release, proceed) = std::sync::mpsc::sync_channel(1);
    let worker = thread::spawn(move || {
        let request = calls(&[("read_file", json!({"path":"read.txt"}))]);
        respond(&listener, &request);
        let (mut socket, _) = listener.accept().expect("next request");
        let body: Value = serde_json::from_slice(&read_request(&mut socket)).expect("request");
        assert!(body["messages"].to_string().contains("unique tail"));
        ready.send(()).expect("ready");
        proceed.recv_timeout(Duration::from_secs(5)).expect("trim");
        reply_sse(&mut socket, &request);
        let last = respond(&listener, &full_body());
        let results = last["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .filter(|v| v["role"] == "tool")
            .collect::<Vec<_>>();
        assert_eq!(results.len(), 2);
        let old = results[0]["content"].as_str().expect("summary");
        assert!(
            old.contains("Output stored:") && old.contains("汉字") && !old.contains("unique tail")
        );
        assert!(
            results[1]["content"]
                .as_str()
                .expect("fresh")
                .contains("unique tail")
        );
    });
    client.command(&send(&session, "read", "读文件"))?;
    expanded.recv_timeout(Duration::from_secs(5))?;
    assert!(matches!(
        client.command(&trim)?,
        Reply::Trimmed { count: 1 }
    ));
    assert!(matches!(
        client.command(&trim)?,
        Reply::Trimmed { count: 0 }
    ));
    release.send(())?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    workflow(&mut client, &mut cursor, completed)?;
    worker.join().expect("provider");
    assert!(matches!(
        client.command(&trim)?,
        Reply::Trimmed { count: 0 }
    ));
    let Reply::ArtifactPage { text, .. } = client.command(&read(&session, "read", "tool-1", 0))?
    else {
        panic!("original")
    };
    assert_eq!(text, original);
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn restarted_conversation_receives_cancelled_progress_after_a_fresh_summary() -> Test {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let address = listener.local_addr()?;
    const ROTATED: &str = "new-route-fixture";
    client.command(&configure(
        format!("http://{address}/v1"),
        Some(credential()),
    ))?;
    client.command(&model("p", "local", true))?;
    client.command(&route(None))?;
    let Reply::Created { session } = client.command(&Command::Create { workspace_id: None })?
    else {
        panic!("session")
    };
    let id = session.session_id;
    let mut cursor = SessionCursor {
        session_id: id.clone(),
        after: None,
    };
    let worker = thread::spawn(move || {
        for _ in 0..2 {
            respond(&listener, &full_body());
        }
        let (mut socket, _) = listener.accept().expect("partial");
        read_request(&mut socket);
        let partial = format!("目前完成第一项\n{ROTATED}");
        let delta = json!({"choices":[{"delta":{"content":partial}}]});
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {delta}\n\n").expect("delta");
        let summary = respond(&listener, &full_body());
        assert_eq!(summary["model"], "summary");
        assert!(!summary["messages"].to_string().contains("编写索引"));
        let resumed = respond(&listener, &full_body());
        let messages = resumed["messages"].as_array().expect("messages");
        let tail = &messages[messages.len() - 3..];
        assert_eq!(tail[0]["content"], "编写索引");
        assert_eq!(tail[1]["role"], "assistant");
        let note = tail[1]["content"].as_str().expect("note");
        assert!(note.contains("cancelled") && note.contains("目前完成第一项"));
        assert!(!note.contains(ROTATED));
        assert_eq!(tail[2]["content"], "继续任务");
    });
    for turn in ["one", "two"] {
        client.command(&send(&id, turn, &"x".repeat(1600)))?;
        workflow(&mut client, &mut cursor, completed)?;
    }
    client.command(&send(&id, "third", "编写索引"))?;
    workflow(&mut client, &mut cursor, |e| {
        matches!(e, Payload::TextDelta { .. })
    })?;
    client.command(&Command::Cancel {
        session_id: id.clone(),
        task_id: "third".into(),
    })?;
    workflow(&mut client, &mut cursor, |e| {
        matches!(
            e,
            Payload::TaskStateChanged {
                state: TaskState::Cancelled
            }
        )
    })?;
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    // This piece of historical text only becomes sensitive after rotation.
    client.command(&configure(
        format!("http://{address}/v1"),
        Some(ROTATED.into()),
    ))?;
    client.command(&model("p", "summary", true))?;
    client.command(&Command::SetRouting {
        routing: RoleRouting {
            executor: Some(reference("p", "local")),
            planner: None,
            summarizer: Some(reference("p", "summary")),
            ..RoleRouting::default()
        },
    })?;
    client.command(&send(&id, "fourth", "继续任务"))?;
    workflow(&mut client, &mut cursor, completed)?;
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn planner_selection_survives_restart_and_tracks_admitted_roles_and_routing() -> Test {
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
    client.command(&model("p", "planner", true))?;
    let Reply::Created { session } = client.command(&Command::Create { workspace_id: None })?
    else {
        panic!("session")
    };
    let id = session.session_id;
    let select = |enabled| Command::SelectPlanner {
        session_id: id.clone(),
        enabled,
    };
    let selected = |client: &mut LocalHistoryClient| {
        let Reply::Sessions { sessions, .. } = client
            .command(&Command::Sessions {
                before: None,
                archived: None,
            })
            .expect("catalog")
        else {
            panic!("sessions")
        };
        sessions[0].planner == Some(true)
    };
    assert!(matches!(
        client.command(&select(true)),
        Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
    ));
    client.command(&route(Some(reference("p", "planner"))))?;
    assert!(matches!(client.command(&select(true))?, Reply::Accepted {}));
    client.command(&Command::SelectModel {
        session_id: id.clone(),
        model: Some(reference("p", "local")),
    })?;
    drop(client);
    server.shutdown()?;

    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    assert!(selected(&mut client));
    client.command(&select(false))?;
    assert!(!selected(&mut client));
    let mut cursor = SessionCursor {
        session_id: id.clone(),
        after: None,
    };
    client.command(&orchestrate(&id, "plan", "inspect"))?;
    let (mut socket, _) = listener.accept()?;
    let request: Value = serde_json::from_slice(&read_request(&mut socket))?;
    assert_eq!(request["model"], "planner");
    let executor = Command::SelectModel {
        session_id: id.clone(),
        model: Some(reference("p", "local")),
    };
    for command in [
        &executor,
        &select(false),
        &Command::CompactContext {
            session_id: id.clone(),
        },
    ] {
        assert!(matches!(
            client.command(command),
            Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
        ));
    }
    assert!(selected(&mut client));
    reply_sse(&mut socket, &full_body());
    drop(socket);
    workflow(&mut client, &mut cursor, completed)?;
    assert!(selected(&mut client));
    assert!(client.command(&send(&id, "plan", "duplicate")).is_err());
    assert!(selected(&mut client));
    let peer = thread::spawn(move || {
        assert_eq!(respond(&listener, &full_body())["model"], "local");
        assert_eq!(respond(&listener, &full_body())["model"], "local");
    });
    client.command(&send(&id, "run", "execute"))?;
    workflow(&mut client, &mut cursor, completed)?;
    assert!(!selected(&mut client));
    // The menu reselects the executor and then explicitly disables planning.
    // Restart before sending so turn admission cannot mask a lost selection.
    client.command(&select(true))?;
    client.command(&executor)?;
    assert!(selected(&mut client));
    client.command(&select(false))?;
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    assert!(!selected(&mut client));
    client.command(&send(&id, "single", "execute again"))?;
    workflow(&mut client, &mut cursor, completed)?;
    peer.join().expect("provider");
    client.command(&select(true))?;
    client.command(&route(None))?;
    assert!(!selected(&mut client));
    client.command(&route(Some(reference("p", "planner"))))?;
    client.command(&select(true))?;
    client.command(&model("p", "planner", false))?;
    assert!(!selected(&mut client));
    assert!(client.command(&select(true)).is_err());
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn explicit_executor_keeps_workspace_tools_with_a_configured_planner() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&model("p", "planner", true))?;
    client.command(&model("p", "chosen", true))?;
    client.command(&route(Some(reference("p", "planner"))))?;
    let worker = thread::spawn(move || {
        let first = respond(&listener, &full_body());
        assert_eq!(first["model"], "local");
        assert!(has_tool(&first, "create_file"));
        assert!(!has_tool(&first, "delegate_task"));
        assert!(!has_tool(&first, "set_plan_outline"));
        let selected = respond(
            &listener,
            &calls(&[("create_file", json!({"path":"one.txt","text":"single"}))]),
        );
        assert_eq!(selected["model"], "chosen");
        assert!(has_tool(&selected, "create_file"));
        assert!(!has_tool(&selected, "delegate_task"));
        assert_eq!(respond(&listener, &full_body())["model"], "chosen");
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    client.command(&send(&session, "default", "inspect"))?;
    workflow(&mut client, &mut cursor, completed)?;
    client.command(&Command::SelectModel {
        session_id: session.clone(),
        model: Some(reference("p", "chosen")),
    })?;
    client.command(&send(&session, "override", "write"))?;
    workflow(&mut client, &mut cursor, completed)?;
    worker.join().expect("provider");
    assert_eq!(fs::read_to_string(root.join("one.txt"))?, "single");
    let Reply::UsagePage { records, .. } = client.command(&Command::ReadUsage {
        session_id: session,
        before_sequence: None,
        limit: 10,
    })?
    else {
        panic!("usage")
    };
    assert_eq!(records.len(), 3);
    assert!(
        records
            .iter()
            .all(|row| row.usage.role == ModelRole::Executor)
    );
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn explicit_planner_requires_both_models_and_keeps_the_summary_route() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let request = orchestrate(&session, "base", &"x".repeat(3100));
    assert!(matches!(client.command(&request),
        Err(LocalIpcError::Backend(BackendError::Rejected { reason })) if reason.contains("编排模型")));
    client.command(&model("p", "planner", true))?;
    client.command(&model("p", "memo", true))?;
    let routing = |executor| Command::SetRouting {
        routing: RoleRouting {
            planner: Some(reference("p", "planner")),
            executor,
            summarizer: Some(reference("p", "memo")),
            ..RoleRouting::default()
        },
    };
    client.command(&routing(None))?;
    assert!(matches!(client.command(&request),
        Err(LocalIpcError::Backend(BackendError::Rejected { reason })) if reason.contains("执行模型")));
    client.command(&routing(Some(reference("p", "local"))))?;
    let worker = thread::spawn(move || {
        for _ in 0..2 {
            let primary = respond(&listener, &full_body());
            assert_eq!(primary["model"], "planner");
            assert!(has_tool(&primary, "delegate_task"));
            assert!(!has_tool(&primary, "create_file"));
        }
        let memo = String::from_utf8(full_body())
            .expect("sse")
            .replace("你好", "keep-memo");
        let summary = respond(&listener, memo.as_bytes());
        assert_eq!(summary["model"], "memo");
        assert!(summary["tools"].is_null());
        let primary = respond(
            &listener,
            &calls(&[(
                "delegate_task",
                json!({"description":"inspect","paths":["one.txt"]}),
            )]),
        );
        assert_eq!(primary["model"], "planner");
        assert!(primary["messages"].to_string().contains("keep-memo"));
        let child = respond(&listener, &full_body());
        assert_eq!(child["model"], "local");
        assert!(has_tool(&child, "create_file"));
        assert_eq!(respond(&listener, &full_body())["model"], "planner");
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    for command in [
        request,
        orchestrate(&session, "tail", "tail"),
        orchestrate(&session, "check", "check"),
    ] {
        client.command(&command)?;
        workflow(&mut client, &mut cursor, completed)?;
    }
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn explicit_planner_cannot_delegate_without_a_workspace_or_in_legacy_ask() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&model("p", "planner", true))?;
    client.command(&route(Some(reference("p", "planner"))))?;
    client.command(&Command::SelectMode {
        session_id: session.clone(),
        mode: AgentMode::Ask,
    })?;
    let Reply::Created { session: plain } =
        client.command(&Command::Create { workspace_id: None })?
    else {
        panic!("session")
    };
    let worker = thread::spawn(move || {
        let plain = respond(&listener, &full_body());
        assert_eq!(plain["model"], "planner");
        assert!(plain["tools"].is_null());
        let ask = respond(
            &listener,
            &calls(&[
                ("set_plan_outline", two_steps()),
                (
                    "delegate_task",
                    json!({"description":"edit","paths":["blocked.txt"]}),
                ),
                ("create_file", json!({"path":"blocked.txt","text":"bad"})),
            ]),
        );
        assert_eq!(ask["model"], "planner");
        assert!(has_tool(&ask, "read_file"));
        assert!(!has_tool(&ask, "set_plan_outline"));
        assert!(!has_tool(&ask, "delegate_task") && !has_tool(&ask, "create_file"));
        assert_eq!(respond(&listener, &full_body())["model"], "planner");
    });
    for id in [plain.session_id, session] {
        client.command(&orchestrate(&id, "read", "inspect"))?;
        let mut cursor = SessionCursor {
            session_id: id,
            after: None,
        };
        workflow(&mut client, &mut cursor, |event| {
            assert!(!matches!(event, Payload::PlanUpdated { .. }));
            if let Payload::ToolCompleted { success, .. } = &event {
                assert!(!success);
            }
            completed(event)
        })?;
    }
    worker.join().expect("provider");
    assert!(!root.join("blocked.txt").exists());
    drop(client);
    server.shutdown()?;
    Ok(())
}

fn approve_next(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    task: &str,
    expected: &str,
) -> Test {
    let mut ticket = None;
    workflow(client, cursor, |event| {
        assert!(!matches!(event, Payload::CheckpointSaved { .. }));
        if let Payload::ApprovalRequested {
            operation,
            request_id,
            ..
        } = event
        {
            assert_eq!(operation, expected);
            ticket = Some(request_id);
            return true;
        }
        false
    })?;
    client.command(&Command::Control {
        session_id: cursor.session_id.clone(),
        command: BackendControl::Reply {
            task_id: task.into(),
            request_id: ticket.ok_or("missing approval")?,
            approved: true,
        },
    })?;
    Ok(())
}

#[test]
fn legacy_plan_limits_delegation_to_approved_paths_and_keeps_planner_read_only() -> Test {
    for scenario in ["early", "outside", "direct", "approved"] {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let session = workspace(&mut client, &root, &listener)?;
        client.command(&model("p", "planner", true))?;
        client.command(&route(Some(reference("p", "planner"))))?;
        client.command(&Command::SelectMode {
            session_id: session.clone(),
            mode: AgentMode::Plan,
        })?;
        let worker = thread::spawn(move || {
            let create = calls(&[("create_file", json!({"path":"allowed.txt","text":"ok"}))]);
            let inspect = calls(&[(
                "delegate_task",
                json!({"description":"inspect","read_only":true,"paths":[]}),
            )]);
            if scenario != "early" {
                if scenario == "approved" {
                    respond(&listener, &calls(&[("set_plan_outline", two_steps())]));
                    respond(&listener, &inspect);
                }
                let first = respond(
                    &listener,
                    &calls(&[(
                        "propose_plan",
                        json!({
                            "steps":[{"description":"create","paths":["allowed.txt"]}]
                        }),
                    )]),
                );
                assert!(has_tool(&first, "propose_plan"));
                assert!(!has_tool(&first, "create_file"));
                if scenario == "approved" {
                    assert!(
                        first["messages"]
                            .to_string()
                            .contains("plan approval first")
                    );
                }
            }
            if scenario == "direct" {
                respond(&listener, &create);
                let denied = respond(&listener, &full_body());
                assert!(denied["messages"].to_string().contains("Error:"));
            } else {
                let path = if scenario == "outside" {
                    "other.txt"
                } else {
                    "allowed.txt"
                };
                let planner = respond(
                    &listener,
                    &calls(&[(
                        "delegate_task",
                        json!({
                            "description":"create","paths":[path]
                        }),
                    )]),
                );
                assert_eq!(planner["model"], "planner");
                if scenario == "approved" {
                    assert_eq!(respond(&listener, &create)["model"], "local");
                    assert_eq!(respond(&listener, &full_body())["model"], "local");
                    let review = respond(&listener, &inspect);
                    assert_eq!(review["model"], "planner");
                    let check = respond(
                        &listener,
                        &calls(&[("read_file", json!({"path":"allowed.txt"}))]),
                    );
                    assert_eq!(check["model"], "local");
                    assert!(!has_tool(&check, "write_file"));
                    let result = respond(&listener, &full_body());
                    assert_eq!(
                        result["messages"]
                            .as_array()
                            .expect("messages")
                            .last()
                            .expect("read")["content"],
                        "ok"
                    );
                    assert_eq!(respond(&listener, &full_body())["model"], "planner");
                }
            }
        });
        let mut cursor = SessionCursor {
            session_id: session.clone(),
            after: None,
        };
        client.command(&orchestrate(&session, scenario, "create"))?;
        if scenario != "early" {
            approve_next(&mut client, &mut cursor, scenario, "approve_plan")?;
        }
        workflow(&mut client, &mut cursor, |event| {
            if scenario == "approved" {
                completed(event)
            } else {
                assert!(
                    !matches!(event, Payload::UsageUpdated {ref usage} if usage.role == ModelRole::Executor)
                );
                matches!(
                    event,
                    Payload::TaskStateChanged {
                        state: TaskState::Failed
                    }
                )
            }
        })?;
        worker.join().expect("provider");
        assert_eq!(root.join("allowed.txt").exists(), scenario == "approved");
        assert!(!root.join("other.txt").exists());
        drop(client);
        server.shutdown()?;
    }
    Ok(())
}

#[test]
fn planner_and_delegate_cannot_expand_write_scope() -> Test {
    for direct in [true, false] {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        let server = LocalHistoryServer::desktop(&temp.path().join("private"))?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let session = workspace(&mut client, &root, &listener)?;
        client.command(&model("p", "reviewer", true))?;
        client.command(&route(Some(reference("p", "reviewer"))))?;
        let worker = thread::spawn(move || {
            if !direct {
                respond(
                    &listener,
                    &calls(&[(
                        "delegate_task",
                        json!({"description":"create file","paths":["allowed.txt"]}),
                    )]),
                );
            }
            let dispatch = respond(
                &listener,
                &calls(&[("create_file", json!({"path":"outside.txt","text":"wrong"}))]),
            );
            assert_eq!(dispatch["model"], if direct { "reviewer" } else { "local" });
            let result = respond(&listener, &full_body());
            assert!(
                result["messages"]
                    .as_array()
                    .expect("messages")
                    .last()
                    .expect("result")["content"]
                    .as_str()
                    .expect("error")
                    .starts_with("Error:")
            );
            if !direct {
                let review = respond(&listener, &full_body());
                assert_eq!(review["model"], "reviewer");
                assert!(
                    review["messages"]
                        .to_string()
                        .contains("workspace_verified")
                );
            }
        });
        client.command(&orchestrate(&session, "job", "test"))?;
        let mut cursor = SessionCursor {
            session_id: session.clone(),
            after: None,
        };
        workflow(&mut client, &mut cursor, |event| {
            matches!(
                event,
                Payload::TaskStateChanged {
                    state: TaskState::Failed
                }
            )
        })?;
        worker.join().expect("provider");
        assert!(!root.join("outside.txt").exists());
        drop(client);
        server.shutdown()?;
    }
    Ok(())
}

#[test]
fn cancellation_closes_delegated_approval_and_preserves_file() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    fs::write(root.join("keep.txt"), "original")?;
    let server = LocalHistoryServer::desktop(&temp.path().join("private"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&model("p", "reviewer", true))?;
    client.command(&route(Some(reference("p", "reviewer"))))?;
    let worker = thread::spawn(move || {
        respond(
            &listener,
            &calls(&[(
                "delegate_task",
                json!({"description":"remove file","paths":["keep.txt"]}),
            )]),
        );
        respond(
            &listener,
            &calls(&[("delete_file", json!({"path":"keep.txt"}))]),
        );
    });
    client.command(&orchestrate(&session, "job", "remove"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let mut pending = None;
    workflow(&mut client, &mut cursor, |payload| {
        if let Payload::ApprovalRequested { request_id, .. } = payload {
            pending = Some(request_id);
            return true;
        }
        false
    })?;
    client.command(&Command::Cancel {
        session_id: session.clone(),
        task_id: "job".into(),
    })?;
    let mut closed = false;
    workflow(&mut client, &mut cursor, |payload| {
        if let Payload::ApprovalResolved {
            request_id,
            approved: false,
        } = &payload
        {
            closed = Some(request_id) == pending.as_ref();
        }
        matches!(
            payload,
            Payload::TaskStateChanged {
                state: TaskState::Cancelled
            }
        )
    })?;
    assert!(closed);
    assert!(
        client
            .command(&Command::Control {
                session_id: session,
                command: BackendControl::Reply {
                    task_id: "job".into(),
                    request_id: pending.expect("pending"),
                    approved: true
                }
            })
            .is_err()
    );
    worker.join().expect("provider");
    assert_eq!(fs::read_to_string(root.join("keep.txt"))?, "original");
    drop(client);
    server.shutdown()?;
    Ok(())
}

fn two_steps() -> Value {
    json!({"steps":[{"id":"read","title":"检查输入"},{"id":"check","title":"验证结果"}]})
}

#[test]
fn outline_links_titles_and_retries_without_disclosing_instructions_in_progress() -> Test {
    use flint_protocol::StepState::{Completed, Pending, Running};
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&model("p", "planner", true))?;
    client.command(&route(Some(reference("p", "planner"))))?;
    let worker = thread::spawn(move || {
        let initial = respond(&listener, &calls(&[("set_plan_outline", two_steps())]));
        assert_eq!(initial["model"], "planner");
        assert!(has_tool(&initial, "set_plan_outline"));
        let delegate = |args| calls(&[("delegate_task", args)]);
        let mut task = json!({
            "description":"Inspect all source files and list missing inputs.", "paths":[],
            "read_only":true, "title":"查".repeat(60), "outline_step_id":"read"
        });
        let planner = respond(&listener, &delegate(task.clone()));
        assert!(planner["messages"].to_string().contains("Outline recorded"));
        let child = respond(&listener, &full_body());
        assert_eq!(child["model"], "local");
        assert!(!has_tool(&child, "set_plan_outline"));
        let instructions = child["messages"]
            .as_array()
            .expect("messages")
            .last()
            .expect("task")["content"]
            .as_str()
            .expect("assignment");
        assert_eq!(
            serde_json::from_str::<Value>(instructions).expect("assignment")["assignment"],
            task["description"]
        );
        task["retry_of"] = json!("read");
        task["outline_step_id"] = json!("check");
        let review = respond(&listener, &delegate(task));
        let report = review["messages"]
            .as_array()
            .expect("messages")
            .last()
            .expect("report")["content"]
            .as_str()
            .expect("report");
        assert_eq!(
            serde_json::from_str::<Value>(report).expect("report")["step_id"],
            "read"
        );
        let retry = respond(
            &listener,
            &delegate(json!({
                "description":"Check the generated inputs too.","paths":[],"read_only":true,"retry_of":"read"
            })),
        );
        assert!(
            retry["messages"]
                .to_string()
                .contains("original outline_step_id")
        );
        let child = respond(&listener, &full_body());
        assert!(
            child["messages"]
                .to_string()
                .contains("Check the generated inputs too.")
        );
        let mut next =
            json!({"description":"Verify the input list.", "paths":[], "read_only":true});
        let planner = respond(&listener, &delegate(next.clone()));
        assert_eq!(planner["model"], "planner");
        assert_eq!(respond(&listener, &full_body())["model"], "local");
        next["outline_step_id"] = json!("read");
        respond(&listener, &delegate(next));
        let final_request = respond(&listener, &full_body());
        assert!(
            final_request["messages"]
                .to_string()
                .contains("pending outline_step_id")
        );
    });
    client.command(&orchestrate(&session, "outline", "inspect and check"))?;
    let mut cursor = SessionCursor {
        session_id: session,
        after: None,
    };
    let mut updates = Vec::new();
    let mut details = Vec::new();
    workflow(&mut client, &mut cursor, |event| {
        match event {
            Payload::PlanUpdated {
                step_id,
                description,
                state,
            } => updates.push((step_id, description, state)),
            Payload::ToolStarted {
                tool,
                detail: Some(detail),
                ..
            } if tool == "delegate_task" => details.push(detail),
            Payload::ApprovalRequested { .. } | Payload::CheckpointSaved { .. } => {
                panic!("unexpected side effect")
            }
            other => return completed(other),
        }
        false
    })?;
    worker.join().expect("provider");
    let title = "查".repeat(60);
    assert_eq!(details, [title.as_str(), title.as_str(), "验证结果"]);
    assert_eq!(
        updates,
        [
            ("read".into(), "检查输入".into(), Pending),
            ("check".into(), "验证结果".into(), Pending),
            ("read".into(), title.clone(), Running),
            ("read".into(), title.clone(), Running),
            ("read".into(), title, Completed),
            ("check".into(), "验证结果".into(), Running),
            ("check".into(), "验证结果".into(), Completed),
        ]
    );
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn outline_rejects_invalid_steps_and_delegations_before_publishing_progress() -> Test {
    use flint_protocol::StepState;
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    worktree::fixture(&root)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&model("p", "planner", true))?;
    client.command(&route(Some(reference("p", "planner"))))?;
    let worker = thread::spawn(move || {
        let outline = |args| calls(&[("set_plan_outline", args)]);
        let delegate = |args| calls(&[("delegate_task", args)]);
        let mut task = json!({"description":"inspect", "paths":[], "read_only":true, "outline_step_id":"read"});
        let mut invalid = vec![
            outline(json!({"steps":[{"id":"only","title":"only"}]})),
            outline(
                json!({"steps":(0..9).map(|i| json!({"id":i.to_string(),"title":"task"})).collect::<Vec<_>>()}),
            ),
            calls(&[
                ("set_plan_outline", two_steps()),
                ("set_plan_outline", two_steps()),
            ]),
        ];
        for (field, value) in [
            ("id", "read".into()),
            ("id", " ".into()),
            ("title", "".into()),
            ("title", "两\n行".into()),
            ("title", "字".repeat(81)),
            ("unknown", "extra".into()),
        ] {
            let mut args = two_steps();
            args["steps"][1][field] = Value::String(value);
            invalid.push(outline(args));
        }
        let mut valid = two_steps();
        valid["steps"][1]["title"] = json!("字".repeat(80));
        let mut cases = invalid
            .into_iter()
            .map(|body| (body, false))
            .collect::<Vec<_>>();
        cases.push((outline(valid), true));
        cases.push((outline(two_steps()), false));
        for title in [" ".into(), "bad\tlabel".into(), "字".repeat(61)] {
            task["title"] = json!(title);
            cases.push((delegate(task.clone()), false));
        }
        task["title"] = json!("检查");
        task["outline_step_id"] = json!("missing");
        cases.push((delegate(task), false));
        let mut expected_success = None;
        for (body, success) in cases.into_iter().chain([(full_body(), true)]) {
            let request = respond(&listener, &body);
            assert_eq!(request["model"], "planner");
            if let Some(previous) = expected_success {
                let last = request["messages"]
                    .as_array()
                    .expect("messages")
                    .last()
                    .expect("result");
                assert_eq!(
                    !last["content"]
                        .as_str()
                        .expect("result")
                        .starts_with("Error:"),
                    previous
                );
            }
            expected_success = Some(success);
        }
    });
    client.command(&orchestrate(&session, "invalid", "inspect"))?;
    let mut cursor = SessionCursor {
        session_id: session,
        after: None,
    };
    let mut pending = Vec::new();
    workflow(&mut client, &mut cursor, |event| {
        if matches!(event, Payload::WorktreeUpdated { .. }) {
            assert_eq!(pending.len(), 2, "outline metadata triggered a checkout");
        }
        if let Payload::PlanUpdated {
            step_id,
            description,
            state,
        } = event
        {
            assert_eq!(state, StepState::Pending);
            pending.push((step_id, description));
            return false;
        }
        completed(event)
    })?;
    worker.join().expect("provider");
    assert_eq!(
        pending,
        [
            ("read".into(), "检查输入".into()),
            ("check".into(), "字".repeat(80))
        ]
    );
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn outline_marks_an_interrupted_executor_failed_and_keeps_pending_steps() -> Test {
    use flint_protocol::StepState::{Failed, Pending, Running};
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&model("p", "planner", true))?;
    client.command(&route(Some(reference("p", "planner"))))?;
    let worker = thread::spawn(move || {
        let task = calls(&[(
            "delegate_task",
            json!({"description":"inspect", "paths":[], "read_only":true, "outline_step_id":"check"}),
        )]);
        respond(&listener, &task);
        let rejected = respond(&listener, &calls(&[("set_plan_outline", two_steps())]));
        assert!(
            rejected["messages"]
                .to_string()
                .contains("Call set_plan_outline before")
        );
        respond(&listener, &task);
        let (mut socket, _) = listener.accept().expect("executor");
        let request: Value = serde_json::from_slice(&read_request(&mut socket)).expect("request");
        assert_eq!(request["model"], "local");
        write!(socket, "HTTP/1.1 400 failed\r\nConnection: close\r\n\r\n").expect("HTTP response");
    });
    client.command(&orchestrate(&session, "interrupted", "inspect"))?;
    let mut cursor = SessionCursor {
        session_id: session,
        after: None,
    };
    let mut updates = Vec::new();
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::PlanUpdated { step_id, state, .. } = event {
            updates.push((step_id, state));
            return false;
        }
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    })?;
    worker.join().expect("provider");
    assert_eq!(
        updates,
        [
            ("read".into(), Pending),
            ("check".into(), Pending),
            ("check".into(), Running),
            ("check".into(), Failed)
        ]
    );
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn read_only_delegation_checks_the_workspace_without_claiming_write_paths() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    fs::write(root.join("README.md"), "local evidence")?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&model("p", "planner", true))?;
    client.command(&route(Some(reference("p", "planner"))))?;
    let worker = thread::spawn(move || {
        let delegate = |args| calls(&[("delegate_task", args)]);
        let initial = respond(
            &listener,
            &delegate(json!({"description":"write","paths":[]})),
        );
        let schema = &initial["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .find(|t| t["function"]["name"] == "delegate_task")
            .expect("delegate")["function"]["parameters"];
        assert_eq!(schema["properties"]["read_only"]["type"], "boolean");
        assert_eq!(schema["properties"]["paths"]["minItems"], 0);
        let check = json!({"description":"inspect README","read_only":true,"paths":[]});
        let corrected = respond(&listener, &delegate(check));
        assert_eq!(corrected["model"], "planner");
        assert!(corrected["messages"].to_string().contains("Error:"));
        let child = respond(
            &listener,
            &calls(&[
                ("read_file", json!({"path":"README.md"})),
                #[cfg(windows)]
                (
                    "run_workspace_command",
                    json!({"program":"where","args":[".:README.md"]}),
                ),
            ]),
        );
        assert_eq!(child["model"], "local");
        assert!(has_tool(&child, "read_file"));
        #[cfg(windows)]
        assert!(has_tool(&child, "run_workspace_command"));
        for name in [
            "write_file",
            "apply_patch",
            "create_file",
            "replace_in_file",
            "delete_file",
            "browser_inspect",
        ] {
            assert!(!has_tool(&child, name), "{name}");
        }
        let result = respond(&listener, &full_body());
        assert!(result["messages"].to_string().contains("local evidence"));
        #[cfg(windows)]
        assert!(result["messages"].to_string().contains("exit_code=0"));
        let review = respond(
            &listener,
            &delegate(json!({
                "description":"edit instead","paths":["README.md"],"retry_of":"step-1"
            })),
        );
        assert_eq!(review["model"], "planner");
        assert!(!review["messages"].to_string().contains("local evidence"));
        let report: Value = serde_json::from_str(
            review["messages"]
                .as_array()
                .expect("messages")
                .last()
                .expect("report")["content"]
                .as_str()
                .expect("summary"),
        )
        .expect("report JSON");
        assert_eq!(report["workspace_verified"], true);
        assert_eq!(report["changed_files"], json!([]));
        assert_eq!(report["summary"], "你好");
        let refused = respond(&listener, &full_body());
        assert_eq!(refused["model"], "planner");
        assert!(refused["messages"].to_string().contains("same exact paths"));
    });
    client.command(&orchestrate(&session, "check", "inspect"))?;
    let mut cursor = SessionCursor {
        session_id: session,
        after: None,
    };
    #[cfg(windows)]
    approve_next(&mut client, &mut cursor, "check", "run_workspace_command")?;
    workflow(&mut client, &mut cursor, |event| {
        assert!(!matches!(
            event,
            Payload::CheckpointSaved { .. } | Payload::ApprovalRequested { .. }
        ));
        completed(event)
    })?;
    worker.join().expect("provider");
    assert_eq!(fs::read(root.join("README.md"))?, b"local evidence");
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn read_only_delegation_denies_edits_even_in_full_auto() -> Test {
    use flint_protocol::StepState;
    for mode in [AgentMode::SandboxAuto, AgentMode::FullAuto] {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        fs::write(root.join("note.txt"), "original\n")?;
        let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let session = workspace(&mut client, &root, &listener)?;
        client.command(&model("p", "planner", true))?;
        client.command(&route(Some(reference("p", "planner"))))?;
        let worker = thread::spawn(move || {
            let delegate = |paths| {
                calls(&[(
                    "delegate_task",
                    json!({
                        "description":"inspect","read_only":true,"paths":paths,
                        "title":"检查文本", "outline_step_id":"read"
                    }),
                )])
            };
            respond(&listener, &calls(&[("set_plan_outline", two_steps())]));
            respond(&listener, &delegate(json!(["note.txt"])));
            let rejected = respond(&listener, &delegate(json!([])));
            assert_eq!(rejected["model"], "planner");
            assert!(rejected["messages"].to_string().contains("Error:"));
            let edits = [
                ("write_file", json!({"path":"new.txt","content":"new"})),
                (
                    "apply_patch",
                    json!({"path":"note.txt","patch":"@@ -1 +1 @@\n-original\n+changed\n"}),
                ),
                ("delete_file", json!({"path":"note.txt"})),
                (
                    "run_workspace_command",
                    json!({"program":"cargo","args":["test"]}),
                ),
            ];
            let child = respond(&listener, &calls(&edits));
            assert_eq!(child["model"], "local");
            let results = respond(&listener, &full_body());
            let errors = results["messages"]
                .as_array()
                .expect("messages")
                .iter()
                .filter(|m| m["role"] == "tool")
                .collect::<Vec<_>>();
            assert_eq!(errors.len(), edits.len());
            let (command, edits) = errors.split_last().expect("command result");
            assert_eq!(
                command["content"],
                "Error: Operation refused: UnknownImpact"
            );
            for error in edits {
                assert_eq!(
                    error["content"],
                    "Error: This work mode does not authorize this edit."
                );
            }
            let review = respond(&listener, &full_body());
            assert_eq!(review["model"], "planner");
            assert_eq!(review["max_tokens"], 1024);
        });
        client.command(&Command::Send {
            session_id: session.clone(),
            turn_id: "check".into(),
            role: ModelRole::Planner,
            prompt: "inspect".into(),
            mode: Some(mode),
        })?;
        let mut cursor = SessionCursor {
            session_id: session,
            after: None,
        };
        let mut states = Vec::new();
        workflow(&mut client, &mut cursor, |event| {
            if let Payload::PlanUpdated {
                step_id,
                description,
                state,
            } = event
            {
                if step_id == "read" {
                    if state != StepState::Pending {
                        assert_eq!(description, "检查文本");
                    }
                    states.push(state);
                }
                return false;
            }
            assert!(!matches!(
                event,
                Payload::CheckpointSaved { .. } | Payload::ApprovalRequested { .. }
            ));
            matches!(
                event,
                Payload::TaskStateChanged {
                    state: TaskState::Failed
                }
            )
        })?;
        worker.join().expect("provider");
        assert_eq!(
            states,
            [StepState::Pending, StepState::Running, StepState::Failed]
        );
        assert!(!root.join("new.txt").exists());
        assert_eq!(fs::read(root.join("note.txt"))?, b"original\n");
        drop(client);
        server.shutdown()?;
    }
    Ok(())
}

#[test]
fn planner_restores_the_original_reply_limit_after_a_failed_review_and_repair() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    fs::write(root.join("note.txt"), "draft\n")?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let mut planner = model("p", "planner", true);
    if let Command::SaveModel { model } = &mut planner {
        model.context_limit = Some(24_576);
    }
    client.command(&planner)?;
    client.command(&route(Some(reference("p", "planner"))))?;
    let worker = thread::spawn(move || {
        let delegate = |args| calls(&[("delegate_task", args)]);
        let patch = |old: &str| {
            calls(&[(
                "apply_patch",
                json!({
                    "path":"note.txt","patch":format!("@@ -1 +1 @@\n-{old}\n+done\n")
                }),
            )])
        };
        let mut task = json!({"description":"update note","paths":["note.txt"]});
        let initial = respond(&listener, &delegate(task.clone()));
        assert_eq!(initial["max_tokens"], 12_288);
        respond(&listener, &patch("stale"));
        respond(&listener, &full_body());
        task["retry_of"] = json!("step-1");
        let correction = respond(&listener, &delegate(task));
        assert_eq!(correction["model"], "planner");
        assert_eq!(correction["max_tokens"], 1024);
        let retry = respond(&listener, &patch("draft"));
        assert_eq!(retry["model"], "local");
        assert_eq!(retry["max_tokens"], 4096);
        respond(&listener, &full_body());
        let final_request = respond(&listener, &full_body());
        assert_eq!(final_request["model"], "planner");
        assert_eq!(final_request["max_tokens"], initial["max_tokens"]);
    });
    client.command(&orchestrate(&session, "repair", "update note"))?;
    let mut cursor = SessionCursor {
        session_id: session,
        after: None,
    };
    workflow(&mut client, &mut cursor, completed)?;
    worker.join().expect("provider");
    assert_eq!(fs::read(root.join("note.txt"))?, b"done\n");
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn planner_delegates_to_session_model_and_reviews_only_a_scoped_report() -> Test {
    use flint_protocol::{ReasoningEffort, StepState};
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("任务");
    fs::create_dir(&root)?;
    fs::write(root.join("input.txt"), "child-only".repeat(800))?;
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&model("p", "planner", true))?;
    client.command(&model("p", "chosen", true))?;
    let mut planner = reference("p", "planner");
    planner.reasoning_effort = Some(ReasoningEffort::High);
    client.command(&route(Some(planner)))?;
    let mut selected = reference("p", "chosen");
    selected.reasoning_effort = Some(ReasoningEffort::Low);
    client.command(&Command::SelectModel {
        session_id: session.clone(),
        model: Some(selected),
    })?;
    let worker = thread::spawn(move || {
        let initial = respond(
            &listener,
            &calls(&[(
                "delegate_task",
                json!({"description":"create file","paths":["result.txt"]}),
            )]),
        );
        assert_eq!(initial["model"], "planner");
        assert_eq!(initial["reasoning_effort"], "high");
        let tools = initial["tools"].as_array().expect("planner tools");
        assert!(
            tools
                .iter()
                .any(|t| t["function"]["name"] == "delegate_task")
        );
        assert!(!tools.iter().any(|t| t["function"]["name"] == "create_file"));
        let child = respond(
            &listener,
            &calls(&[
                ("read_file", json!({"path":"input.txt"})),
                ("create_file", json!({"path":"result.txt","text":"draft"})),
            ]),
        );
        assert_eq!(child["model"], "chosen");
        assert_eq!(child["reasoning_effort"], "low");
        assert!(!child["messages"].to_string().contains("user-private"));
        let result = respond(&listener, &full_body());
        assert!(result["messages"].to_string().contains("child-only"));
        let review = respond(
            &listener,
            &calls(&[(
                "delegate_task",
                json!({"description":"replace draft","paths":["result.txt"],"retry_of":"step-1"}),
            )]),
        );
        assert_eq!(review["model"], "planner");
        assert!(!review["messages"].to_string().contains("child-only"));
        assert!(review["messages"].to_string().contains("result.txt"));
        let retry = respond(
            &listener,
            &calls(&[(
                "apply_patch",
                json!({"path":"result.txt","patch":"@@ -1,1 +1,1 @@\n-draft\n+reviewed\n"}),
            )]),
        );
        assert_eq!(retry["model"], "chosen");
        respond(&listener, &full_body());
        let final_request = respond(&listener, &full_body());
        assert_eq!(final_request["model"], "planner");
        assert!(!final_request["messages"].to_string().contains("child-only"));
        let report: Value = serde_json::from_str(
            final_request["messages"]
                .as_array()
                .expect("messages")
                .last()
                .expect("last report")["content"]
                .as_str()
                .expect("summary"),
        )
        .expect("report");
        assert_eq!(
            report["checks"],
            json!({"build":"not_configured","test":"not_configured"})
        );
        assert_eq!(report["turn_diff_stat"]["added"], 1);
        assert_eq!(report["turn_diff_stat"]["removed"], 0);
    });
    client.command(&orchestrate(&session, "job", "user-private"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let mut text = String::new();
    let mut finished = false;
    workflow(&mut client, &mut cursor, |event| {
        match &event {
            Payload::TextDelta { text: delta } => text.push_str(delta),
            Payload::PlanUpdated {
                state: StepState::Completed,
                ..
            } => finished = true,
            _ => {}
        }
        completed(event)
    })?;
    worker.join().expect("provider");
    assert!(finished);
    assert_eq!(text, "你好");
    assert_eq!(fs::read_to_string(root.join("result.txt"))?, "reviewed");
    drop(client);
    server.shutdown()?;
    let db = flint_storage::History::open(&store)?;
    let page = db.bounded_page(&session, None, 1)?;
    let diffs: Vec<_> = page[0]
        .artifacts
        .iter()
        .filter(|a| a.kind == flint_protocol::ArtifactKind::Diff)
        .collect();
    assert_eq!(diffs.len(), 1);
    assert!(
        matches!(&diffs[0].body, flint_storage::StoredText::Inline(text) if text.as_str().contains("+reviewed") && !text.as_str().contains("draft"))
    );
    let usage = db.usage_page(flint_storage::UsageScope::Session(&session), None, 10)?;
    assert_eq!(usage.len(), 7);
    assert_eq!(
        usage
            .iter()
            .filter(|u| u.usage.role == ModelRole::Planner && u.usage.model == "planner")
            .count(),
        3
    );
    assert_eq!(
        usage
            .iter()
            .filter(|u| u.usage.role == ModelRole::Executor && u.usage.model == "chosen")
            .count(),
        4
    );
    Ok(())
}

#[test]
fn delegation_keeps_warm_prefixes_and_limits_cold_replays() -> Test {
    for cached in [Some(8000), Some(100), Some(0), None] {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        fs::write(root.join("AGENTS.md"), "stable rules")?;
        fs::write(root.join("scan.txt"), "p".repeat(32 * 1024))?;
        fs::write(root.join("data.txt"), "c".repeat(30 * 1024))?;
        let store = temp.path().join("store");
        let server = LocalHistoryServer::desktop(&store)?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let session = workspace(&mut client, &root, &listener)?;
        client.command(&model("p", "planner", true))?;
        client.command(&route(Some(reference("p", "planner"))))?;
        let worker = thread::spawn(move || {
            let delegate = |task| calls(&[("delegate_task", task)]);
            let scan = |path| calls(&[("read_file", json!({"path":path}))]);
            let mut usage = json!({"prompt_tokens":8100,"completion_tokens":4});
            if let Some(tokens) = cached {
                usage["prompt_tokens_details"] = json!({"cached_tokens":tokens});
            }
            let response = format!(
                "data: {}\n\ndata: [DONE]\n\n",
                json!({"choices":[{"delta":{"content":"short report"},"finish_reason":"stop"}],"usage":usage})
            );
            let first = respond(&listener, &scan("scan.txt"));
            let plan = respond(
                &listener,
                &delegate(json!({"description":"inspect","paths":["data.txt"]})),
            );
            let start = respond(&listener, &scan("data.txt"));
            let child = respond(&listener, response.as_bytes());
            let review = respond(
                &listener,
                &delegate(
                    json!({"description":"recheck","paths":["data.txt"],"retry_of":"step-1"}),
                ),
            );
            let retry = respond(&listener, &full_body());
            let next = respond(
                &listener,
                &delegate(json!({"description":"independent","paths":["scan.txt"]})),
            );
            let other = respond(&listener, &full_body());
            let last = respond(&listener, &full_body());
            let messages = |body: &Value| body["messages"].to_string();
            eprintln!(
                "cache={cached:?} planner review bytes={} retry bytes={}",
                messages(&review).len(),
                messages(&retry).len()
            );
            assert!(messages(&review).len() < 4096);
            assert!(messages(&plan).contains("Output stored"));
            assert!(messages(&child).contains(&"c".repeat(30 * 1024)));
            let prefix = |a: &Value, b: &Value| {
                assert_eq!(a["tools"], b["tools"]);
                assert!(
                    b["messages"]
                        .as_array()
                        .expect("next messages")
                        .starts_with(a["messages"].as_array().expect("previous messages"))
                );
            };
            prefix(&first, &plan);
            prefix(&plan, &review);
            prefix(&review, &next);
            prefix(&next, &last);
            prefix(&start, &retry);
            assert!(messages(&retry).contains("short report"));
            assert!(messages(&retry).contains("recheck"));
            if cached == Some(8000) {
                prefix(&child, &retry);
            } else {
                assert!(messages(&retry).contains("Output stored"));
                assert!(messages(&retry).len() < 4096);
            }
            assert_eq!(start["tools"], other["tools"]);
            assert_eq!(start["messages"][0], other["messages"][0]);
            assert!(!messages(&other).contains("recheck"));
            assert!(!messages(&other).contains("data.txt"));
            assert!(!messages(&last).contains(&"c".repeat(64)));
            assert_eq!(first["max_tokens"], 4096);
            assert_eq!(last["max_tokens"], first["max_tokens"]);
            for body in [&first, &start] {
                let tools = body["tools"].as_array().expect("tools");
                assert!(
                    tools
                        .iter()
                        .map(|t| t["function"]["name"].as_str().expect("tool name"))
                        .is_sorted()
                );
                assert!(body.get("prompt_cache_key").is_none());
            }
        });
        client.command(&orchestrate(&session, "job", "plan"))?;
        let mut cursor = SessionCursor {
            session_id: session.clone(),
            after: None,
        };
        workflow(&mut client, &mut cursor, completed)?;
        worker.join().expect("provider");
        drop(client);
        server.shutdown()?;
        let db = rusqlite::Connection::open(store.join("history.sqlite3"))?;
        let changes: Vec<String> = db
            .prepare("SELECT changes FROM desktop_prompt_prefixes ORDER BY sequence")?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        assert_eq!(changes.len(), 9);
        assert_eq!(changes.iter().filter(|s| *s == "initial").count(), 2);
        assert_eq!(changes.iter().filter(|s| *s == "unchanged").count(), 7);
        let history = flint_storage::History::read_only(&store)?;
        let rows = history.usage_page(flint_storage::UsageScope::Session(&session), None, 10)?;
        let reported = &rows
            .iter()
            .find(|u| u.usage.input_tokens == Some(8100))
            .expect("child usage")
            .usage;
        assert_eq!(reported.cache_read_tokens, cached);
        assert_eq!(reported.uncached_tokens, cached.map(|n| 8100 - n));
        assert_eq!(
            reported
                .cost
                .as_ref()
                .expect("quote")
                .display_cost
                .is_some(),
            cached.is_some()
        );
    }
    Ok(())
}

#[test]
fn mixed_routes_keep_anthropic_results_and_cache_accounting_on_the_child() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    fs::write(root.join("data.txt"), "私".repeat(4000))?;
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let mut provider = configure(
        format!("http://{}/v1", listener.local_addr()?),
        Some(credential()),
    );
    if let Command::SaveProvider { provider, .. } = &mut provider {
        provider.id = "child".into();
        provider.name = "child".into();
        provider.format = ByokFormat::Anthropic;
    }
    client.command(&provider)?;
    let mut command = model("child", "worker", true);
    if let Command::SaveModel { model } = &mut command {
        model.cache_read_price = Some("0.2".into());
        model.cache_write_price = Some("2.5".into());
    }
    client.command(&command)?;
    client.command(&Command::SelectModel {
        session_id: session.clone(),
        model: Some(reference("child", "worker")),
    })?;
    client.command(&route(Some(reference("p", "local"))))?;
    let worker = thread::spawn(move || {
        let delegate = |args| calls(&[("delegate_task", args)]);
        let done = stream(vec![
            json!({"type":"message_start","message":{"usage":{"input_tokens":4000,"cache_read_input_tokens":20,"cache_creation_input_tokens":100}}}),
            json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"brief"}}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":10}}),
            json!({"type":"message_stop"}),
        ]);
        respond(
            &listener,
            &delegate(json!({"description":"read", "paths":["data.txt"]})),
        );
        let child = respond(
            &listener,
            &stream(vec![
                json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"read","name":"read_file","input":{"path":"data.txt"}}}),
                json!({"type":"content_block_stop","index":0}),
                json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
                json!({"type":"message_stop"}),
            ]),
        );
        let expanded = respond(&listener, &done);
        let review = respond(
            &listener,
            &delegate(json!({"description":"recheck", "paths":["data.txt"], "retry_of":"step-1"})),
        );
        let retry = respond(&listener, &done);
        let final_request = respond(&listener, &full_body());
        assert_eq!(child["model"], "worker");
        assert_eq!(child["system"], retry["system"]);
        assert_eq!(child["tools"], retry["tools"]);
        assert_eq!(child["messages"][0], retry["messages"][0]);
        assert!(child["system"].is_string());
        assert!(
            expanded["messages"][2]["content"][0]["content"]
                .as_str()
                .expect("expanded")
                .len()
                == 12000
        );
        let result = &retry["messages"][2]["content"][0];
        assert_eq!(result["tool_use_id"], "read");
        assert_eq!(result["is_error"], false);
        assert!(
            result["content"]
                .as_str()
                .expect("summary")
                .contains("Output stored")
        );
        assert_eq!(retry["messages"][3]["role"], "assistant");
        assert_eq!(retry["messages"][4]["role"], "user");
        for message in [review, final_request] {
            assert_eq!(message["model"], "local");
            assert!(!message.to_string().contains('私'));
        }
    });
    client.command(&orchestrate(&session, "mixed", "verify"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    workflow(&mut client, &mut cursor, completed)?;
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    let history = flint_storage::History::read_only(&store)?;
    let rows = history.usage_page(flint_storage::UsageScope::Session(&session), None, 10)?;
    assert_eq!(rows.len(), 6);
    let reported: Vec<_> = rows
        .iter()
        .map(|row| &row.usage)
        .filter(|u| u.provider == "child" && u.output_tokens.is_some())
        .collect();
    assert_eq!(reported.len(), 2);
    for usage in reported {
        assert_eq!(usage.input_tokens, Some(4120));
        assert_eq!(usage.cache_read_tokens, Some(20));
        assert_eq!(usage.cache_write_tokens, Some(100));
        assert_eq!(usage.uncached_tokens, Some(4000));
        assert_eq!(
            usage.cost.as_ref().expect("cost").display_cost.as_deref(),
            Some("0.01036750")
        );
    }
    Ok(())
}

#[test]
fn prompt_prefix_audit_survives_restart_and_distinguishes_rule_changes() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        for _ in 0..4 {
            respond(&listener, &full_body());
        }
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    fs::write(root.join("AGENTS.md"), "first rules")?;
    client.command(&send(&session, "one", "first prompt"))?;
    workflow(&mut client, &mut cursor, completed)?;
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    client.command(&send(&session, "two", "second prompt"))?;
    workflow(&mut client, &mut cursor, completed)?;
    fs::write(root.join("AGENTS.md"), "new rules")?;
    client.command(&send(&session, "three", "third prompt"))?;
    workflow(&mut client, &mut cursor, completed)?;
    client.command(&model("p", "second", true))?;
    client.command(&Command::SelectModel {
        session_id: session.clone(),
        model: Some(reference("p", "second")),
    })?;
    client.command(&send(&session, "four", "fourth prompt"))?;
    workflow(&mut client, &mut cursor, completed)?;
    worker.join().expect("provider");
    let Reply::UsagePage {
        records,
        next_before_sequence,
        ..
    } = client.command(&Command::ReadUsage {
        session_id: session.clone(),
        before_sequence: None,
        limit: 4,
    })?
    else {
        panic!("usage page")
    };
    assert!(next_before_sequence.is_none());
    assert_eq!(records.len(), 4);
    assert_eq!(records[0].usage.model, "second");
    assert_eq!(records[3].usage.model, "local");
    for (record, reason) in records
        .iter()
        .zip(["route", "rules", "unchanged", "initial"])
    {
        assert_eq!(record.prefix_changes.as_deref(), Some(reason));
        assert_eq!(record.usage.input_tokens, Some(12));
        assert_eq!(
            record.usage.cost.as_ref().expect("pricing").multiplier,
            "1.25"
        );
    }
    drop(client);
    server.shutdown()?;
    let db = rusqlite::Connection::open(store.join("history.sqlite3"))?;
    let reasons: Vec<String> = db
        .prepare("SELECT changes FROM desktop_prompt_prefixes ORDER BY sequence")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    assert_eq!(reasons, ["initial", "unchanged", "rules", "route"]);
    let history = flint_storage::History::read_only(&store)?;
    let scope = flint_storage::UsageScope::Session(&session);
    let page = history.usage_page(scope, None, 2)?;
    assert_eq!(page.len(), 2);
    assert_eq!(page[0].prefix_changes.as_deref(), Some("route"));
    assert_eq!(page[1].prefix_changes.as_deref(), Some("rules"));
    let older = history.usage_page(scope, Some(page[1].sequence), 2)?;
    assert_eq!(older.len(), 2);
    assert_eq!(older[0].prefix_changes.as_deref(), Some("unchanged"));
    assert_eq!(older[1].prefix_changes.as_deref(), Some("initial"));
    assert!(older[0].sequence < page[1].sequence);
    assert!(
        history
            .usage_page(scope, Some(older[1].sequence), 2)?
            .is_empty()
    );
    Ok(())
}

#[test]
fn planner_cost_is_reserved_before_a_cold_child_can_be_dispatched() -> Test {
    // Both calls fit individually. At full input price or with missing usage,
    // admitting the child would exceed the shared turn limit.
    for reported in [true, false] {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        let store = temp.path().join("store");
        let server = LocalHistoryServer::desktop(&store)?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let session = workspace(&mut client, &root, &listener)?;
        for name in ["planner", "local"] {
            let mut command = model("p", name, true);
            if let Command::SaveModel { model } = &mut command {
                model.output_price = Some("6500".into());
            }
            client.command(&command)?;
        }
        client.command(&route(Some(reference("p", "planner"))))?;
        let worker = thread::spawn(move || {
            let mut events = Vec::new();
            if reported {
                events = stream(vec![json!({"choices":[],"usage":{"prompt_tokens":100,
                    "prompt_tokens_details":{"cached_tokens":0},"completion_tokens":3900}})]);
            }
            events.extend(calls(&[(
                "delegate_task",
                json!({"description":"review","paths":["x"]}),
            )]));
            let first = respond(&listener, &events);
            assert_eq!(first["model"], "planner");
            listener
        });
        client.command(&orchestrate(&session, "budget", "review"))?;
        let mut cursor = SessionCursor {
            session_id: session.clone(),
            after: None,
        };
        let mut reason = None;
        workflow(&mut client, &mut cursor, |event| {
            if let Payload::Error { code, .. } = &event {
                reason = Some(code.clone());
            }
            matches!(
                event,
                Payload::TaskStateChanged {
                    state: TaskState::BudgetExceeded
                }
            )
        })?;
        assert_eq!(reason.as_deref(), Some("turn_budget_exceeded"));
        let listener = worker.join().expect("provider");
        listener.set_nonblocking(true)?;
        assert!(matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
        drop(client);
        server.shutdown()?;
        let history = flint_storage::History::read_only(&store)?;
        let rows = history.usage_page(flint_storage::UsageScope::Session(&session), None, 10)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0]
                .usage
                .cost
                .as_ref()
                .expect("quote")
                .display_cost
                .is_some(),
            reported
        );
        let events = history.events_after(&session, 0, 100)?;
        assert!(matches!(
            events.last().expect("terminal event").payload,
            Payload::TaskStateChanged {
                state: TaskState::BudgetExceeded
            }
        ));
    }
    Ok(())
}

#[test]
fn completed_write_must_still_match_at_verification() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        respond(
            &listener,
            &calls(&[("create_file", json!({"path":"source.txt","text":"first"}))]),
        );
        let (mut socket, _) = listener.accept().expect("after tool");
        let _body = read_request(&mut socket);
        fs::write(root.join("source.txt"), "external change").expect("concurrent edit");
        reply_sse(&mut socket, &full_body());
    });
    client.command(&send(&session, "edit", "create"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let mut failed = false;
    workflow(&mut client, &mut cursor, |payload| {
        if let Payload::Error { code, .. } = &payload {
            failed |= code == "workspace_verification_failed";
        }
        matches!(
            payload,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    })?;
    assert!(failed);
    worker.join().expect("provider");
    assert!(
        client
            .command(&Command::Undo {
                session_id: session,
                turn_id: "edit".into()
            })
            .is_err()
    );
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn approval_mode_switch_restores_delete_approval_and_preserves_write_guards() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let target = root.join("inside.txt");
    let outside = temp.path().join("outside.txt");
    fs::write(&target, "original")?;
    fs::write(&outside, "protected")?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let select = |mode| Command::SelectMode {
        session_id: session.clone(),
        mode,
    };
    client.command(&select(AgentMode::FullAuto))?;
    let worker = thread::spawn(move || {
        let edit = (
            "write_file",
            json!({"path":"inside.txt","content":"updated","overwrite":true}),
        );
        #[cfg(windows)]
        let actions = [
            edit,
            (
                "run_workspace_command",
                json!({"program":"where","args":["/?"],"max_output_bytes":128}),
            ),
        ];
        #[cfg(not(windows))]
        let actions = [edit];
        respond(&listener, &calls(&actions));
        let result = respond(&listener, &full_body());
        #[cfg(windows)]
        assert!(result["messages"].to_string().contains("exit_code=0"));
        assert!(result["messages"].to_string().contains("inside.txt"));
        for path in ["../outside.txt", "inside.txt"] {
            respond(&listener, &calls(&[("delete_file", json!({"path":path}))]));
            respond(&listener, &full_body());
        }
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    client.command(&send(&session, "auto", "修改项目内文件"))?;
    let mut checkpoint = false;
    workflow(&mut client, &mut cursor, |event| {
        assert!(!matches!(event, Payload::ApprovalRequested { .. }));
        checkpoint |= matches!(event, Payload::CheckpointSaved { .. });
        completed(event)
    })?;
    assert!(checkpoint);
    assert_eq!(fs::read_to_string(&target)?, "updated");
    client.command(&Command::Undo {
        session_id: session.clone(),
        turn_id: "auto".into(),
    })?;
    assert_eq!(fs::read_to_string(&target)?, "original");

    client.command(&send(&session, "outside", "检查目录边界"))?;
    let failed = |event| {
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    };
    workflow(&mut client, &mut cursor, |event| {
        assert!(!matches!(
            event,
            Payload::ApprovalRequested { .. } | Payload::CheckpointSaved { .. }
        ));
        failed(event)
    })?;
    assert_eq!(fs::read_to_string(&outside)?, "protected");

    client.command(&select(AgentMode::SandboxAuto))?;
    client.command(&send(&session, "supervised", "删除项目内文件"))?;
    let mut ticket = None;
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::ApprovalRequested {
            request_id,
            operation,
            target,
            ..
        } = event
        {
            assert_eq!(operation, "delete_file");
            assert!(target.ends_with("inside.txt"));
            ticket = Some(request_id);
        }
        ticket.is_some()
    })?;
    assert!(matches!(
        client.command(&select(AgentMode::FullAuto)),
        Err(LocalIpcError::Backend(BackendError::Rejected { reason }))
            if reason == "请先结束此会话的当前任务或审批"
    ));
    #[cfg(windows)]
    assert!(matches!(
        client.command(&Command::ApplyUpdate {
            version: "1.0.0".into(),
            desktop_pid: std::process::id(),
        })?,
        Reply::ShutdownBusy { active_tasks: 1 }
    ));
    let Reply::Sessions { sessions, .. } = client.command(&Command::Sessions {
        before: None,
        archived: None,
    })?
    else {
        panic!("catalog")
    };
    assert_eq!(sessions[0].mode, Some(AgentMode::SandboxAuto));
    assert_eq!(fs::read_to_string(&target)?, "original");
    client.command(&super::follow_up::queue(
        &session,
        "do not continue after denial",
    ))?;
    client.command(&Command::Control {
        session_id: session.clone(),
        command: BackendControl::Reply {
            task_id: "supervised".into(),
            request_id: ticket.expect("delete approval"),
            approved: false,
        },
    })?;
    workflow(&mut client, &mut cursor, failed)?;
    let snapshot = super::follow_up::snapshot(&mut client, &session)?;
    assert!(snapshot.entries.is_empty());
    assert!(
        snapshot
            .aborted_reason
            .as_deref()
            .is_some_and(|s| s.contains("拒绝"))
    );
    worker.join().expect("mock provider");
    assert_eq!(fs::read_to_string(&target)?, "original");
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn deletion_requires_one_shot_reply_and_binary_restore_is_exact() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let target = root.join("文件.bin");
    let bytes = [0, 255, 0, 224].repeat(2000);
    fs::write(&target, &bytes)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        for _ in 0..2 {
            respond(
                &listener,
                &calls(&[("delete_file", json!({"path":"文件.bin"}))]),
            );
            respond(&listener, &full_body());
        }
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    for (turn, approved) in [("reject", false), ("allow", true)] {
        client.command(&send(&session, turn, "删除"))?;
        let mut ticket = None;
        workflow(&mut client, &mut cursor, |payload| {
            if let Payload::ApprovalRequested {
                request_id,
                operation,
                target,
                ..
            } = payload
            {
                assert_eq!(operation, "delete_file");
                assert!(target.ends_with("文件.bin"));
                ticket = Some(request_id);
                return true;
            }
            false
        })?;
        assert!(target.exists());
        let reply = Command::Control {
            session_id: session.clone(),
            command: BackendControl::Reply {
                task_id: turn.into(),
                request_id: ticket.expect("ticket"),
                approved,
            },
        };
        client.command(&reply)?;
        assert!(client.command(&reply).is_err());
        let expected = if approved {
            TaskState::Completed
        } else {
            TaskState::Failed
        };
        until(
            &mut client,
            &mut cursor,
            |payload| matches!(payload,Payload::TaskStateChanged{state} if state==expected),
        )?;
        assert_eq!(target.exists(), !approved);
    }
    worker.join().expect("provider");
    client.command(&Command::Undo {
        session_id: session,
        turn_id: "allow".into(),
    })?;
    assert_eq!(fs::read(&target)?, bytes);
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn patch_mismatch_reaches_model_and_corrected_hunks_undo_byte_for_byte() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("工程");
    fs::create_dir(&root)?;
    let path = root.join("段落.txt");
    let original = "开头\r\n保留\n中间\r\n原文\n结尾";
    fs::write(&path, original)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        let patch = |old: &str| {
            let diff = format!(
                "@@ -1 +1,2 @@\r\n-开头\r\n+首\r\n+新增\r\n@@ -3,2 +4,2 @@\r\n 中间\r\n-{old}\r\n+改写\r\n"
            );
            calls(&[("apply_patch", json!({"path":"段落.txt","patch":diff}))])
        };
        respond(&listener, &patch("过期"));
        let retry = respond(&listener, &patch("原文"));
        respond(&listener, &full_body());
        let last = retry["messages"]
            .as_array()
            .expect("messages")
            .last()
            .expect("result");
        assert_eq!(last["role"], "tool");
        let message = last["content"].as_str().expect("patch failure");
        for detail in [
            "hunk #2",
            "target line 4",
            "expected first line \"中间\"",
            "target lines 2-5",
        ] {
            assert!(message.contains(detail), "{message}");
        }
        assert!(!message.contains("原文"));
    });
    client.command(&send(&session, "edit", "修改段落"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let mut results = Vec::new();
    let mut snapshots = 0;
    workflow(&mut client, &mut cursor, |payload| {
        match &payload {
            Payload::ToolCompleted { success, .. } => results.push(*success),
            Payload::CheckpointSaved { .. } => snapshots += 1,
            _ => {}
        }
        completed(payload)
    })?;
    worker.join().expect("provider");
    assert_eq!(results, [false, true]);
    assert_eq!(snapshots, 1);
    assert_eq!(
        fs::read(&path)?,
        "首\r\n新增\r\n保留\n中间\r\n改写\n结尾".as_bytes()
    );
    client.command(&Command::Undo {
        session_id: session,
        turn_id: "edit".into(),
    })?;
    assert_eq!(fs::read(path)?, original.as_bytes());
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn turn_diff_and_undo_survive_restart_and_refuse_external_changes() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("工程");
    fs::create_dir(&root)?;
    let source = root.join("甲.txt");
    let original = format!("开始\r\n{}", "数据\r\n".repeat(900));
    fs::write(&source, &original)?;
    let created = root.join("新.txt");
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        respond(
            &listener,
            &calls(&[
                (
                    "apply_patch",
                    json!({"path":"甲.txt","patch":"@@ -1,1 +1,1 @@\n-开始\n+中间\n"}),
                ),
                (
                    "apply_patch",
                    json!({"path":"甲.txt","patch":"@@ -1,1 +1,1 @@\n-中间\n+结束\n"}),
                ),
                (
                    "create_file",
                    json!({"path":"新.txt","text":"内容".repeat(3000)}),
                ),
            ]),
        );
        respond(&listener, &full_body());
    });
    client.command(&send(&session, "edit", "修改"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    workflow(&mut client, &mut cursor, completed)?;
    worker.join().expect("provider");
    assert_eq!(
        fs::read_to_string(&source)?,
        original.replace("开始", "结束")
    );
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let changes = Command::Changes {
        session_id: session.clone(),
        before: None,
    };
    let Reply::Changes {
        files,
        next_before,
        worktrees,
    } = client.command(&changes)?
    else {
        panic!("changes")
    };
    assert!(worktrees.is_some_and(|trees| trees.is_empty()));
    assert!(next_before.is_none());
    assert_eq!(files.len(), 2);
    for change in files {
        assert!(!change.undone);
        assert_eq!(change.turn_id, "edit");
        let Reply::ArtifactPage { text, next_offset } =
            client.command(&read(&session, "edit", &change.diff.call_id, 0))?
        else {
            panic!("diff")
        };
        if change.path == "甲.txt" {
            assert!(text.contains("-开始\r\n+结束\r\n"));
            assert!(!text.contains("中间"));
        } else {
            assert_eq!(change.path, "新.txt");
            assert!(text.contains("--- /dev/null"));
            assert!(next_offset.is_some());
        }
    }
    let undo = Command::Undo {
        session_id: session.clone(),
        turn_id: "edit".into(),
    };
    fs::write(&source, "外部更改")?;
    assert!(client.command(&undo).is_err());
    assert_eq!(fs::read_to_string(&source)?, "外部更改");
    assert!(created.exists());
    fs::write(&source, original.replace("开始", "结束"))?;
    client.command(&undo)?;
    assert_eq!(fs::read(&source)?, original.as_bytes());
    assert!(!created.exists());
    fs::write(&created, "用户新增")?;
    client.command(&undo)?;
    assert_eq!(fs::read_to_string(&created)?, "用户新增");
    let Reply::Changes { files, .. } = client.command(&changes)? else {
        panic!("changes")
    };
    assert_eq!(files.len(), 2);
    assert!(files.iter().all(|f| f.undone && f.can_redo == Some(true)));
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn undo_and_redo_round_trip_restores_and_reapplies_changes_safely() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("工程");
    fs::create_dir(&root)?;
    let source = root.join("甲.txt");
    let original = "开始\r\n保留\r\n";
    let updated = "结束\r\n保留\r\n";
    let large_created = "内容".repeat(3000);
    fs::write(&source, original)?;
    let created = root.join("新.txt");
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let created_payload = large_created.clone();
    let worker = thread::spawn(move || {
        respond(
            &listener,
            &calls(&[
                (
                    "apply_patch",
                    json!({"path":"甲.txt","patch":"@@ -1,1 +1,1 @@\n-开始\n+结束\n"}),
                ),
                (
                    "create_file",
                    json!({"path":"新.txt","text":created_payload}),
                ),
            ]),
        );
        respond(&listener, &full_body());
    });
    client.command(&send(&session, "edit", "修改"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    workflow(&mut client, &mut cursor, completed)?;
    worker.join().expect("provider");
    assert_eq!(fs::read_to_string(&source)?, updated);
    assert_eq!(fs::read_to_string(&created)?, large_created);

    let changes = Command::Changes {
        session_id: session.clone(),
        before: None,
    };
    let undo = Command::Undo {
        session_id: session.clone(),
        turn_id: "edit".into(),
    };
    let redo = Command::Redo {
        session_id: session.clone(),
        turn_id: "edit".into(),
    };

    // Cannot redo before an undo.
    assert!(client.command(&redo).is_err());

    // First undo restores modified file and removes created file, exposing can_redo.
    client.command(&undo)?;
    assert_eq!(fs::read_to_string(&source)?, original);
    assert!(!created.exists());
    let Reply::Changes { files, .. } = client.command(&changes)? else {
        panic!("changes")
    };
    assert_eq!(files.len(), 2);
    assert!(files.iter().all(|f| f.undone && f.can_redo == Some(true)));

    // Redo must fail closed if the user edited a file after undo.
    fs::write(&source, "用户手工改写\r\n")?;
    assert!(client.command(&redo).is_err());
    assert_eq!(fs::read_to_string(&source)?, "用户手工改写\r\n");
    assert!(!created.exists());

    // Restoring exact post-undo bytes lets redo succeed cleanly across daemon restart.
    fs::write(&source, original)?;
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    client.command(&redo)?;
    assert_eq!(fs::read_to_string(&source)?, updated);
    assert_eq!(fs::read_to_string(&created)?, large_created);
    let Reply::Changes { files, .. } = client.command(&changes)? else {
        panic!("changes")
    };
    assert_eq!(files.len(), 2);
    assert!(files.iter().all(|f| !f.undone && f.can_redo.is_none()));

    // A second undo -> redo cycle proves desktop_changes.expected was refreshed.
    client.command(&undo)?;
    assert_eq!(fs::read_to_string(&source)?, original);
    assert!(!created.exists());
    client.command(&redo)?;
    assert_eq!(fs::read_to_string(&source)?, updated);
    assert_eq!(fs::read_to_string(&created)?, large_created);

    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn legacy_ask_reads_workspace_but_never_writes_and_pages_utf8_by_owner() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("工作区");
    fs::create_dir(&root)?;
    let original = "新内容\n".repeat(4000);
    fs::write(root.join("测试.txt"), &original)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&Command::SelectMode {
        session_id: session.clone(),
        mode: AgentMode::Ask,
    })?;
    assert!(
        client
            .command(&Command::SelectMode {
                session_id: session.clone(),
                mode: AgentMode::SandboxAuto
            })
            .is_err()
    );
    let worker = thread::spawn(move || {
        let first = respond(
            &listener,
            &calls(&[
                ("read_file", json!({"path":"测试.txt","max_bytes":60000})),
                ("create_file", json!({"path":"禁止.txt","text":"bad"})),
            ]),
        );
        let tools = first["tools"].as_array().expect("workspace tools");
        assert!(tools.iter().any(|t| t["function"]["name"] == "read_file"));
        for name in ["read_lines", "list_dir", "git_read"] {
            assert!(tools.iter().any(|t| t["function"]["name"] == name));
        }
        assert!(tools.iter().all(|t| t["function"]["name"] != "create_file"));
        let next = respond(&listener, &full_body());
        let messages = next["messages"].as_array().expect("messages");
        assert!(
            messages.last().expect("denied")["content"]
                .as_str()
                .expect("error")
                .starts_with("Error:")
        );
    });
    client.command(&send(&session, "read", "检查"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    workflow(&mut client, &mut cursor, completed)?;
    worker.join().expect("mock provider");
    assert!(!root.join("禁止.txt").exists());
    let mut output = String::new();
    let mut pages = 0;
    loop {
        let Reply::ArtifactPage { text, next_offset } =
            client.command(&read(&session, "read", "tool-1", output.len() as u32))?
        else {
            panic!("artifact")
        };
        pages += 1;
        assert!(!text.is_empty());
        output.push_str(&text);
        let Some(next) = next_offset else { break };
        assert_eq!(next as usize, output.len());
    }
    assert!(pages > 1);
    assert_eq!(output, original);
    let Reply::Created { session: other } =
        client.command(&Command::Create { workspace_id: None })?
    else {
        panic!("second chat")
    };
    for bad in [
        read(&session, "read", "tool-1", 1),
        read(&session, "read", "tool-1", u32::MAX),
        read(&other.session_id, "read", "tool-1", 0),
        read(&session, "other", "tool-1", 0),
    ] {
        assert!(client.command(&bad).is_err());
    }
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn approved_plan_executes_only_the_disclosed_file() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("工程");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&Command::SelectMode {
        session_id: session.clone(),
        mode: AgentMode::Plan,
    })?;
    let worker = thread::spawn(move || {
        respond(
            &listener,
            &calls(&[(
                "propose_plan",
                json!({"steps":[{"description":"创建文件","paths":["允许.txt"]}]}),
            )]),
        );
        respond(
            &listener,
            &calls(&[
                ("create_file", json!({"path":"允许.txt","text":"approved"})),
                ("create_file", json!({"path":"其他.txt","text":"blocked"})),
            ]),
        );
        respond(&listener, &full_body());
    });
    client.command(&send(&session, "plan", "创建"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let mut approval = None;
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::ApprovalRequested {
            operation,
            request_id,
            arguments,
            ..
        } = event
        {
            assert_eq!(operation, "approve_plan");
            assert!(arguments[0].contains("允许.txt"));
            approval = Some(request_id);
            return true;
        }
        false
    })?;
    assert!(!root.join("允许.txt").exists());
    let reply = Command::Control {
        session_id: session.clone(),
        command: BackendControl::Reply {
            task_id: "plan".into(),
            request_id: approval.expect("approval"),
            approved: true,
        },
    };
    client.command(&reply)?;
    assert!(client.command(&reply).is_err());
    workflow(&mut client, &mut cursor, |event| {
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    })?;
    worker.join().expect("mock provider");
    assert_eq!(fs::read_to_string(root.join("允许.txt"))?, "approved");
    assert!(!root.join("其他.txt").exists());
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn l1_inspection_is_sorted_bounded_and_approval_free_in_ask_and_auto() -> Test {
    for ask in [true, false] {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("项目");
        worktree::fixture(&root)?;
        worktree::git(&root, &["branch", "before"])?;
        fs::create_dir(root.join("files"))?;
        for n in 0..101 {
            fs::write(root.join(format!("files/{n:03}")), "row\n")?;
        }
        let source: String = (0..201).map(|n| format!("fn item{n}() {{}}\r\n")).collect();
        fs::write(root.join("大纲.rs"), &source)?;
        worktree::git(&root, &["add", "--", "files", "大纲.rs"])?;
        worktree::git(&root, &["commit", "--no-gpg-sign", "-qm", "fixture"])?;
        let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let session = workspace(&mut client, &root, &listener)?;
        if ask {
            client.command(&Command::SelectMode {
                session_id: session.clone(),
                mode: AgentMode::Ask,
            })?;
        }
        let worker = thread::spawn(move || {
            let first = respond(
                &listener,
                &calls(&[
                    ("symbol_outline", json!({"path":"大纲.rs"})),
                    ("git_diff_stat", json!({"base":"before","path":"files"})),
                    ("symbol_outline", json!({"path":"大纲.rs","max_symbols":1})),
                    ("git_diff_stat", json!({"base":"-e"})),
                    ("symbol_outline", json!({"path":"../outside.rs"})),
                    ("git_diff_stat", json!({"staged":true,"extra":true})),
                ]),
            );
            let next = respond(&listener, &full_body());
            assert!(has_tool(&first, "symbol_outline") && has_tool(&first, "git_diff_stat"));
            assert_eq!(has_tool(&first, "create_file"), !ask);
            let names = first["tools"]
                .as_array()
                .expect("definitions")
                .iter()
                .map(|t| t["function"]["name"].as_str().expect("tool name"));
            assert!(names.is_sorted());
            assert_eq!(first["tools"], next["tools"]);
            let results: Vec<_> = next["messages"]
                .as_array()
                .expect("messages")
                .iter()
                .filter(|m| m["role"] == "tool")
                .map(|m| m["content"].as_str().expect("tool output"))
                .collect();
            assert_eq!(results.len(), 6);
            assert!(
                results[0]
                    .ends_with("200\tfn\titem199\t0\n[symbol_outline symbols=200 truncated=true]")
            );
            assert!(!results[0].contains("item200"));
            assert!(results[1].starts_with("--numstat\n1\t0\tfiles/000\n"));
            assert!(results[1].contains("\n--stat\n"));
            assert!(results[1].ends_with("[git_diff_stat staged=false truncated=true]"));
            assert!(!results[1].contains("files/100"));
            assert!(
                results[2].ends_with("1\tfn\titem0\t0\n[symbol_outline symbols=1 truncated=true]")
            );
            assert!(results[3..].iter().all(|s| s.starts_with("Error:")));
        });
        client.command(&send(&session, "inspect", "列出大纲与改动"))?;
        let mut cursor = SessionCursor {
            session_id: session,
            after: None,
        };
        let mut outcomes = Vec::new();
        let mut names = Vec::new();
        let mut isolated = false;
        workflow(&mut client, &mut cursor, |event| {
            match &event {
                Payload::ToolStarted { tool, .. } => names.push(tool.to_owned()),
                Payload::ToolCompleted { success, .. } => outcomes.push(*success),
                Payload::ApprovalRequested { .. } | Payload::CheckpointSaved { .. } => {
                    panic!("unexpected approval or snapshot")
                }
                Payload::WorktreeUpdated { .. } => isolated = true,
                _ => {}
            }
            completed(event)
        })?;
        worker.join().expect("provider");
        assert_eq!(names, ["symbol_outline", "git_diff_stat"].repeat(3));
        assert_eq!(outcomes, [true, true, true, false, false, false]);
        assert_eq!(isolated, !ask);
        assert_eq!(fs::read_to_string(root.join("大纲.rs"))?, source);
        drop(client);
        server.shutdown()?;
    }
    Ok(())
}
