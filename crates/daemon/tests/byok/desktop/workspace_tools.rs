use super::*;

pub(super) fn reply(
    client: &mut LocalHistoryClient,
    session: &str,
    task: &str,
    id: String,
    approved: bool,
) -> Test {
    let command = Command::Control {
        session_id: session.into(),
        command: BackendControl::Reply {
            task_id: task.into(),
            request_id: id,
            approved,
        },
    };
    client.command(&command)?;
    assert!(client.command(&command).is_err());
    Ok(())
}

#[test]
fn nested_writes_and_exact_replacements_share_one_diff_and_undo() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        let path = "./src/新目录/a.txt";
        let first = respond(
            &listener,
            &calls(&[
                (
                    "write_file",
                    json!({"path":path, "content":"old\r\nold\r\n"}),
                ),
                (
                    "replace_in_file",
                    json!({"path":path,"old_text":"old","new_text":"new"}),
                ),
            ]),
        );
        assert!(has_tool(&first, "write_file") && has_tool(&first, "replace_in_file"));
        let correction = respond(
            &listener,
            &calls(&[(
                "replace_in_file",
                json!({
                    "path":"src/新目录/a.txt","old_text":"old","new_text":"新","expected_replacements":2
                }),
            )]),
        );
        let last = respond(&listener, &full_body());
        assert!(
            correction["messages"]
                .to_string()
                .contains("found 2 matches")
        );
        assert!(
            last["messages"]
                .to_string()
                .contains("Replaced 2 occurrence")
        );
    });
    client.command(&send(&session, "edit", "创建并替换"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let mut results = Vec::new();
    let mut snapshots = 0;
    workflow(&mut client, &mut cursor, |event| {
        match &event {
            Payload::ToolStarted { detail, .. } => assert!(
                detail
                    .as_deref()
                    .is_some_and(|s| s.ends_with("新目录/a.txt"))
            ),
            Payload::ToolCompleted { success, .. } => results.push(*success),
            Payload::CheckpointSaved { .. } => snapshots += 1,
            Payload::ApprovalRequested { .. } => panic!("unexpected approval"),
            _ => {}
        }
        completed(event)
    })?;
    worker.join().expect("provider");
    assert_eq!(results, [true, false, true]);
    assert_eq!(snapshots, 2);
    let target = root.join("src/新目录/a.txt");
    assert_eq!(fs::read_to_string(&target)?, "新\r\n新\r\n");
    let Reply::Changes { files, .. } = client.command(&Command::Changes {
        session_id: session.clone(),
        before: None,
    })?
    else {
        panic!("changes")
    };
    assert_eq!(files.len(), 1);
    let Reply::ArtifactPage { text, .. } =
        client.command(&read(&session, "edit", &files[0].diff.call_id, 0))?
    else {
        panic!("diff")
    };
    assert!(text.contains("+新") && !text.contains("old"));
    client.command(&Command::Undo {
        session_id: session,
        turn_id: "edit".into(),
    })?;
    assert!(!target.exists());
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
#[test]
fn web_redirect_waits_for_a_fresh_ticket_and_redacts_results() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let provider = TcpListener::bind(("127.0.0.1", 0))?;
    let site = TcpListener::bind(("127.0.0.1", 0))?;
    let url = format!("http://{}/start?number=42", site.local_addr()?);
    let session = workspace(&mut client, &root, &provider)?;
    let worker = thread::spawn(move || {
        for _ in 0..2 {
            let first = respond(
                &provider,
                &calls(&[("web_fetch", json!({"url":url,"allow_loopback":true}))]),
            );
            assert!(has_tool(&first, "web_fetch"));
            let next = respond(&provider, &full_body());
            let messages = next["messages"].as_array().expect("messages");
            let result = messages.last().expect("output")["content"]
                .as_str()
                .expect("text");
            assert!(!result.contains("number=") && !result.contains(&credential()));
            assert!(result.contains("ApprovalRejected") || result.contains("visible paragraph"));
        }
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    for (turn, follow) in [("reject", false), ("allow", true)] {
        client.command(&send(&session, turn, "读取网页"))?;
        let mut approvals = Vec::new();
        for path in ["/start", "/end"] {
            let mut ticket = None;
            workflow(&mut client, &mut cursor, |event| {
                match event {
                    Payload::ApprovalRequested {
                        request_id,
                        operation,
                        target,
                        arguments,
                        ..
                    } => {
                        assert_eq!(operation, "web_fetch");
                        assert!(target.ends_with(path));
                        assert!(!arguments.join(" ").contains("number="));
                        ticket = Some(request_id);
                        return true;
                    }
                    Payload::ApprovalResolved { approved, .. } => approvals.push(approved),
                    Payload::ToolStarted { detail, .. } => assert!(detail.is_none()),
                    _ => {}
                }
                false
            })?;
            mcp::no_connection(&site)?;
            let allow = path == "/start" || follow;
            reply(
                &mut client,
                &session,
                turn,
                ticket.ok_or("missing web approval")?,
                allow,
            )?;
            if allow {
                let mut socket = mcp::accept_local(&site)?;
                let route = format!("GET {path}?number=");
                let mut first = vec![0; route.len()];
                std::io::Read::read_exact(&mut socket, &mut first)?;
                assert_eq!(first, route.as_bytes());
                read_request(&mut socket);
                if path == "/start" {
                    write!(
                        socket,
                        "HTTP/1.1 302 Found\r\nLocation: /end?number=84\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )?;
                } else {
                    let body = format!("visible paragraph\n{}", credential());
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )?;
                }
            }
        }
        let mut success = None;
        workflow(&mut client, &mut cursor, |event| {
            match &event {
                Payload::ApprovalResolved { approved, .. } => approvals.push(*approved),
                Payload::ToolCompleted { success: ok, .. } => success = Some(*ok),
                _ => {}
            }
            completed(event)
        })?;
        assert_eq!(success, Some(follow));
        assert_eq!(approvals, [true, follow]);
        mcp::no_connection(&site)?;
    }
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[cfg(windows)]
#[test]
fn workspace_command_is_approved_once_and_does_not_create_a_file_change() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    fs::write(root.join("README.md"), "data")?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        let first = respond(
            &listener,
            &calls(&[(
                "run_workspace_command",
                json!({"program":"where","args":[".:README.md"],"cwd_rel":"."}),
            )]),
        );
        let last = respond(&listener, &full_body());
        assert!(has_tool(&first, "run_workspace_command"));
        let messages = last["messages"].to_string();
        assert!(messages.contains("exit_code=0") && messages.contains("README.md"));
    });
    client.command(&send(&session, "query", "检查文件"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let mut ticket = None;
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::ApprovalRequested {
            request_id,
            operation,
            ..
        } = event
        {
            assert_eq!(operation, "run_workspace_command");
            ticket = Some(request_id);
            return true;
        }
        false
    })?;
    reply(
        &mut client,
        &session,
        "query",
        ticket.ok_or("missing command approval")?,
        true,
    )?;
    workflow(&mut client, &mut cursor, |event| {
        assert!(!matches!(
            event,
            Payload::CheckpointSaved { .. } | Payload::ApprovalRequested { .. }
        ));
        completed(event)
    })?;
    worker.join().expect("provider");
    let Reply::Changes { files, .. } = client.command(&Command::Changes {
        session_id: session,
        before: None,
    })?
    else {
        panic!("changes")
    };
    assert!(files.is_empty());
    drop(client);
    server.shutdown()?;
    Ok(())
}
