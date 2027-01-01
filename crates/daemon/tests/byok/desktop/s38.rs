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
        Reply::SessionGoal { goal: Some(_), .. }
    ));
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
        assert!(entries.iter().all(|e| e.score > 0));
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
    // Change the live goal between requests in the same turn.
    client.command(&Command::ToggleGoalCriterion {
        chat_id: session.clone(),
        criterion_id: "test".into(),
        done: false,
    })?;
    reply_sse(
        &mut stream,
        &calls(&[("read_file", json!({"path":"src/workbench.rs"}))]),
    );
    drop(stream);
    let worker = thread::spawn(move || {
        let follow = respond(&listener, &full_body());
        let next = respond(&listener, &full_body());
        let last = respond(&listener, &full_body());
        for (request, mark) in [(&first, "[x]"), (&follow, "[ ]")] {
            let system = &request["messages"][0];
            assert_eq!(system["role"], "system");
            let content = system["content"].as_str().expect("anchor");
            assert_eq!(content.matches("交付清单").count(), 1);
            assert!(content.contains(&format!("- {mark} test 保留记录")));
            assert!(
                request["messages"][1]["content"]
                    .as_str()
                    .expect("user")
                    .contains("仅检查本轮变更")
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
