use super::{Test, credential, full_body, read_request};
use flint_daemon::{LocalHistoryClient, LocalHistoryServer, LocalIpcError};
use flint_protocol::{
    BackendError, ByokFormat, DesktopCommand as Command, DesktopReply as Reply, EventPage,
    HistoryPage, HistoryQuery, ModelConfig, ModelRef, ModelRole, Payload, ProviderConfig,
    RoleRouting, SessionCursor, Subscribe, TaskState, WireU64, WorkspaceRuntimeEnv,
};
use std::{io::Write, net::TcpListener, thread, time::Duration};

#[path = "desktop/budget.rs"]
mod budget;
#[path = "desktop/follow_up.rs"]
mod follow_up;
#[path = "desktop/harness.rs"]
mod harness;
#[path = "desktop/images.rs"]
mod images;

fn configure(url: String, key: Option<String>) -> Command {
    Command::SaveProvider {
        provider: ProviderConfig {
            id: "p".into(),
            name: "本机".into(),
            format: ByokFormat::OpenAiCompatible,
            base_url: url,
            enabled: true,
        },
        credential: key,
    }
}

fn reference(provider: &str, model: &str) -> ModelRef {
    ModelRef {
        reasoning_effort: None,
        provider_id: provider.into(),
        model_id: model.into(),
    }
}

fn model(provider: &str, id: &str, enabled: bool) -> Command {
    Command::SaveModel {
        model: ModelConfig {
            provider_id: provider.into(),
            model_id: id.into(),
            display_name: id.into(),
            enabled,
            context_limit: Some(8192),
            supports_reasoning: None,
            custom_pricing: None,
            input_tier: None,
            multiplier: "1.25".into(),
            input_price: Some("2".into()),
            output_price: Some("4".into()),
            cache_read_price: Some("0.00000001".into()),
            cache_write_price: None,
        },
    }
}

fn route(planner: Option<ModelRef>) -> Command {
    Command::SetRouting {
        routing: RoleRouting {
            executor: Some(reference("p", "local")),
            planner,
            summarizer: None,
            ..RoleRouting::default()
        },
    }
}

fn send(session: &str, turn: &str, prompt: &str) -> Command {
    Command::Send {
        mode: None,
        session_id: session.into(),
        turn_id: turn.into(),
        role: ModelRole::Executor,
        prompt: prompt.into(),
    }
}

fn until(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    found: impl FnMut(Payload) -> bool,
) -> Test {
    until_pages(client, cursor, 24, found)
}

fn until_pages(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    pages: usize,
    mut found: impl FnMut(Payload) -> bool,
) -> Test {
    for _ in 0..pages {
        let request = serde_json::to_vec(&Subscribe {
            cursor: SessionCursor {
                session_id: cursor.session_id.clone(),
                after: cursor.after,
            },
        })?;
        let bytes = client.query(&request)?;
        assert!(!String::from_utf8_lossy(&bytes).contains(&credential()));
        let page: EventPage = serde_json::from_slice(&bytes)?;
        for event in page.events {
            assert_eq!(event.sequence.0, cursor.after.map_or(1, |n| n.0 + 1));
            cursor.after = Some(event.sequence);
            if found(event.payload) {
                return Ok(());
            }
        }
    }
    Err("missing desktop event".into())
}

#[test]
fn session_totals_use_every_latest_snapshot_once_and_split_costs() -> Test {
    use flint_protocol::{Confidence, Usage};
    use flint_storage::{History, UsageWrite};
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let _private = private_fs::PrivateDir::ensure(&store)?;
    let mut db = History::open(&store)?;
    db.init_desktop()?;
    for _ in 0..3 {
        db.create_chat_in(None)?;
    }
    let tx = db.begin()?;
    tx.add_turn("chat-2", 1, "other", "")?;
    for n in 1..=15 {
        let mut row: Usage = serde_json::from_value(serde_json::json!({
            "request_id":format!("r-{n}"), "provider":"p", "model":"m", "role":"Executor",
            "confidence":"Reported","input_tokens":u32::MAX,"output_tokens":1,"cache_read_tokens":10,
            "cost":{"confidence":"Estimated","source":"legacy","price_version":"1",
                "currency":"USD","display_currency":"CNY","exchange_rate":"7","multiplier":"1",
                "original_cost":"0.1","display_cost":"0.7"}
        }))?;
        if n == 15 {
            tx.upsert_usage("chat-2", "shared", 1, &row)?;
            break;
        }
        tx.add_turn("chat-1", n, "q", "a")?;
        match n {
            1 => {
                tx.upsert_usage("chat-1", "shared", n, &row)?;
                row.output_tokens = Some(3);
                row.cost.as_mut().expect("terms").display_cost =
                    Some("0.0000000000000000000000000001".into());
            }
            2 => {
                let cost = row.cost.as_mut().expect("terms");
                cost.confidence = Confidence::Reported;
                cost.original_cost = None;
            }
            3 => {
                let cost = row.cost.as_mut().expect("terms");
                cost.display_currency = "USD".into();
                cost.display_cost = Some("0.00".into());
            }
            4 => {
                row.cost = None;
                row.cache_read_tokens = None;
            }
            5 => {
                row.cost.as_mut().expect("terms").display_cost = Some("9007199254740993".into());
            }
            _ => {}
        }
        assert_eq!(
            tx.upsert_usage("chat-1", "shared", n, &row)?,
            if n == 1 {
                UsageWrite::Updated
            } else {
                UsageWrite::Inserted
            }
        );
        assert_eq!(
            tx.upsert_usage("chat-1", "shared", n, &row)?,
            UsageWrite::Duplicate
        );
    }
    tx.commit()?;
    drop(db);
    let query = |id: &str| Command::ReadUsageTotals {
        session_id: id.into(),
    };
    for _ in 0..2 {
        let server = LocalHistoryServer::desktop(&store)?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        assert!(matches!(
            client.command(&query("chat-4")),
            Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
        ));
        let Reply::UsageTotals { session_id, totals } = client.command(&query("chat-1"))? else {
            panic!("totals")
        };
        assert_eq!(session_id, "chat-1");
        assert_eq!(totals.request_count, WireU64(14));
        assert_eq!(totals.input_tokens, Some(WireU64(14 * u64::from(u32::MAX))));
        assert_eq!(totals.output_tokens, Some(WireU64(16)));
        assert_eq!(totals.cache_read_tokens, None);
        assert_eq!(totals.original.unknown_requests, WireU64(2));
        assert_eq!(totals.original.subtotals.len(), 1);
        assert_eq!(totals.original.subtotals[0].amount, "1.2");
        assert_eq!(totals.display.unknown_requests, WireU64(1));
        let amounts: Vec<_> = totals
            .display
            .subtotals
            .iter()
            .map(|s| {
                (
                    s.currency.as_str(),
                    &s.confidence,
                    s.request_count.0,
                    s.amount.as_str(),
                )
            })
            .collect();
        assert_eq!(
            amounts,
            [
                ("CNY", &Confidence::Reported, 1, "0.7"),
                (
                    "CNY",
                    &Confidence::Estimated,
                    11,
                    "9007199254740999.3000000000000000000000000001"
                ),
                ("USD", &Confidence::Estimated, 1, "0"),
            ]
        );
        let Reply::UsageTotals { totals, .. } = client.command(&query("chat-3"))? else {
            panic!("empty")
        };
        assert_eq!(totals.request_count, WireU64(0));
        assert!(totals.display.subtotals.is_empty());
        drop(client);
        server.shutdown()?;
    }
    Ok(())
}

#[test]
fn usage_pages_scope_cursors_and_preserve_legacy_snapshots_on_restart() -> Test {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let _private = private_fs::PrivateDir::ensure(&store)?;
    drop(flint_storage::History::open(&store)?);
    let db = rusqlite::Connection::open(store.join("history.sqlite3"))?;
    db.execute_batch(
        "CREATE TABLE desktop_sessions (id INTEGER PRIMARY KEY) STRICT;
         INSERT INTO desktop_sessions VALUES (1),(2),(3);",
    )?;
    // Interleave two sessions sharing a task name, before prefix audits existed.
    for (offset, chat, turn) in [(3, 1, 1), (2, 2, 1), (1, 1, 2), (0, 1, 3)] {
        let session = format!("chat-{chat}");
        let request = format!("legacy-{offset}");
        let usage = serde_json::json!({
            "request_id": request, "provider":"old", "model":"local", "role":"Planner",
            "confidence":"Reported", "input_tokens":12, "output_tokens":0,
            "cost":{"confidence":"Estimated","source":"desktop","price_version":"1",
                "currency":"USD","display_currency":"USD","exchange_rate":"1",
                "multiplier":"1.25","input_price":"0.00000001","display_cost":"0.00000000000015"}
        });
        db.execute("INSERT INTO turns VALUES (?1,?2,'q','a')", (&session, turn))?;
        db.execute(
            "INSERT INTO usage_snapshots (sequence,request_id,session_id,task_id,turn_no,snapshot_json)
             VALUES (?1,?2,?3,'shared',?4,?5)",
            (i64::MAX - offset, request, session, turn, usage.to_string()),
        )?;
    }
    drop(db);
    let read = |id: &str, before: Option<u64>, limit| Command::ReadUsage {
        session_id: id.into(),
        before_sequence: before.map(WireU64),
        limit,
    };
    let mut previous = None;
    for _ in 0..2 {
        let server = LocalHistoryServer::desktop(&store)?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let reply = client.command(&read("chat-1", None, 2))?;
        let encoded = serde_json::to_vec(&reply)?;
        if let Some(old) = &previous {
            assert_eq!(&encoded, old);
        }
        previous = Some(encoded);
        let Reply::UsagePage {
            session_id,
            records,
            next_before_sequence,
        } = reply
        else {
            panic!("usage page")
        };
        assert_eq!(session_id, "chat-1");
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].sequence, WireU64(i64::MAX as u64));
        assert_eq!(records[0].turn_no, 3);
        assert_eq!(records[0].usage.request_id, "legacy-0");
        assert_eq!(records[0].usage.role, ModelRole::Planner);
        assert_eq!(records[0].usage.output_tokens, Some(0));
        assert_eq!(records[0].usage.cache_read_tokens, None);
        assert!(records[0].prefix_changes.is_none());
        let cost = records[0].usage.cost.as_ref().expect("pinned price");
        assert_eq!(cost.input_price.as_deref(), Some("0.00000001"));
        assert_eq!(cost.display_cost.as_deref(), Some("0.00000000000015"));
        assert!(cost.price_effective_from_ms.is_none());
        assert_eq!(records[1].usage.request_id, "legacy-1");
        assert_eq!(next_before_sequence, Some(records[1].sequence));
        let before = next_before_sequence.map(|n| n.0);
        let Reply::UsagePage {
            records,
            next_before_sequence,
            ..
        } = client.command(&read("chat-1", before, 1))?
        else {
            panic!("older")
        };
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].usage.request_id, "legacy-3");
        assert_eq!(next_before_sequence, None);
        for query in [
            read("chat-1", Some(records[0].sequence.0), 2),
            read("chat-3", None, 32),
        ] {
            assert!(matches!(client.command(&query)?,
                Reply::UsagePage {records, next_before_sequence: None, ..} if records.is_empty()));
        }
        for invalid in [
            read("chat-01", None, 1),
            read("chat-4", None, 1),
            read("chat-1", None, 0),
            read("chat-1", None, 33),
            read("chat-1", Some(0), 1),
            read("chat-1", Some(42), 1),
            read("chat-1", Some(u64::MAX), 1),
            read("chat-2", before, 1),
        ] {
            assert!(matches!(
                client.command(&invalid),
                Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
            ));
        }
        drop(client);
        server.shutdown()?;
    }
    Ok(())
}

#[test]
fn session_export_pages_redact_prompts_answers_and_external_tools() -> Test {
    use flint_protocol::ExportFormat;
    use flint_storage::{Artifact, ArtifactKind, History};
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("store");
    let _private = private_fs::PrivateDir::ensure(&store)?;
    let mut db = History::open(&store)?;
    db.init_desktop()?;
    db.create_chat()?;
    let body = db.blobs().put_text([Ok(format!(
        "{}\n{}",
        "文".repeat(1800),
        concat!("pass", "word=hidden-tool")
    ))])?;
    let batch = db.begin()?;
    batch.add_turn(
        "chat-1",
        1,
        concat!("首句。说明\n", "Auth", "orization: hidden-user"),
        concat!("回答\n", "api_", "key=hidden-answer"),
    )?;
    batch.add_artifact(
        "chat-1",
        1,
        &Artifact {
            call_id: "tool".into(),
            kind: ArtifactKind::Tool,
            body,
        },
    )?;
    batch.add_turn("chat-1", 2, "追问", "结果")?;
    batch.commit()?;
    drop(db);
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    for format in [ExportFormat::Json, ExportFormat::Markdown] {
        let Reply::Exported {
            mut content,
            next_after: Some(1),
            through: 2,
        } = client.command(&Command::ExportSession {
            session_id: "chat-1".into(),
            format,
        })?
        else {
            panic!("first")
        };
        let Reply::Exported {
            content: rest,
            next_after: None,
            through: 2,
        } = client.command(&Command::ContinueExport {
            session_id: "chat-1".into(),
            format,
            after: 1,
            through: 2,
        })?
        else {
            panic!("end")
        };
        content.push_str(&rest);
        assert!(!content.contains("hidden-"));
        assert!(content.contains("首句") && content.contains("结果") && content.contains("文文文"));
        if matches!(format, ExportFormat::Json) {
            let value: serde_json::Value = serde_json::from_str(&content)?;
            assert_eq!(value["turns"][1]["turn_no"], 2);
            assert_eq!(value["title"], "首句");
        }
    }
    client.command(&Command::DeleteSession {
        session_id: "chat-1".into(),
    })?;
    assert!(
        History::read_only(&store)?
            .page("chat-1", None, 10)?
            .is_empty()
    );
    server.shutdown()?;
    Ok(())
}

#[test]
fn legacy_desktop_catalog_migrates_in_place_without_reassigning_chats() -> Test {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let _private = private_fs::PrivateDir::ensure(&store)?;
    drop(flint_storage::History::open(&store)?);
    let db = rusqlite::Connection::open(store.join("history.sqlite3"))?;
    db.execute_batch(
        "CREATE TABLE desktop_sessions (id INTEGER PRIMARY KEY) STRICT;
         CREATE TABLE desktop_choices (chat INTEGER PRIMARY KEY REFERENCES desktop_sessions(id) ON DELETE CASCADE,
            provider_id TEXT NOT NULL, model_id TEXT NOT NULL) STRICT;
         INSERT INTO desktop_sessions VALUES (1);
         INSERT INTO desktop_choices VALUES (1, 'p', 'm');",
    )?;
    drop(db);
    for _ in 0..2 {
        let server = LocalHistoryServer::desktop(&store)?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let Reply::Sessions { sessions, .. } = client.command(&Command::Sessions {
            before: None,
            archived: None,
        })?
        else {
            panic!("catalog")
        };
        assert_eq!(sessions.len(), 1);
        assert!(sessions[0].workspace_id.is_none());
        assert!(sessions[0].model == Some(reference("p", "m")));
        drop(client);
        server.shutdown()?;
    }
    Ok(())
}

#[test]
fn workspace_alias_only_changes_the_catalog_display_name() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("original");
    std::fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("private"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let add = Command::AddWorkspace {
        root_path: root.to_string_lossy().into_owned(),
    };
    let Reply::WorkspaceAdded { workspace } = client.command(&add)? else {
        panic!("workspace")
    };
    let rename = |alias| Command::RenameWorkspace {
        workspace_id: workspace.workspace_id,
        alias,
    };
    assert!(client.command(&rename(Some("x".repeat(65)))).is_err());
    for alias in [Some("工程".to_string()), None] {
        assert!(matches!(
            client.command(&rename(alias.clone()))?,
            Reply::Accepted {}
        ));
        let Reply::Sessions {
            workspaces: Some(projects),
            ..
        } = client.command(&Command::Sessions {
            before: None,
            archived: None,
        })?
        else {
            panic!("catalog")
        };
        assert_eq!(projects[0].alias, alias);
        assert_eq!(projects[0].name, "original");
        assert_eq!(projects[0].root_path, workspace.root_path);
        assert!(root.is_dir());
    }
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn approval_modes_are_isolated_per_session_and_survive_restart() -> Test {
    use flint_protocol::AgentMode;
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("store");
    let root = temp.path().join("project");
    std::fs::create_dir(&root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let Reply::WorkspaceAdded { workspace } = client.command(&Command::AddWorkspace {
        root_path: root.to_string_lossy().into_owned(),
    })?
    else {
        panic!("workspace")
    };
    let mut create = |workspace_id| -> Result<String, LocalIpcError> {
        let Reply::Created { session } = client.command(&Command::Create { workspace_id })? else {
            panic!("session")
        };
        assert_eq!(session.mode, None);
        Ok(session.session_id)
    };
    let a = create(Some(workspace.workspace_id))?;
    let b = create(Some(workspace.workspace_id))?;
    let unbound = create(None)?;
    let select = |id: &str, mode| Command::SelectMode {
        session_id: id.into(),
        mode,
    };
    for mode in [AgentMode::FullAuto, AgentMode::SandboxAuto, AgentMode::Plan] {
        assert!(matches!(
            client.command(&select(&unbound, mode)),
            Err(LocalIpcError::Backend(BackendError::Rejected { reason }))
                if reason == "此模式需要绑定工作区"
        ));
    }
    client.command(&select(&unbound, AgentMode::Ask))?;
    client.command(&select(&a, AgentMode::SandboxAuto))?;
    client.command(&select(&b, AgentMode::SandboxAuto))?;
    client.command(&select(&a, AgentMode::FullAuto))?;
    let check_catalog = |client: &mut LocalHistoryClient| -> Test {
        let Reply::Sessions { sessions, .. } = client.command(&Command::Sessions {
            before: None,
            archived: None,
        })?
        else {
            panic!("catalog")
        };
        let mode = |id: &str| {
            sessions
                .iter()
                .find(|s| s.session_id == id)
                .and_then(|s| s.mode)
        };
        assert_eq!(mode(&a), Some(AgentMode::FullAuto));
        assert_eq!(mode(&b), Some(AgentMode::SandboxAuto));
        assert_eq!(mode(&unbound), Some(AgentMode::Ask));
        Ok(())
    };
    check_catalog(&mut client)?;
    drop(client);
    server.shutdown()?;

    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    check_catalog(&mut client)?;
    assert!(matches!(
        client.command(&Command::Send {
            session_id: b.clone(),
            mode: Some(AgentMode::FullAuto),
            turn_id: "stale".into(),
            role: ModelRole::Executor,
            prompt: "check".into(),
        }),
        Err(LocalIpcError::Backend(BackendError::Rejected { reason }))
            if reason == "会话权限已变化，请刷新后重试"
    ));
    check_catalog(&mut client)?;
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn workspace_chats_restore_choices_and_use_only_their_current_rules_and_quote() -> Test {
    use flint_protocol::ReasoningEffort;
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    client.command(&configure(
        format!("http://{}/v1", listener.local_addr()?),
        Some(credential()),
    ))?;
    let mut configured = model("p", "gpt-4o", true);
    if let Command::SaveModel { model } = &mut configured {
        // An explicit switch takes precedence even if old overrides are present.
        model.custom_pricing = Some(false);
    }
    client.command(&configured)?;
    let choice = |effort| ModelRef {
        reasoning_effort: Some(effort),
        ..reference("p", "gpt-4o")
    };
    client.command(&Command::SetRouting {
        routing: RoleRouting {
            executor: Some(choice(ReasoningEffort::Low)),
            ..RoleRouting::default()
        },
    })?;
    let mut chats = Vec::new();
    for name in ["工程一", "工程二"] {
        let project = temp.path().join(name);
        std::fs::create_dir(&project)?;
        std::fs::write(project.join("AGENTS.md"), name)?;
        let add = Command::AddWorkspace {
            root_path: project.to_string_lossy().into_owned(),
        };
        let Reply::WorkspaceAdded { workspace } = client.command(&add)? else {
            panic!("workspace")
        };
        assert_eq!(workspace.name, name);
        let workspace_id = workspace.workspace_id;
        assert!(
            matches!(client.command(&add)?, Reply::WorkspaceAdded { workspace } if workspace.workspace_id == workspace_id)
        );
        let Reply::Created { session } = client.command(&Command::Create {
            workspace_id: Some(workspace_id),
        })?
        else {
            panic!("chat")
        };
        assert_eq!(session.workspace_id, Some(workspace_id));
        chats.push(session.session_id);
    }
    assert!(
        client
            .command(&Command::Create {
                workspace_id: Some(999)
            })
            .is_err()
    );
    client.command(&Command::SelectModel {
        session_id: chats[0].clone(),
        model: Some(choice(ReasoningEffort::XHigh)),
    })?;
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let Reply::Sessions {
        workspaces,
        sessions,
        ..
    } = client.command(&Command::Sessions {
        before: None,
        archived: None,
    })?
    else {
        panic!("sessions")
    };
    let projects = workspaces.expect("projects");
    assert_eq!(projects.len(), 2);
    assert_eq!(sessions[1].workspace_id, Some(projects[1].workspace_id));
    assert!(sessions[1].model == Some(choice(ReasoningEffort::XHigh)));
    assert!(matches!(
        client.command(&Command::WorkspaceStatus {
            workspace_id: projects[0].workspace_id
        })?,
        Reply::WorkspaceStatus {
            branch: None,
            direct: Some(true)
        }
    ));
    let first_rules = temp.path().join("工程一/AGENTS.md");
    std::fs::write(&first_rules, "新规则")?;
    let worker = thread::spawn(move || {
        for (rules, effort) in [("新规则", "xhigh"), ("工程二", "low")] {
            let (mut stream, _) = listener.accept().expect("loopback");
            let body: serde_json::Value =
                serde_json::from_slice(&read_request(&mut stream)).expect("body");
            assert_eq!(body["reasoning_effort"], effort);
            assert_eq!(
                body["messages"],
                serde_json::json!([{"role":"system","content":rules},{"role":"user","content":"问题"}])
            );
            let response = String::from_utf8(full_body()).expect("stream").replace(
                r#""prompt_tokens":12"#,
                r#""prompt_tokens":12,"prompt_tokens_details":{"cached_tokens":4}"#,
            );
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", response.len(), response).expect("response");
        }
    });
    for id in &chats {
        client.command(&send(id, "first", "问题"))?;
        let mut cursor = SessionCursor {
            session_id: id.to_owned(),
            after: None,
        };
        let mut measured = false;
        until(&mut client, &mut cursor, |payload| {
            if let Payload::UsageUpdated { usage } = payload {
                let quote = usage.cost.expect("reference");
                assert_eq!(quote.source, "flint-reference");
                assert_eq!(quote.multiplier, "1");
                assert_eq!(quote.display_cost.as_deref(), Some("0.000065"));
                measured = true;
                return false;
            }
            matches!(
                payload,
                Payload::TaskStateChanged {
                    state: TaskState::Completed
                }
            )
        })?;
        assert!(measured);
    }
    worker.join().expect("requests");
    std::fs::write(&first_rules, vec![b'x'; 65537])?;
    assert!(matches!(
        client.command(&send(&chats[0], "oversize", "test")),
        Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
    ));
    std::fs::remove_file(&first_rules)?;
    std::fs::hard_link(temp.path().join("工程二/AGENTS.md"), &first_rules)?;
    assert!(matches!(
        client.command(&send(&chats[0], "link", "test")),
        Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
    ));
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn desktop_input_tier_pins_both_rates_before_dispatch_and_replays_once() -> Test {
    use flint_protocol::InputPriceTier;

    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    client.command(&configure(
        format!("http://{}/v1", listener.local_addr()?),
        Some(credential()),
    ))?;
    let tier = |price: &str| InputPriceTier {
        starts_at: 200,
        input_price: Some(price.into()),
        output_price: Some("8".into()),
        cache_read_price: Some("1".into()),
        cache_write_price: Some("3".into()),
    };
    let save = |enabled, rule| {
        let Command::SaveModel { mut model } = model("p", "local", true) else {
            unreachable!()
        };
        model.custom_pricing = enabled;
        model.cache_read_price = Some("0.5".into());
        model.input_tier = Some(Box::new(rule));
        Command::SaveModel { model }
    };
    let on = Some(true);
    client.command(&save(on, tier("5")))?;
    for invalid in [
        save(None, tier("5")),
        save(Some(false), tier("5")),
        save(
            on,
            InputPriceTier {
                starts_at: 0,
                ..tier("5")
            },
        ),
        save(
            on,
            InputPriceTier {
                starts_at: 200,
                input_price: None,
                output_price: None,
                cache_read_price: None,
                cache_write_price: None,
            },
        ),
        save(on, tier("-1")),
        save(on, tier("0.000000001")),
        save(on, tier("1000000")),
        save(
            on,
            InputPriceTier {
                cache_write_price: Some("1e2".into()),
                ..tier("5")
            },
        ),
    ] {
        assert!(matches!(
            client.command(&invalid),
            Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
        ));
    }
    client.command(&route(None))?;
    client.command(&Command::Create { workspace_id: None })?;
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let Reply::Sessions { settings, .. } = client.command(&Command::Sessions {
        before: None,
        archived: None,
    })?
    else {
        panic!("catalog")
    };
    assert_eq!(settings.models[0].input_tier.as_deref(), Some(&tier("5")));
    let mut cursor = SessionCursor {
        session_id: "chat-1".into(),
        after: None,
    };
    let mut measured = Vec::new();
    listener.set_nonblocking(true)?;
    for (turn, input, price, original, display) in [
        ("first", 180, "5", "0.000256", "0.00032"),
        ("boundary", 200, "5", "0.000712", "0.00089"),
        ("repriced", 200, "9", "0.001192", "0.00149"),
    ] {
        client.command(&send("chat-1", turn, "check"))?;
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        && std::time::Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(e) => return Err(e.into()),
            }
        };
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(8)))?;
        let body: serde_json::Value = serde_json::from_slice(&read_request(&mut stream))?;
        assert_eq!(body["model"], "local");
        if turn == "boundary" {
            // The request is already at the provider, but usage is still unknown.
            client.command(&save(on, tier("9")))?;
        }
        let response = String::from_utf8(full_body())?.replace(
            r#""prompt_tokens":12"#,
            &format!(r#""prompt_tokens":{input},"prompt_tokens_details":{{"cached_tokens":80}}"#),
        );
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            response.len(),
            response
        )?;
        drop(stream);
        let mut report = None;
        until(&mut client, &mut cursor, |payload| match payload {
            Payload::UsageUpdated { usage } => {
                report = Some(usage);
                false
            }
            Payload::TaskStateChanged {
                state: TaskState::Completed,
            } => true,
            _ => false,
        })?;
        let usage = report.expect("measured");
        assert_eq!(usage.input_tokens, Some(input));
        assert_eq!(usage.uncached_tokens, Some(input - 80));
        let cost = usage.cost.as_ref().expect("quote");
        assert_eq!(cost.input_price.as_deref(), Some("2"));
        assert_eq!(cost.input_tier.as_deref(), Some(&tier(price)));
        assert_eq!(
            cost.original_cost
                .as_deref()
                .expect("original")
                .trim_end_matches('0'),
            original
        );
        assert_eq!(
            cost.display_cost
                .as_deref()
                .expect("display")
                .trim_end_matches('0'),
            display
        );
        measured.push(*usage);
    }
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    for _ in 0..2 {
        let Reply::UsagePage { records, .. } = client.command(&Command::ReadUsage {
            session_id: "chat-1".into(),
            before_sequence: None,
            limit: 12,
        })?
        else {
            panic!("bill")
        };
        assert!(
            records
                .iter()
                .map(|entry| &entry.usage)
                .eq(measured.iter().rev())
        );
        let Reply::UsageTotals { totals, .. } = client.command(&Command::ReadUsageTotals {
            session_id: "chat-1".into(),
        })?
        else {
            panic!("totals")
        };
        assert_eq!(totals.request_count, WireU64(3));
        assert_eq!(totals.original.subtotals[0].amount, "0.00216");
        assert_eq!(totals.display.subtotals[0].amount, "0.0027");
    }
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn desktop_pipe_admits_once_reconnects_carries_context_and_cancels() -> Test {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let Reply::Created { session } = client.command(&Command::Create { workspace_id: None })?
    else {
        panic!("create")
    };
    let id = session.session_id;
    assert!(client.command(&send(&id, "first", "hello")).is_err());
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let worker = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("first");
        let body = read_request(&mut stream);
        assert!(body.len() > 1024);
        let response = full_body();
        write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",response.len()).expect("headers");
        stream.write_all(&response).expect("answer");
        drop(stream);
        let (mut stream, _) = listener.accept().expect("second");
        let data: serde_json::Value =
            serde_json::from_slice(&read_request(&mut stream)).expect("request");
        assert_eq!(data["messages"][1]["role"], "assistant");
        assert_eq!(data["messages"][1]["content"], "你好");
        assert_eq!(data["messages"][2]["content"], "继续");
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n").expect("fragment");
        stream
            .set_read_timeout(Some(Duration::from_secs(8)))
            .expect("timeout");
        let mut byte = [0];
        match std::io::Read::read(&mut stream, &mut byte) {
            Ok(count) => assert_eq!(count, 0),
            Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset),
        }
    });
    assert!(
        client
            .command(&configure(
                "http://example.invalid".into(),
                Some(credential())
            ))
            .is_err()
    );
    let configured = client.command(&configure(base.clone(), Some(credential())))?;
    assert!(!serde_json::to_string(&configured)?.contains(&credential()));
    assert!(
        client
            .command(&configure("https://other.invalid".into(), None))
            .is_err()
    );
    client.command(&configure(base, None))?;
    client.command(&model("p", "local", true))?;
    client.command(&route(None))?;
    // Prove the key can actually be unsealed after a fresh daemon start.
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let first = send(&id, "first", &"大".repeat(21000));
    client.command(&first)?;
    drop(client);
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let mut cursor = SessionCursor {
        session_id: id.clone(),
        after: Some(WireU64(0)),
    };
    let mut measured = false;
    until(&mut client, &mut cursor, |payload| {
        if let Payload::UsageUpdated { usage } = payload {
            assert_eq!(usage.cost.expect("terms").multiplier, "1.25");
            assert_eq!(usage.context_limit, Some(8192));
            measured = true;
            return false;
        }
        matches!(
            payload,
            Payload::TaskStateChanged {
                state: TaskState::Completed
            }
        )
    })?;
    assert!(measured);
    assert!(matches!(
        client.command(&first),
        Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
    ));
    client.command(&send(&id, "second", "继续"))?;
    until(
        &mut client,
        &mut cursor,
        |p| matches!(p,Payload::TextDelta{text} if text=="partial"),
    )?;
    assert!(
        client
            .command(&Command::Cancel {
                session_id: id.clone(),
                task_id: "first".into()
            })
            .is_err()
    );
    client.command(&Command::Cancel {
        session_id: id.clone(),
        task_id: "second".into(),
    })?;
    until(&mut client, &mut cursor, |p| {
        matches!(
            p,
            Payload::TaskStateChanged {
                state: TaskState::Cancelled
            }
        )
    })?;
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let Reply::Sessions {
        sessions, settings, ..
    } = client.command(&Command::Sessions {
        before: None,
        archived: None,
    })?
    else {
        panic!("sessions")
    };
    assert_eq!(settings.providers.len(), 1);
    assert_eq!(
        settings.models[0].cache_read_price.as_deref(),
        Some("0.00000001")
    );
    assert!(settings.routing.executor == Some(reference("p", "local")));
    assert_eq!(sessions[0].session_id, id);
    assert!(sessions[0].after.0 > 0);
    let page: HistoryPage =
        serde_json::from_slice(&client.query(&serde_json::to_vec(&HistoryQuery {
            session_id: id,
            before: None,
            limit: 2,
        })?)?)?;
    assert_eq!(page.turns[1].assistant_text, "你好");
    assert_eq!(
        page.turns[0].ask_state,
        Some(flint_protocol::AskState::Cancelled)
    );
    server.shutdown()?;
    Ok(())
}

#[test]
fn desktop_paginates_empty_sessions_and_keeps_role_routes_independent() -> Test {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    for _ in 0..51 {
        client.command(&Command::Create { workspace_id: None })?;
    }
    client.command(&configure(
        "https://example.invalid/v1".into(),
        Some(credential()),
    ))?;
    let mut other = configure("https://example.invalid".into(), Some(credential()));
    if let Command::SaveProvider { provider, .. } = &mut other {
        provider.format = ByokFormat::Anthropic;
        provider.id = "second".into();
    }
    client.command(&other)?;
    client.command(&model("p", "local", true))?;
    client.command(&model("second", "local", true))?;
    client.command(&route(Some(reference("second", "local"))))?;
    let Reply::Sessions {
        sessions,
        next_before,
        settings,
        ..
    } = client.command(&Command::Sessions {
        before: None,
        archived: None,
    })?
    else {
        panic!("missing catalog")
    };
    assert_eq!(sessions.len(), 50);
    assert_eq!(sessions[0].session_id, "chat-51");
    assert_eq!(next_before, Some(2));
    assert_eq!(settings.providers.len(), 2);
    assert_eq!(settings.models.len(), 2);
    assert!(settings.routing.planner == Some(reference("second", "local")));
    client.command(&Command::RemoveProvider {
        provider_id: "second".into(),
    })?;
    let Reply::Sessions {
        sessions,
        next_before,
        settings,
        ..
    } = client.command(&Command::Sessions {
        before: next_before,
        archived: None,
    })?
    else {
        panic!("missing second page")
    };
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, "chat-1");
    assert_eq!(next_before, None);
    assert_eq!(settings.providers.len(), 1);
    assert_eq!(settings.models.len(), 1);
    assert!(settings.routing.planner.is_none());
    assert!(settings.routing.executor == Some(reference("p", "local")));
    assert!(client.command(&send("chat-52", "bad", "ignored")).is_err());
    server.shutdown()?;
    Ok(())
}

#[test]
fn desktop_parallel_chats_pin_routes_and_cancel_independently() -> Test {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    for _ in 0..5 {
        client.command(&Command::Create { workspace_id: None })?;
    }
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    client.command(&configure(
        format!("http://{}/v1", listener.local_addr()?),
        Some(credential()),
    ))?;
    client.command(&model("p", "local", true))?;
    client.command(&model("p", "other", true))?;
    client.command(&route(Some(reference("p", "other"))))?;
    let choice = Command::SelectModel {
        session_id: "chat-1".into(),
        model: Some(reference("p", "other")),
    };
    client.command(&choice)?;
    client.command(&Command::SetWidths {
        left_width: 345,
        right_width: 410,
    })?;
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let Reply::Sessions {
        sessions, settings, ..
    } = client.command(&Command::Sessions {
        before: None,
        archived: None,
    })?
    else {
        panic!("catalog")
    };
    assert_eq!((settings.left_width, settings.right_width), (345, 410));
    assert!(sessions[4].model == Some(reference("p", "other")));
    let peer = thread::spawn(move || {
        let mut streams = Vec::new();
        for _ in 0..4 {
            let (mut stream, _) = listener.accept().expect("accept");
            let data: serde_json::Value =
                serde_json::from_slice(&read_request(&mut stream)).expect("body");
            let expected = if data["messages"][0]["content"] == "chat-1" {
                "other"
            } else {
                "local"
            };
            assert_eq!(data["model"], expected);
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n").expect("partial");
            streams.push((expected, stream));
        }
        let (_, cancelled) = streams
            .iter_mut()
            .find(|(name, _)| *name == "other")
            .expect("override");
        cancelled
            .set_read_timeout(Some(Duration::from_secs(8)))
            .expect("deadline");
        match std::io::Read::read(cancelled, &mut [0]) {
            Ok(n) => assert_eq!(n, 0),
            Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset),
        }
        for (_, mut stream) in streams.into_iter().filter(|(name, _)| *name == "local") {
            stream.write_all(&full_body()).expect("finish");
        }
    });
    for i in 1..=4 {
        let session = format!("chat-{i}");
        client.command(&send(&session, "shared", &session))?;
    }
    assert!(
        client
            .command(&send("chat-1", "duplicate", "again"))
            .is_err()
    );
    assert!(client.command(&send("chat-5", "overflow", "wait")).is_err());
    let mut cursor = SessionCursor {
        session_id: "chat-1".into(),
        after: None,
    };
    until(&mut client, &mut cursor, |p| {
        matches!(p, Payload::TextDelta { .. })
    })?;
    client.command(&model("p", "other", false))?;
    assert!(client.command(&choice).is_err());
    assert!(
        client
            .command(&route(Some(reference("p", "other"))))
            .is_err()
    );
    client.command(&Command::Cancel {
        session_id: "chat-1".into(),
        task_id: "shared".into(),
    })?;
    until(&mut client, &mut cursor, |p| {
        matches!(
            p,
            Payload::TaskStateChanged {
                state: TaskState::Cancelled
            }
        )
    })?;
    for i in 2..=4 {
        let mut cursor = SessionCursor {
            session_id: format!("chat-{i}"),
            after: None,
        };
        until(&mut client, &mut cursor, |p| {
            matches!(
                p,
                Payload::TaskStateChanged {
                    state: TaskState::Completed
                }
            )
        })?;
    }
    peer.join().expect("parallel responses");
    let Reply::Sessions {
        sessions, settings, ..
    } = client.command(&Command::Sessions {
        before: None,
        archived: None,
    })?
    else {
        panic!("catalog")
    };
    assert!(sessions[4].model.is_none());
    assert!(settings.routing.planner.is_none());
    assert!(settings.routing.executor == Some(reference("p", "local")));
    server.shutdown()?;
    Ok(())
}

#[test]
fn desktop_probe_returns_only_status_and_rejects_redirects() -> Test {
    let temp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&temp.path().join("private"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    client.command(&configure(
        format!("http://{}/v1/chat/completions", listener.local_addr()?),
        Some(credential()),
    ))?;
    let peer = thread::spawn(move || {
        for status in [200, 401, 302] {
            let (mut stream, _) = listener.accept().expect("connect");
            let mut headers = String::new();
            let mut reader = std::io::BufReader::new(&mut stream);
            while !headers.ends_with("\r\n\r\n") {
                assert!(std::io::BufRead::read_line(&mut reader, &mut headers).expect("read") > 0);
            }
            assert!(headers.starts_with("GET /v1/models "));
            assert!(headers.contains(&credential()));
            write!(
                stream,
                "HTTP/1.1 {status} status\r\nLocation: /other\r\nConnection: close\r\n\r\n{}",
                credential()
            )
            .expect("status");
        }
    });
    for expected in [200, 401, 302] {
        let reply = client.command(&Command::TestProvider {
            provider_id: "p".into(),
        })?;
        assert!(!serde_json::to_string(&reply)?.contains(&credential()));
        assert!(matches!(reply,Reply::ProviderStatus{status} if status==expected));
    }
    peer.join().expect("probe");
    server.shutdown()?;
    Ok(())
}

#[cfg(windows)]
#[test]
fn desktop_saves_loopback_provider_on_first_start_and_reopens_store() -> Test {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("Flint");
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let url = format!("http://{}/v1", listener.local_addr()?);
    for first_start in [true, false] {
        let server = LocalHistoryServer::desktop(&store)?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let reply = if first_start {
            client.command(&configure(url.clone(), Some(credential())))?
        } else {
            client.command(&Command::Sessions {
                before: None,
                archived: None,
            })?
        };
        assert!(!serde_json::to_string(&reply)?.contains(&credential()));
        let settings = match reply {
            Reply::Settings { settings } if first_start => settings,
            Reply::Sessions { settings, .. } if !first_start => settings,
            _ => panic!("unexpected desktop reply"),
        };
        assert_eq!(settings.providers.len(), 1);
        assert_eq!(settings.providers[0].base_url, url);
        drop(client);
        server.shutdown()?;
    }
    Ok(())
}

#[test]
fn desktop_fetch_models_parses_remote_catalog_without_leaking_key() -> Test {
    let temp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&temp.path().join("private"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    client.command(&configure(
        format!("http://{}/v1", listener.local_addr()?),
        Some(credential()),
    ))?;
    let peer = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("connect");
        let mut headers = String::new();
        let mut reader = std::io::BufReader::new(&mut stream);
        while !headers.ends_with("\r\n\r\n") {
            assert!(std::io::BufRead::read_line(&mut reader, &mut headers).expect("read") > 0);
        }
        assert!(headers.starts_with("GET /v1/models "));
        assert!(headers.contains(&credential()));
        let body = r#"{"data":[{"id":"gpt-6.3-astra"},{"id":"deepseek-v4","display_name":"DeepSeek V4"},{"id":"gpt-6.3-astra"}]}"#;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .expect("models");
    });
    let reply = client.command(&Command::FetchModels {
        provider_id: "p".into(),
    })?;
    assert!(!serde_json::to_string(&reply)?.contains(&credential()));
    match reply {
        Reply::Models { models } => {
            assert_eq!(models.len(), 2);
            assert_eq!(models[0].model_id, "deepseek-v4");
            assert_eq!(models[0].display_name, "DeepSeek V4");
            assert_eq!(models[1].model_id, "gpt-6.3-astra");
            assert_eq!(models[1].display_name, "gpt-6.3-astra");
        }
        _ => panic!("expected Models reply"),
    }
    peer.join().expect("fetch");
    server.shutdown()?;
    Ok(())
}

#[test]
fn workspace_runtime_environment_round_trips_rejects_invalid_values_and_restarts() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    std::fs::create_dir(&root)?;
    let store = temp.path().join("store");
    let environment = WorkspaceRuntimeEnv::Docker {
        image: "ubuntu:24.04".into(),
        network_disabled: true,
        read_only_rootfs: true,
    };

    let mut workspace_id = 0;
    for first_start in [true, false] {
        let server = LocalHistoryServer::desktop(&store)?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        if first_start {
            let Reply::WorkspaceAdded { workspace } = client.command(&Command::AddWorkspace {
                root_path: root.to_string_lossy().into_owned(),
            })?
            else {
                panic!("workspace")
            };
            workspace_id = workspace.workspace_id;
        }
        let Reply::WorkspaceRuntimeEnv { env, .. } =
            client.command(&Command::GetWorkspaceRuntimeEnv { workspace_id })?
        else {
            panic!("runtime environment")
        };
        if first_start {
            assert_eq!(env, WorkspaceRuntimeEnv::Native);
            assert!(matches!(
                client.command(&Command::GetWorkspaceRuntimeEnv {
                    workspace_id: u32::MAX
                }),
                Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
            ));
            let wsl = WorkspaceRuntimeEnv::Wsl2 {
                distro: "Ubuntu".into(),
            };
            #[cfg(windows)]
            assert!(matches!(
                client.command(&Command::SetWorkspaceRuntimeEnv { workspace_id, env: wsl.clone() })?,
                Reply::WorkspaceRuntimeEnv { workspace_id: id, env } if id == workspace_id && env == wsl
            ));
            #[cfg(not(windows))]
            assert!(matches!(
                client.command(&Command::SetWorkspaceRuntimeEnv {
                    workspace_id,
                    env: wsl
                }),
                Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
            ));
            let Reply::WorkspaceRuntimeEnv { env, .. } =
                client.command(&Command::SetWorkspaceRuntimeEnv {
                    workspace_id,
                    env: environment.clone(),
                })?
            else {
                panic!("saved runtime environment")
            };
            assert_eq!(env, environment);
            // A named entry is enough to exercise the guard without Docker.
            std::fs::write(root.join("docker.sock"), [])?;
            assert!(matches!(
                client.command(&Command::SetWorkspaceRuntimeEnv {
                    workspace_id,
                    env: WorkspaceRuntimeEnv::Docker {
                        image: "debian".into(),
                        network_disabled: false,
                        read_only_rootfs: false,
                    },
                }),
                Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
            ));
            std::fs::remove_file(root.join("docker.sock"))?;
            let other = temp.path().join("other,project");
            std::fs::create_dir(&other)?;
            let Reply::WorkspaceAdded { workspace } = client.command(&Command::AddWorkspace {
                root_path: other.to_string_lossy().into_owned(),
            })?
            else {
                panic!("second workspace")
            };
            assert!(matches!(
                client.command(&Command::SetWorkspaceRuntimeEnv {
                    workspace_id: workspace.workspace_id,
                    env: environment.clone(),
                }),
                Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
            ));
            assert!(matches!(
                client.command(&Command::GetWorkspaceRuntimeEnv {
                    workspace_id: workspace.workspace_id
                })?,
                Reply::WorkspaceRuntimeEnv {
                    env: WorkspaceRuntimeEnv::Native,
                    ..
                }
            ));
            for env in [
                WorkspaceRuntimeEnv::Wsl2 {
                    distro: "Ubuntu/name".into(),
                },
                WorkspaceRuntimeEnv::Docker {
                    image: "--privileged".into(),
                    network_disabled: true,
                    read_only_rootfs: false,
                },
            ] {
                assert!(matches!(
                    client.command(&Command::SetWorkspaceRuntimeEnv { workspace_id, env }),
                    Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
                ));
            }
        } else {
            assert_eq!(env, environment);
        }
        drop(client);
        server.shutdown()?;
    }
    Ok(())
}
