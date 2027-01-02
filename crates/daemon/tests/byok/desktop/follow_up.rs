use super::*;
use flint_protocol::{EventQuery, FollowUpAttachment, FollowUpQueueSnapshot};
use flint_storage::History;
use std::{error::Error, net::TcpStream, path::Path, time::Instant};

pub(super) fn queue(session: &str, prompt: &str) -> Command {
    Command::QueueFollowUp {
        session_id: session.into(),
        prompt: prompt.into(),
        attachments: None,
        mode: None,
    }
}

pub(super) fn snapshot(
    client: &mut LocalHistoryClient,
    session: &str,
) -> Result<FollowUpQueueSnapshot, Box<dyn Error>> {
    let Reply::FollowUpQueue { queue, .. } = client.command(&Command::GetFollowUpQueue {
        session_id: session.into(),
    })?
    else {
        return Err("expected queue".into());
    };
    Ok(queue)
}

fn setup(
    store: &Path,
) -> Result<(LocalHistoryServer, LocalHistoryClient, TcpListener), Box<dyn Error>> {
    let server = LocalHistoryServer::desktop(store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    client.command(&configure(
        format!("http://{}/v1", listener.local_addr()?),
        Some(credential()),
    ))?;
    client.command(&model("p", "local", true))?;
    client.command(&route(None))?;
    client.command(&Command::Create { workspace_id: None })?;
    Ok((server, client, listener))
}

fn receive(listener: &TcpListener) -> Result<(TcpStream, serde_json::Value), Box<dyn Error>> {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                let body = serde_json::from_slice(&read_request(&mut stream))?;
                return Ok((stream, body));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < until => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn answer(mut stream: TcpStream) -> Test {
    let body = full_body();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(&body)?;
    Ok(())
}

#[test]
fn concurrent_follow_ups_are_bounded_redacted_and_relay_without_a_client() -> Test {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let (server, mut client, listener) = setup(&store)?;
    let session = "chat-1";
    for bad in ["  ", &"a".repeat(65537), &"你".repeat(21846)] {
        assert!(client.command(&queue(session, bad)).is_err());
    }
    let Reply::FollowUpQueue {
        queue_id: Some(first),
        queue: idle,
    } = client.command(&queue(session, "first"))?
    else {
        panic!("idle dispatch")
    };
    assert!(idle.entries.is_empty());
    let (held, _) = receive(&listener)?;
    let fork = |n| Command::ForkSession {
        session_id: session.into(),
        up_to_turn_number: n,
        title: None,
    };
    assert!(client.command(&fork(Some(1))).is_err());
    for path in ["../outside", r"C:\outside"] {
        assert!(
            client
                .command(&Command::QueueFollowUp {
                    session_id: session.into(),
                    prompt: "invalid attachment".into(),
                    mode: None,
                    attachments: Some(vec![FollowUpAttachment {
                        turn_id: "turn".into(),
                        image_id: path.into(),
                    }]),
                })
                .is_err()
        );
    }
    assert!(
        client
            .command(&Command::QueueFollowUp {
                session_id: session.into(),
                prompt: "bad attachment".into(),
                mode: None,
                attachments: Some(vec![FollowUpAttachment {
                    turn_id: "missing".into(),
                    image_id: "missing".into()
                }]),
            })
            .is_err()
    );
    let Reply::FollowUpQueue {
        queue_id: Some(secret),
        queue: masked,
    } = client.command(&queue(
        session,
        &format!("{}{}", "x".repeat(94), credential()),
    ))?
    else {
        panic!("enqueue")
    };
    assert!(!serde_json::to_string(&masked)?.contains(&credential()));
    assert!(masked.entries[0].preview.contains("redacted"));
    let endpoint = server.endpoint();
    let jobs = thread::scope(|scope| {
        let threads: Vec<_> = (0..4)
            .map(|i| {
                scope.spawn(move || {
                    let mut client = LocalHistoryClient::connect(endpoint).expect("connection");
                    client
                        .command(&queue(session, &format!("job-{i}")))
                        .expect("enqueue");
                })
            })
            .collect();
        for thread in threads {
            thread.join().expect("client");
        }
        snapshot(&mut client, session)
    })?;
    assert_eq!(jobs.entries.len(), 5);
    for index in 5..8 {
        client.command(&queue(session, &format!("job-{index}")))?;
    }
    assert!(matches!(client.command(&queue(session,"overflow")),
        Err(LocalIpcError::Backend(BackendError::Rejected{reason})) if reason.contains('8')));
    let page: EventPage =
        serde_json::from_slice(&client.query(&serde_json::to_vec(&EventQuery {
            session_id: session.into(),
            after: WireU64(0),
            limit: 32,
        })?)?)?;
    let full = page.follow_up_queue.ok_or("snapshot")?;
    assert_eq!(full.entries.len(), 8);
    for entry in [
        &secret,
        &full.entries[2].queue_id,
        &full.entries[4].queue_id,
        &full.entries[5].queue_id,
        &full.entries[6].queue_id,
        &full.entries[7].queue_id,
    ] {
        client.command(&Command::CancelQueuedFollowUp {
            session_id: session.into(),
            queue_id: entry.clone(),
        })?;
    }
    let remaining = snapshot(&mut client, session)?;
    assert_eq!(remaining.entries.len(), 2);
    assert_eq!(remaining.entries[0].queue_id, full.entries[1].queue_id);
    assert_eq!(remaining.entries[1].queue_id, full.entries[3].queue_id);
    drop(client);
    answer(held)?;
    for (i, entry) in remaining.entries.iter().enumerate() {
        assert_eq!(entry.position as usize, i + 1);
        let (stream, body) = receive(&listener)?;
        let messages = body["messages"].as_array().ok_or("messages")?;
        assert_eq!(messages.last().ok_or("last")?["content"], entry.preview);
        assert_eq!(messages[messages.len() - 2]["content"], "你好");
        answer(stream)?;
    }
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let mut cursor = SessionCursor {
        session_id: session.into(),
        after: None,
    };
    for _ in 0..3 {
        until(&mut client, &mut cursor, |p| {
            matches!(
                p,
                Payload::TaskStateChanged {
                    state: TaskState::Completed
                }
            )
        })?;
    }
    assert!(snapshot(&mut client, session)?.entries.is_empty());
    let Reply::Created { session: child } = client.command(&fork(Some(2)))? else {
        panic!("fork")
    };
    assert_eq!(child.parent_session_id.as_deref(), Some(session));
    assert_eq!(child.forked_from_turn, Some(2));
    let history = History::read_only(&store)?;
    let turns = history.page(session, None, 10)?;
    assert_eq!(turns.len(), 3);
    assert_eq!(turns[2].task_id.as_deref(), Some(first.as_str()));
    assert_eq!(
        turns[0].task_id.as_ref(),
        Some(&remaining.entries[1].queue_id)
    );
    assert_eq!(history.page(&child.session_id, None, 10)?, turns[1..]);
    let fork_head = history.event_head(&child.session_id)?;
    client.command(&queue(&child.session_id, "child only"))?;
    let (stream, body) = receive(&listener)?;
    assert_eq!(body["messages"].as_array().ok_or("history")?.len(), 5);
    assert_eq!(body["messages"][4]["content"], "child only");
    answer(stream)?;
    let mut cursor = SessionCursor {
        session_id: child.session_id,
        after: Some(WireU64(fork_head)),
    };
    until(&mut client, &mut cursor, |p| {
        matches!(
            p,
            Payload::TaskStateChanged {
                state: TaskState::Completed
            }
        )
    })?;
    assert_eq!(history.page(session, None, 10)?, turns);
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn follow_up_controls_racing_the_terminal_commit_have_one_dispatch_owner() -> Test {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let (server, mut client, listener) = setup(&store)?;
    let session = "chat-1";
    client.command(&send(session, "first", "first"))?;
    let (held, _) = receive(&listener)?;
    let Reply::FollowUpQueue {
        queue_id: Some(seed),
        ..
    } = client.command(&queue(session, "seed"))?
    else {
        panic!("missing queue id");
    };
    let barrier = std::sync::Barrier::new(5);
    let endpoint = server.endpoint();
    let commands = [
        Command::CancelQueuedFollowUp {
            session_id: session.into(),
            queue_id: seed.clone(),
        },
        Command::ClearFollowUpQueue {
            session_id: session.into(),
        },
        Command::Cancel {
            session_id: session.into(),
            task_id: "first".into(),
        },
        queue(session, "late"),
    ];
    let [removed, cleared, stopped, late] = thread::scope(|scope| {
        let tasks = commands.map(|command| {
            let barrier = &barrier;
            scope.spawn(move || {
                let mut client = LocalHistoryClient::connect(endpoint);
                barrier.wait();
                client.as_mut().expect("connection").command(&command)
            })
        });
        barrier.wait();
        // A winning cancellation can close the provider socket first.
        let _ = answer(held);
        tasks.map(|task| task.join().expect("client"))
    });
    cleared?;
    for reply in [&removed, &stopped, &late] {
        assert!(matches!(
            reply,
            Ok(_) | Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
        ));
    }
    let late_id = match late {
        Ok(Reply::FollowUpQueue { queue_id, .. }) => queue_id,
        Err(_) => None,
        _ => panic!("unexpected reply"),
    };
    let pending = snapshot(&mut client, session)?;
    assert!(pending.entries.len() <= 1);
    if let Some(entry) = pending.entries.first() {
        assert_eq!(Some(&entry.queue_id), late_id.as_ref());
    }
    // No second provider response is issued, so at most one successor can
    // have been admitted. Shutdown joins any worker that won the race.
    drop(client);
    server.shutdown()?;
    let history = History::read_only(&store)?;
    let turns = history.page(session, None, 10)?;
    assert!((1..=2).contains(&turns.len()));
    if turns.len() == 2 {
        let started = turns[0].task_id.as_ref().ok_or("missing task")?;
        if started == &seed {
            assert!(removed.is_err() && stopped.is_err());
        } else {
            assert_eq!(Some(started), late_id.as_ref());
        }
    }
    Ok(())
}

#[test]
fn idle_follow_up_can_retry_the_same_upload_after_rejected_admission() -> Test {
    use super::images::{PNG, upload};
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    client.command(&Command::Create { workspace_id: None })?;
    let bytes = flint_core::decode_image_chunk(PNG)?;
    client.command(&upload("img", 0, bytes.len() as u32, PNG))?;
    let request = Command::QueueFollowUp {
        session_id: "chat-1".into(),
        prompt: "look".into(),
        mode: None,
        attachments: Some(vec![FollowUpAttachment {
            turn_id: "turn".into(),
            image_id: "img".into(),
        }]),
    };
    // The first admission fails before there is a configured route.
    assert!(client.command(&request).is_err());
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    client.command(&configure(
        format!("http://{}/v1", listener.local_addr()?),
        Some(credential()),
    ))?;
    client.command(&model("p", "local", true))?;
    client.command(&route(None))?;
    client.command(&request)?;
    let (held, body) = receive(&listener)?;
    assert_eq!(
        body["messages"][0]["content"][1]["image_url"]["url"],
        format!("data:image/png;base64,{PNG}")
    );
    assert!(client.command(&request).is_err());
    answer(held)?;
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn queued_uploads_are_reserved_for_one_chat_and_forks_keep_the_blob() -> Test {
    use super::images::{PNG, upload};
    use flint_protocol::AgentMode;
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let (server, mut client, listener) = setup(&store)?;
    let session = "chat-1";
    client.command(&Command::SelectMode {
        session_id: session.into(),
        mode: AgentMode::Ask,
    })?;
    client.command(&Command::Create { workspace_id: None })?;
    client.command(&send(session, "first", "first"))?;
    let (held, _) = receive(&listener)?;
    let bytes = flint_core::decode_image_chunk(PNG)?;
    client.command(&upload("img", 0, bytes.len() as u32, PNG))?;
    let with_image = |chat: &str, mode| Command::QueueFollowUp {
        session_id: chat.into(),
        prompt: "look".into(),
        mode,
        attachments: Some(vec![FollowUpAttachment {
            turn_id: "turn".into(),
            image_id: "img".into(),
        }]),
    };
    assert!(client.command(&with_image("chat-2", None)).is_err());
    assert!(
        client
            .command(&with_image(session, Some(AgentMode::FullAuto)))
            .is_err()
    );
    client.command(&with_image(session, None))?;
    assert!(client.command(&with_image(session, None)).is_err());
    assert!(snapshot(&mut client, "chat-2")?.entries.is_empty());
    client.command(&Command::DropImage {
        session_id: session.into(),
        turn_id: "turn".into(),
        image_id: "img".into(),
    })?;
    answer(held)?;
    let (stream, body) = receive(&listener)?;
    assert_eq!(
        body["messages"][2]["content"][1]["image_url"]["url"],
        format!("data:image/png;base64,{PNG}")
    );
    answer(stream)?;
    let mut cursor = SessionCursor {
        session_id: session.into(),
        after: None,
    };
    for _ in 0..2 {
        until(&mut client, &mut cursor, |p| {
            matches!(
                p,
                Payload::TaskStateChanged {
                    state: TaskState::Completed
                }
            )
        })?;
    }
    let Reply::Created { session: child } = client.command(&Command::ForkSession {
        session_id: session.into(),
        up_to_turn_number: None,
        title: None,
    })?
    else {
        panic!("fork")
    };
    assert_eq!(child.forked_from_turn, Some(2));
    client.command(&Command::DeleteSession {
        session_id: session.into(),
    })?;
    let hash = blake3::hash(&bytes);
    let history = History::read_only(&store)?;
    assert_eq!(
        history.blobs().read_range(hash, 0, bytes.len() as u64)?,
        bytes
    );
    client.command(&Command::DeleteSession {
        session_id: child.session_id,
    })?;
    assert!(history.blobs().open_verified(hash).is_err());
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn clear_cancel_and_provider_failure_do_not_dispatch_any_pending_work() -> Test {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let (server, mut client, listener) = setup(&store)?;
    let session = "chat-1";
    let mut cursor = SessionCursor {
        session_id: session.into(),
        after: None,
    };
    for (task, state) in [
        ("cancel", TaskState::Cancelled),
        ("fail", TaskState::Failed),
    ] {
        client.command(&send(session, task, task))?;
        let (mut held, _) = receive(&listener)?;
        assert!(snapshot(&mut client, session)?.aborted_reason.is_none());
        client.command(&queue(session, "remove"))?;
        client.command(&Command::ClearFollowUpQueue {
            session_id: session.into(),
        })?;
        assert!(snapshot(&mut client, session)?.entries.is_empty());
        client.command(&queue(session, "never run"))?;
        if task == "cancel" {
            let cancel = |task: &str| Command::Cancel {
                session_id: session.into(),
                task_id: task.into(),
            };
            assert!(client.command(&cancel("unrelated")).is_err());
            assert_eq!(snapshot(&mut client, session)?.entries.len(), 1);
            client.command(&cancel(task))?;
        } else {
            write!(
                held,
                "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )?;
        }
        drop(held);
        until(
            &mut client,
            &mut cursor,
            |p| matches!(p,Payload::TaskStateChanged {state:s} if s==state),
        )?;
        let deadline = Instant::now() + Duration::from_secs(3);
        let aborted = loop {
            let queue = snapshot(&mut client, session)?;
            if queue.entries.is_empty() {
                assert!(queue.aborted_reason.is_some());
                break queue;
            }
            assert!(Instant::now() < deadline, "queue not aborted");
            thread::sleep(Duration::from_millis(10));
        };
        // A delayed enqueue must not be promoted to an independent idle send.
        assert!(client.command(&queue(session, "late")).is_err());
        let page: EventPage =
            serde_json::from_slice(&client.query(&serde_json::to_vec(&EventQuery {
                session_id: session.into(),
                after: cursor.after.ok_or("missing terminal cursor")?,
                limit: 1,
            })?)?)?;
        assert_eq!(page.follow_up_queue, Some(aborted));
    }
    assert_eq!(History::read_only(&store)?.last_turn(session)?, 2);
    assert_eq!(
        listener.accept().expect_err("no queued request").kind(),
        std::io::ErrorKind::WouldBlock
    );
    drop(client);
    server.shutdown()?;
    Ok(())
}
