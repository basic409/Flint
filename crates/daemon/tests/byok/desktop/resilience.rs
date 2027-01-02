use super::*;
use flint_storage::{History, UsageScope};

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
    let worker = thread::spawn(move || serve(listener));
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
        ("auth", "HTTP 401", false),
        ("context", "上下文", false),
        ("partial", "未正常结束", true),
        ("usage", "未正常结束", true),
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
                    "auth" => {
                        status(&listener, 401);
                    }
                    "context" => {
                        respond(
                            &listener,
                            &stream(vec![json!({"error":{
                                "type":"context_length_exceeded","message":"private body","retryable":true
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
                            &stream(vec![json!({"choices":[],"usage":{"prompt_tokens":12}})]),
                        );
                    }
                    _ => unreachable!(),
                }
                // Closing the listener makes any extra attempt change the final
                // diagnostic to a transport failure instead of the expected cause.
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
        if kind == "usage" {
            let ledger = db.usage_page(UsageScope::Session(&session), None, 10)?;
            assert_eq!(ledger[0].usage.input_tokens, Some(12));
        }
    }
    Ok(())
}

#[test]
fn recovery_preserves_a_completed_write_and_discards_unverified_drafts() -> Test {
    let (temp, session) = simulate(
        ByokFormat::OpenAiCompatible,
        TaskState::Completed,
        |listener| {
            respond(
                &listener,
                &calls(&[("create_file", json!({"path":"saved.txt","text":"once"}))]),
            );
            let draft = stream(vec![json!({"choices":[{"delta":{
                "content":"unverified draft","reasoning_content":"abandoned reasoning"
            }}]})]);
            let original = respond(&listener, &draft);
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
                    ("delegate_task", r#"{"description":"inspect","paths":[]}"#)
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
