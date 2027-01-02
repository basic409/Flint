use super::*;
use flint_storage::{History, StoredBytes, UsageScope};
use std::sync::mpsc;

const WARNING: &str = "Repeated tool call without progress";

fn failed(event: &Payload) -> bool {
    matches!(
        event,
        Payload::TaskStateChanged {
            state: TaskState::Failed
        }
    )
}

fn simulate(
    format: ByokFormat,
    terminal: TaskState,
    serve: impl FnOnce(TcpListener) + Send + 'static,
) -> Result<(tempfile::TempDir, String), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let mut config = configure(
        format!("http://{}/v1", listener.local_addr()?),
        Some(credential()),
    );
    if let Command::SaveProvider { provider, .. } = &mut config {
        provider.format = format;
    }
    client.command(&config)?;
    // Keep the port alive until terminal publication. A replay after a broken
    // connection can otherwise produce the very same transport diagnostic.
    let probe = listener.try_clone()?;
    let (finish, finished) = mpsc::sync_channel::<()>(1);
    let worker = thread::spawn(move || {
        serve(listener);
        probe.set_nonblocking(true).expect("probe");
        loop {
            assert!(
                matches!(probe.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
                "unexpected additional model request"
            );
            if !matches!(
                finished.recv_timeout(Duration::from_millis(10)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                break;
            }
        }
    });
    client.command(&send(&session, "recover", "check"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    workflow(
        &mut client,
        &mut cursor,
        |event| matches!(event, Payload::TaskStateChanged { state } if state == terminal),
    )?;
    drop(finish);
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    Ok((temp, session))
}

fn status(listener: &TcpListener, code: u16) -> Vec<u8> {
    let (mut socket, _) = listener.accept().expect("request");
    let request = read_request(&mut socket);
    write!(
        socket,
        "HTTP/1.1 {code} Test\r\nConnection: close\r\n\r\nprivate body"
    )
    .expect("response");
    request
}

#[test]
fn all_protocols_share_one_budget_for_gateway_failure_and_early_eof() -> Test {
    for (format, answer) in [
        (ByokFormat::OpenAiCompatible, full_body()),
        (
            ByokFormat::OpenAiResponses,
            stream(vec![
                json!({"type":"response.output_text.delta","delta":"你好"}),
                json!({"type":"response.completed","response":{"status":"completed"}}),
            ]),
        ),
        (
            ByokFormat::Anthropic,
            stream(vec![
                json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"你好"}}),
                json!({"type":"message_stop"}),
            ]),
        ),
        (
            ByokFormat::Gemini,
            stream(vec![
                json!({"candidates":[{"content":{"parts":[{"text":"你好"}]},"finishReason":"STOP"}]}),
            ]),
        ),
    ] {
        let (temp, session) = simulate(format, TaskState::Completed, move |listener| {
            let original = status(&listener, 502);
            for body in [b": keepalive\n\n".as_slice(), &answer] {
                let (mut socket, _) = listener.accept().expect("retry");
                assert_eq!(read_request(&mut socket), original);
                reply_sse(&mut socket, body);
            }
        })?;
        let db = History::read_only(&temp.path().join("store"))?;
        assert_eq!(db.page(&session, None, 1)?[0].assistant_text, "你好");
        assert_eq!(
            db.usage_page(UsageScope::Session(&session), None, 10)?
                .len(),
            1
        );
        let events = db.events_after(&session, 0, 100)?;
        assert!(
            !events
                .iter()
                .any(|e| matches!(e.payload, Payload::Error { .. }))
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e.payload, Payload::TextDelta { .. }))
                .count(),
            1
        );
    }
    Ok(())
}

#[test]
fn repeated_failures_share_a_limit_and_permanent_errors_end_immediately() -> Test {
    for (kind, expected, can_retry) in [
        ("mixed", "HTTP 503", true),
        ("400", "HTTP 400", false),
        ("401", "HTTP 401", false),
        ("403", "HTTP 403", false),
        ("404", "HTTP 404", false),
        ("409", "HTTP 409", false),
        ("501", "HTTP 501", false),
        ("context", "上下文", false),
        ("partial", "未正常结束", true),
        ("usage", "未正常结束", true),
        ("mixed-usage", "暂时繁忙", true),
    ] {
        let (temp, session) = simulate(
            ByokFormat::OpenAiCompatible,
            TaskState::Failed,
            move |listener| {
                match kind {
                    "mixed" => {
                        let first = status(&listener, 502);
                        let (mut socket, _) = listener.accept().expect("second attempt");
                        assert_eq!(read_request(&mut socket), first);
                        drop(socket); // EOF before HTTP headers
                        assert_eq!(status(&listener, 503), first);
                    }
                    "context" => {
                        respond(
                            &listener,
                            &stream(vec![json!({"error":{
                                "type":"server_error","code":"context_length_exceeded","message":"private body","retryable":true
                            }})]),
                        );
                    }
                    "partial" => {
                        respond(
                            &listener,
                            &stream(vec![json!({"choices":[{"delta":{"content":"draft"}}]})]),
                        );
                    }
                    "usage" => {
                        respond(
                            &listener,
                            br#"data: {"choices":[],"usage":{"prompt_tokens":12}}"#,
                        );
                    }
                    "mixed-usage" => {
                        respond(
                            &listener,
                            &stream(vec![json!({
                                "usage":{"prompt_tokens":12},"error":{"type":"server_error"}
                            })]),
                        );
                    }
                    status_code => {
                        status(&listener, status_code.parse().expect("HTTP status"));
                    }
                }
            },
        )?;
        let db = History::read_only(&temp.path().join("store"))?;
        let events = db.events_after(&session, 0, 100)?;
        let errors: Vec<_> = events
            .iter()
            .filter_map(|e| match &e.payload {
                Payload::Error {
                    message, retryable, ..
                } => Some((message, *retryable)),
                _ => None,
            })
            .collect();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].0.contains(expected), "{kind}");
        assert_eq!(errors[0].1, can_retry);
        assert!(!errors[0].0.contains("private body"));
        assert!(db.page(&session, None, 1)?[0].assistant_text.is_empty());
        if matches!(kind, "usage" | "mixed-usage") {
            let ledger = db.usage_page(UsageScope::Session(&session), None, 10)?;
            assert_eq!(ledger[0].usage.input_tokens, Some(12));
        }
    }
    Ok(())
}

#[test]
fn retry_after_is_honored_without_readmitting_the_step() -> Test {
    let (temp, session) = simulate(
        ByokFormat::OpenAiCompatible,
        TaskState::Completed,
        |listener| {
            let (mut socket, _) = listener.accept().expect("initial");
            let request = read_request(&mut socket);
            let start = std::time::Instant::now();
            socket.write_all(b"HTTP/1.1 429 Limited\r\nRetry-After: 2\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").expect("limited");
            drop(socket);
            let (mut retry, _) = listener.accept().expect("retry");
            assert!(start.elapsed() >= Duration::from_secs(2));
            assert_eq!(read_request(&mut retry), request);
            reply_sse(&mut retry, &full_body());
        },
    )?;
    let db = History::read_only(&temp.path().join("store"))?;
    let ledger = db.usage_page(UsageScope::Session(&session), None, 10)?;
    assert_eq!(ledger.len(), 1);
    assert_eq!(ledger[0].usage.input_tokens, Some(12));
    Ok(())
}

#[test]
fn partial_tool_fragments_and_reasoning_close_the_replay_window() -> Test {
    for (format, body) in [
        (
            ByokFormat::OpenAiCompatible,
            json!({"choices":[{"delta":{"reasoning_content":"draft"}}]}),
        ),
        (
            ByokFormat::OpenAiCompatible,
            json!({"choices":[{"delta":{"tool_calls":[{
                "index":0,"id":"a","type":"function","function":{"name":"create_file","arguments":"{"}
            }]}}]}),
        ),
        (
            ByokFormat::OpenAiResponses,
            json!({"type":"response.output_item.added","output_index":0,
            "item":{"type":"function_call","call_id":"a","name":"create_file","arguments":""}}),
        ),
        (
            ByokFormat::Anthropic,
            json!({"type":"content_block_start","index":0,
            "content_block":{"type":"tool_use","id":"a","name":"create_file","input":{}}}),
        ),
        (
            ByokFormat::Gemini,
            json!({"candidates":[{"content":{"parts":[{
                "functionCall":{"name":"create_file","args":{"path":"never","text":"no"}}
            }]}}]}),
        ),
    ] {
        let (temp, session) = simulate(format, TaskState::Failed, move |listener| {
            respond(&listener, &stream(vec![body]));
        })?;
        let db = History::read_only(&temp.path().join("store"))?;
        let events = db.events_after(&session, 0, 100)?;
        assert!(events.iter().any(|e| matches!(&e.payload,
            Payload::Error {message, ..} if message.contains("未正常结束"))));
        assert!(!events.iter().any(|e| matches!(
            e.payload,
            Payload::ToolStarted { .. }
                | Payload::CheckpointSaved { .. }
                | Payload::ApprovalRequested { .. }
                | Payload::ThinkingDelta { .. }
        )));
        assert!(db.page(&session, None, 1)?[0].assistant_text.is_empty());
    }
    Ok(())
}

#[test]
fn interrupted_data_line_and_in_band_errors_are_not_replayed() -> Test {
    for truncated in [true, false] {
        simulate(
            ByokFormat::OpenAiCompatible,
            TaskState::Failed,
            move |listener| {
                if truncated {
                    let (mut socket, _) = listener.accept().expect("initial");
                    read_request(&mut socket);
                    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 500\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"partial").expect("partial");
                } else {
                    respond(
                        &listener,
                        &stream(vec![
                            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a"}]}}]}),
                            json!({"error":{"type":"server_error","retryable":true}}),
                        ]),
                    );
                }
            },
        )?;
    }
    Ok(())
}

#[test]
fn responses_protocol_rejects_permanent_and_unclassified_failures() -> Test {
    for body in [
        json!({"type":"error","code":"context_length_exceeded","retryable":true}),
        json!({"type":"response.failed","response":{"error":{"code":"server_error","type":"context_length_exceeded"}}}),
        json!({"type":"response.failed","response":{"error":{"code":"invalid_request_error"}}}),
        json!({"type":"response.failed","response":{"status":"failed"}}),
    ] {
        let (temp, session) = simulate(
            ByokFormat::OpenAiResponses,
            TaskState::Failed,
            move |listener| {
                respond(&listener, &stream(vec![body]));
            },
        )?;
        let db = History::read_only(&temp.path().join("store"))?;
        assert!(db.events_after(&session, 0, 100)?.iter().any(|e| matches!(
            e.payload,
            Payload::Error {
                retryable: false,
                ..
            }
        )));
    }
    Ok(())
}

#[test]
fn staged_draft_after_write_is_never_replayed_or_published_as_an_answer() -> Test {
    let (temp, session) = simulate(
        ByokFormat::OpenAiCompatible,
        TaskState::Failed,
        |listener| {
            respond(
                &listener,
                &calls(&[("create_file", json!({"path":"saved.txt","text":"once"}))]),
            );
            respond(
                &listener,
                &stream(vec![
                    json!({"choices":[{"delta":{"content":"unverified draft"}}]}),
                ]),
            );
        },
    )?;
    assert_eq!(fs::read(temp.path().join("project/saved.txt"))?, b"once");
    let db = History::read_only(&temp.path().join("store"))?;
    assert!(db.page(&session, None, 1)?[0].assistant_text.is_empty());
    assert_eq!(
        db.usage_page(UsageScope::Session(&session), None, 10)?
            .len(),
        2
    );
    let events = db.events_after(&session, 0, 100)?;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.payload, Payload::TextDelta { .. }))
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e.payload, Payload::CheckpointSaved { .. }))
            .count(),
        1
    );
    Ok(())
}

#[test]
fn recovery_before_output_preserves_a_completed_write() -> Test {
    let (temp, session) = simulate(
        ByokFormat::OpenAiCompatible,
        TaskState::Completed,
        |listener| {
            respond(
                &listener,
                &calls(&[("create_file", json!({"path":"saved.txt","text":"once"}))]),
            );
            let original = respond(&listener, b": heartbeat\n\n");
            let overload = stream(vec![
                json!({"error":{"type":"overloaded_error","message":"private body"}}),
            ]);
            assert_eq!(respond(&listener, &overload), original);
            assert_eq!(respond(&listener, &full_body()), original);
        },
    )?;
    assert_eq!(
        fs::read_to_string(temp.path().join("project/saved.txt"))?,
        "once"
    );
    let db = History::read_only(&temp.path().join("store"))?;
    assert_eq!(db.page(&session, None, 1)?[0].assistant_text, "你好");
    assert_eq!(
        db.usage_page(UsageScope::Session(&session), None, 10)?
            .len(),
        2
    );
    let events = db.events_after(&session, 0, 100)?;
    let mut checkpoints = 0;
    let mut results = 0;
    let mut text = String::new();
    for event in events {
        match event.payload {
            Payload::CheckpointSaved { .. } => checkpoints += 1,
            Payload::ToolCompleted { success: true, .. } => results += 1,
            Payload::TextDelta { text: delta } => text.push_str(&delta),
            Payload::ThinkingDelta { .. } | Payload::Error { .. } => {
                panic!("abandoned attempt leaked")
            }
            _ => {}
        }
    }
    assert_eq!((checkpoints, results), (1, 1));
    assert_eq!(text, "你好");
    Ok(())
}

#[test]
fn loop_guard_warns_then_blocks_before_a_fourth_dispatch() -> Test {
    for planner in [false, true] {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        let store = temp.path().join("store");
        let server = LocalHistoryServer::desktop(&store)?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let session = workspace(&mut client, &root, &listener)?;
        let command = if planner {
            client.command(&model("p", "planner", true))?;
            client.command(&route(Some(reference("p", "planner"))))?;
            orchestrate(&session, "loop", "inspect")
        } else {
            send(&session, "loop", "inspect")
        };
        let worker = thread::spawn(move || {
            for i in 0..4 {
                let (name, args) = if planner {
                    // A malformed plan still needs stable identification inside arrays.
                    let args = if i % 2 == 0 {
                        r#"{"description":"inspect","paths":[{"path":"note","line":1}]}"#
                    } else {
                        r#"{"paths":[{"line":1,"path":"note"}],"description":"inspect"}"#
                    };
                    ("delegate_task", args)
                } else if i % 2 == 0 {
                    ("read_file", r#"{"path":"missing","offset":0}"#)
                } else {
                    ("read_file", r#"{ "offset": 0, "path": "missing" }"#)
                };
                let delta = json!({"choices":[{"delta":{"tool_calls":[{
                    "index":0,"id":format!("id-{i}"),"type":"function",
                    "function":{"name":name,"arguments":args}
                }]},"finish_reason":"tool_calls"}]});
                let reply = format!("data: {delta}\n\ndata: [DONE]\n\n");
                let request = respond(&listener, reply.as_bytes());
                let last = request["messages"].as_array().and_then(|m| m.last());
                assert_eq!(
                    last.is_some_and(|m| m.to_string().contains(WARNING)),
                    i == 3
                );
            }
        });
        client.command(&command)?;
        let mut cursor = SessionCursor {
            session_id: session.clone(),
            after: None,
        };
        workflow(&mut client, &mut cursor, |event| failed(&event))?;
        worker.join().expect("provider");
        drop(client);
        server.shutdown()?;
        let db = flint_storage::History::read_only(&store)?;
        let events = db.events_after(&session, 0, 100)?;
        let (mut starts, mut stops, mut errors) = (0, 0, 0);
        for event in events {
            assert!(!serde_json::to_string(&event.payload)?.contains(WARNING));
            match event.payload {
                Payload::ToolStarted { .. } => starts += 1,
                Payload::ToolCompleted { success: false, .. } => stops += 1,
                Payload::Error {
                    message, retryable, ..
                } => {
                    assert!(message.contains("重复调用") && !retryable);
                    errors += 1;
                }
                Payload::ApprovalRequested { .. } => panic!("unexpected approval"),
                _ => {}
            }
        }
        assert_eq!((starts, stops, errors), (3, 3, 1));
        assert!(db.page(&session, None, 1)?[0].assistant_text.is_empty());
    }
    Ok(())
}

#[test]
fn loop_guard_accepts_a_corrected_read_after_identical_batch_results() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    fs::write(root.join("note"), "contents")?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        let read = ("read_file", json!({"path":"note","offset":0}));
        respond(&listener, &calls(&vec![read.clone(); 3]));
        let next = respond(
            &listener,
            &calls(&[("read_file", json!({"path":"note","offset":1})), read]),
        );
        assert_eq!(next["messages"].to_string().matches(WARNING).count(), 1);
        respond(&listener, &full_body());
    });
    client.command(&send(&session, "inspect", "read"))?;
    let mut cursor = SessionCursor {
        session_id: session,
        after: None,
    };
    let mut reads = 0;
    workflow(&mut client, &mut cursor, |event| {
        if matches!(event, Payload::ToolCompleted { success: true, .. }) {
            reads += 1;
        }
        completed(event)
    })?;
    assert_eq!(reads, 5);
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn equal_contents_at_different_paths_and_ranges_are_progress() -> Test {
    let (temp, session) = simulate(
        ByokFormat::OpenAiCompatible,
        TaskState::Completed,
        |listener| {
            let create: Vec<_> = (0..4)
                .map(|n| {
                    (
                        "create_file",
                        json!({
                            "path":format!("note-{n}"),"text":"x\nx\nx\nx\n"
                        }),
                    )
                })
                .collect();
            respond(&listener, &calls(&create));
            let mut reads = Vec::new();
            for n in 0..4 {
                reads.push(("read_file", json!({"path":format!("note-{n}")})));
            }
            for n in 0..4 {
                reads.push((
                    "read_file",
                    json!({"path":"note-0","offset":n*2,"max_bytes":1}),
                ));
            }
            for n in 1..=4 {
                reads.push((
                    "read_lines",
                    json!({"path":"note-0","start_line":n,"max_lines":1}),
                ));
            }
            respond(&listener, &calls(&reads));
            let request = respond(&listener, &full_body());
            assert!(!request["messages"].to_string().contains(WARNING));
        },
    )?;
    let db = History::read_only(&temp.path().join("store"))?;
    let events = db.events_after(&session, 0, 100)?;
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e.payload, Payload::ToolCompleted { success: true, .. }))
            .count(),
        16
    );
    Ok(())
}

#[test]
fn repeated_denials_keep_the_completed_edit_snapshot_and_billing() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let target = root.join("note.txt");
    fs::write(&target, "before")?;
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        let write = (
            "write_file",
            json!({"path":"note.txt","content":"after","overwrite":true}),
        );
        let delete = ("delete_file", json!({"path":"note.txt"}));
        for (tokens, batch) in [(11, vec![write]), (23, vec![delete; 4])] {
            let mut body = stream(vec![
                json!({"choices":[],"usage":{"prompt_tokens":tokens,"completion_tokens":1}}),
            ]);
            body.extend(calls(&batch));
            respond(&listener, &body);
        }
    });
    client.command(&send(&session, "guard", "edit"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let mut tickets = Vec::new();
    for _ in 0..3 {
        let mut ticket = None;
        workflow(&mut client, &mut cursor, |event| {
            if let Payload::ApprovalRequested {
                request_id,
                operation,
                ..
            } = event
            {
                assert_eq!(operation, "delete_file");
                ticket = Some(request_id);
                return true;
            }
            false
        })?;
        let request_id = ticket.ok_or("missing approval")?;
        assert!(!tickets.contains(&request_id));
        tickets.push(request_id.clone());
        assert_eq!(fs::read(&target)?, b"after");
        let reply = Command::Control {
            session_id: session.clone(),
            command: BackendControl::Reply {
                task_id: "guard".into(),
                request_id,
                approved: false,
            },
        };
        client.command(&reply)?;
        assert!(client.command(&reply).is_err());
    }
    workflow(&mut client, &mut cursor, |event| {
        assert!(!matches!(event, Payload::ApprovalRequested { .. }));
        failed(&event)
    })?;
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    assert_eq!(fs::read(&target)?, b"after");
    let db = History::read_only(&store)?;
    let mut tokens: Vec<_> = db
        .usage_page(UsageScope::Session(&session), None, 10)?
        .into_iter()
        .map(|entry| entry.usage.input_tokens)
        .collect();
    tokens.sort();
    assert_eq!(tokens, [Some(11), Some(23)]);
    let (mut starts, mut denials, mut stops) = (0, 0, 0);
    let mut results = Vec::new();
    let mut checkpoints = Vec::new();
    for event in db.events_after(&session, 0, 100)? {
        match event.payload {
            Payload::ToolStarted { .. } => starts += 1,
            Payload::ToolCompleted { success, .. } => results.push(success),
            Payload::ApprovalResolved {
                approved: false, ..
            } => denials += 1,
            Payload::CheckpointSaved { checkpoint_id } => checkpoints.push(checkpoint_id),
            Payload::Error {
                message,
                retryable: false,
                ..
            } if message.contains("重复调用") => stops += 1,
            _ => {}
        }
    }
    assert_eq!((starts, denials, stops), (4, 3, 1));
    assert_eq!(results, [true, false, false, false]);
    assert_eq!(checkpoints.len(), 1);
    let snapshot = db.snapshot(&checkpoints[0])?.ok_or("missing snapshot")?;
    assert_eq!(snapshot.session_id, session);
    assert_eq!(snapshot.files.len(), 1);
    let file = &snapshot.files[0];
    assert!(file.existed && file.path.ends_with("note.txt"));
    let before = match &file.content {
        StoredBytes::Inline(bytes) => bytes.clone(),
        StoredBytes::External { hash, bytes } => db.blobs().read_range(*hash, 0, *bytes)?,
    };
    assert_eq!(before, b"before");
    Ok(())
}
