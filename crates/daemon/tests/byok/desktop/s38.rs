use super::*;
use flint_protocol::{GoalCriterion, GoalStatus, SessionGoal, SkillSource};

pub(super) fn set_goal(client: &mut LocalHistoryClient, session: &str) -> Test {
    let goal = SessionGoal {
        objective: "交付清单".into(),
        criteria: vec![GoalCriterion {
            id: "test".into(),
            text: "保留记录".into(),
            done: false,
        }],
        status: GoalStatus::Active,
    };
    assert!(matches!(
        client.command(&Command::SetSessionGoal {
            chat_id: session.into(),
            goal: Some(goal)
        })?,
        Reply::SessionGoal { chat_id, goal: Some(saved) }
            if chat_id == session && saved.objective == "交付清单"
            && saved.criteria.len() == 1 && saved.criteria[0].id == "test"
            && !saved.criteria[0].done
    ));
    Ok(())
}

#[test]
fn s38_empty_session_export_masks_goal_fields_without_changing_the_editor() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let export = Command::ExportSession {
        session_id: session.clone(),
        format: flint_protocol::ExportFormat::Json,
    };
    let Reply::Exported { content, .. } = client.command(&export)? else {
        panic!("empty session")
    };
    assert!(
        serde_json::from_str::<Value>(&content)?
            .get("goal")
            .is_none()
    );
    let goal = SessionGoal {
        objective: format!("检查\n{}", credential()),
        status: GoalStatus::Completed,
        criteria: vec![
            GoalCriterion {
                id: "internal-a".into(),
                text: "保留顺序".into(),
                done: true,
            },
            GoalCriterion {
                id: "internal-b".into(),
                text: credential(),
                done: false,
            },
        ],
    };
    client.command(&Command::SetSessionGoal {
        chat_id: session.clone(),
        goal: Some(goal),
    })?;
    let Reply::Exported {
        content,
        through: 0,
        next_after: None,
    } = client.command(&export)?
    else {
        panic!("goal only")
    };
    assert!(!content.contains(&credential()));
    let page: Value = serde_json::from_str(&content)?;
    assert_eq!(
        page["goal"],
        json!({
            "objective":"[redacted sensitive output]",
            "status":"completed",
            "criteria":[
                {"text":"保留顺序","done":true},
                {"text":"[redacted sensitive output]","done":false}
            ]
        })
    );
    assert!(matches!(
        client.command(&Command::GetSessionGoal {chat_id: session})?,
        Reply::SessionGoal { goal: Some(saved), .. }
            if saved.criteria[1].id == "internal-b" && saved.criteria[1].text == credential()
    ));
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn s38_workspace_lookup_explicit_skill_and_goal_recovery() -> Test {
    let tmp = tempfile::tempdir()?;
    let store = tmp.path().join("store");
    let root = tmp.path().join("project");
    let skill = root.join(".flint/skills/local/SKILL.md");
    fs::create_dir_all(root.join("src"))?;
    fs::create_dir_all(root.join(".flint/skills/local"))?;
    fs::write(root.join("src/workbench.rs"), "content")?;
    fs::write(root.join(".gitignore"), "hidden.rs\n")?;
    fs::write(root.join("hidden.rs"), "ignored")?;
    fs::write(
        &skill,
        "---\nname: review\ndescription: 审查\n---\n仅检查本轮变更",
    )?;
    let mut server = LocalHistoryServer::desktop(&store)?;
    fs::create_dir_all(store.join("skills/user"))?;
    fs::write(
        store.join("skills/user/SKILL.md"),
        "---\nname: user check\ndescription: 用户\n---\n仅本地测试",
    )?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    for (query, expected) in [
        ("wbch", Some(("src/workbench.rs", false))),
        ("src", Some(("src", true))),
        ("hidden", None),
    ] {
        let Reply::WorkspaceFiles { entries } = client.command(&Command::ListWorkspaceFiles {
            workspace_id: 1,
            query: query.into(),
            limit: 1,
        })?
        else {
            panic!("files")
        };
        assert_eq!(
            entries
                .first()
                .map(|e| (e.relative_path.as_str(), e.is_dir)),
            expected
        );
        assert_eq!(entries.len(), usize::from(expected.is_some()));
        if let Some(entry) = entries.first() {
            assert_eq!(entry.score, if entry.is_dir { 6 } else { 2 });
        }
    }
    assert!(
        client
            .command(&Command::ListSkills {
                workspace_id: Some(999)
            })
            .is_err()
    );
    let Reply::Skills { skills } = client.command(&Command::ListSkills {
        workspace_id: Some(1),
    })?
    else {
        panic!("skills")
    };
    assert_eq!(skills.len(), 2);
    assert!(matches!(skills[0].source, SkillSource::Workspace));
    assert!(matches!(skills[1].source, SkillSource::User));
    assert_eq!(skills[0].relative_path, "local/SKILL.md");
    assert!(
        matches!(client.command(&Command::ListSkills { workspace_id: None })?, Reply::Skills {skills} if skills.len() == 1)
    );
    // Corrupt stored data must not start a worker request or block a repair.
    rusqlite::Connection::open(store.join("history.sqlite3"))?
        .execute("UPDATE desktop_sessions SET goal_json='{' WHERE id=1", [])?;
    for command in [
        Command::GetSessionGoal {
            chat_id: session.clone(),
        },
        send(&session, "damaged", "检查"),
    ] {
        assert!(matches!(
            client.command(&command),
            Err(LocalIpcError::Backend(BackendError::Rejected { reason }))
                if reason.contains("目标数据损坏")
        ));
    }
    set_goal(&mut client, &session)?;
    client.command(&Command::ToggleGoalCriterion {
        chat_id: session.clone(),
        criterion_id: "test".into(),
        done: true,
    })?;
    drop(client);
    server.shutdown()?;
    server = LocalHistoryServer::desktop(&store)?;
    client = LocalHistoryClient::connect(server.endpoint())?;
    assert!(
        matches!(client.command(&Command::GetSessionGoal {chat_id: session.clone()})?, Reply::SessionGoal {goal: Some(g), ..} if g.criteria[0].done)
    );
    // A previously listed path can become unsafe between discovery and use.
    let link = tmp.path().join("outside");
    fs::hard_link(&skill, &link)?;
    for prompt in ["/skill:../outside", "/skill:review"] {
        assert!(matches!(
            client.command(&send(&session, "bad", prompt)),
            Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
        ));
    }
    fs::remove_file(link)?;
    client.command(&send(&session, "a", "/skill:review 请审查"))?;
    let (mut stream, _) = listener.accept()?;
    let first: Value = serde_json::from_slice(&read_request(&mut stream))?;
    // A retry must reuse the prepared skill and goal even if the checklist
    // changes. The next tool step should pick up the new goal exactly once.
    client.command(&Command::ToggleGoalCriterion {
        chat_id: session.clone(),
        criterion_id: "test".into(),
        done: false,
    })?;
    reply_sse(&mut stream, b": heartbeat\n\n");
    drop(stream);
    let worker = thread::spawn(move || {
        let retry = respond(
            &listener,
            &calls(&[("read_file", json!({"path":"src/workbench.rs"}))]),
        );
        assert_eq!(retry, first);
        let follow = respond(&listener, &full_body());
        let next = respond(&listener, &full_body());
        let last = respond(&listener, &full_body());
        for (request, mark) in [(&first, "[x]"), (&follow, "[ ]")] {
            let system = &request["messages"][0];
            assert_eq!(system["role"], "system");
            let content = system["content"].as_str().expect("anchor");
            assert_eq!(content.matches("交付清单").count(), 1);
            assert!(content.contains(&format!("- {mark} test 保留记录")));
            assert_eq!(
                request["messages"][1]["content"]
                    .as_str()
                    .expect("user")
                    .matches("仅检查本轮变更")
                    .count(),
                1
            );
            assert!(!request.to_string().contains("仅本地测试"));
        }
        assert!(next.to_string().contains("仅本地测试"));
        assert!(!next.to_string().contains("仅检查本轮变更"));
        assert!(!last.to_string().contains("仅本地测试"));
        assert!(!last.to_string().contains("交付清单"));
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    workflow(&mut client, &mut cursor, completed)?;
    client.command(&send(&session, "b", "/skill:\"user check\" 继续"))?;
    workflow(&mut client, &mut cursor, completed)?;
    client.command(&Command::SetSessionGoal {
        chat_id: session.clone(),
        goal: None,
    })?;
    client.command(&send(&session, "c", "示例 /skill:review"))?;
    workflow(&mut client, &mut cursor, completed)?;
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn s38_explicit_skill_preserves_path_checks_and_delete_approval() -> Test {
    let tmp = tempfile::tempdir()?;
    let store = tmp.path().join("store");
    let root = tmp.path().join("project");
    let folder = root.join(".flint/skills/check");
    fs::create_dir_all(&folder)?;
    fs::write(
        folder.join("SKILL.md"),
        "---\nname: check\ndescription: 检查\n---\n测试本轮范围",
    )?;
    fs::write(tmp.path().join("outside.txt"), "outside fixture text")?;
    fs::write(root.join("keep.txt"), "keep")?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        let first = respond(
            &listener,
            &calls(&[("read_file", json!({"path":"../outside.txt"}))]),
        );
        let second = respond(
            &listener,
            &calls(&[("delete_file", json!({"path":"keep.txt"}))]),
        );
        let last = respond(&listener, &full_body());
        let user = first["messages"]
            .as_array()
            .expect("messages")
            .last()
            .expect("user prompt");
        assert_eq!(user["role"], "user");
        assert!(
            user["content"]
                .as_str()
                .is_some_and(|s| s.contains("测试本轮范围"))
        );
        let result = second["messages"]
            .as_array()
            .expect("messages")
            .last()
            .expect("read result");
        assert_eq!(result["role"], "tool");
        assert!(
            result["content"]
                .as_str()
                .is_some_and(|s| s.contains("Error:"))
        );
        assert!(!second.to_string().contains("outside fixture text"));
        assert!(!last.to_string().contains("outside fixture text"));
    });
    client.command(&send(&session, "scoped", "/skill:check 检查"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let mut ticket = None;
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::ApprovalRequested {
            operation,
            target,
            request_id,
            ..
        } = event
        {
            assert_eq!(operation, "delete_file");
            assert!(target.ends_with("keep.txt"));
            ticket = Some(request_id);
            return true;
        }
        false
    })?;
    assert_eq!(fs::read_to_string(root.join("keep.txt"))?, "keep");
    client.command(&Command::Control {
        session_id: session,
        command: BackendControl::Reply {
            task_id: "scoped".into(),
            request_id: ticket.expect("delete approval"),
            approved: false,
        },
    })?;
    workflow(&mut client, &mut cursor, |event| {
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    })?;
    worker.join().expect("provider");
    assert_eq!(fs::read_to_string(root.join("keep.txt"))?, "keep");
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn s38_plain_chat_has_no_workspace_or_implicit_skills() -> Test {
    let tmp = tempfile::tempdir()?;
    let store = tmp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    fs::create_dir_all(store.join("skills/example"))?;
    fs::write(
        store.join("skills/example/SKILL.md"),
        "---\nname: rewrite\ndescription: 改写\n---\n保留原文顺序",
    )?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    client.command(&configure(
        format!("http://{}/v1", listener.local_addr()?),
        Some(credential()),
    ))?;
    client.command(&model("p", "local", true))?;
    client.command(&route(None))?;
    let Reply::Created { session } = client.command(&Command::Create { workspace_id: None })?
    else {
        panic!("chat")
    };
    let mut cursor = SessionCursor {
        session_id: session.session_id,
        after: None,
    };
    set_goal(&mut client, &cursor.session_id)?;
    let worker = thread::spawn(move || {
        let plain = respond(&listener, &full_body());
        let explicit = respond(&listener, &full_body());
        for request in [&plain, &explicit] {
            assert!(request["tools"].is_null());
            assert!(
                request["messages"][0]["content"]
                    .as_str()
                    .expect("goal")
                    .contains("- [ ] test 保留记录")
            );
        }
        assert!(!plain.to_string().contains("保留原文顺序"));
        assert!(explicit.to_string().contains("保留原文顺序"));
    });
    for (turn, prompt) in [("a", "改写"), ("b", "/skill:rewrite 改写")] {
        client.command(&send(&cursor.session_id, turn, prompt))?;
        workflow(&mut client, &mut cursor, completed)?;
    }
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    Ok(())
}
