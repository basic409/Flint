//! Exercise the actual desktop IPC and persisted FTS catalog without a provider.
use flint_daemon::{LocalHistoryClient, LocalHistoryServer, LocalIpcError};
use flint_protocol::{BackendError, DesktopCommand as Command, DesktopReply as Reply};
use flint_storage::History;

type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn searches_and_tags_survive_restart_and_follow_session_lifecycle() -> Test {
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
    let store = root.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let project = root.path().join("project");
    std::fs::create_dir(&project)?;
    let Reply::WorkspaceAdded { workspace } = client.command(&Command::AddWorkspace {
        root_path: project.to_string_lossy().into_owned(),
    })?
    else {
        return Err("missing workspace".into());
    };
    let workspace_id = Some(workspace.workspace_id);
    let Reply::Created { session } = client.command(&Command::Create { workspace_id })? else {
        return Err("missing session".into());
    };
    let id = session.session_id;
    let Reply::Created { session: other } =
        client.command(&Command::Create { workspace_id: None })?
    else {
        return Err("missing other session".into());
    };
    {
        let mut db = History::open(&store)?;
        let batch = db.begin()?;
        batch.add_turn(&id, 1, "会话检索", "needle 中文测试")?;
        batch.add_turn(&other.session_id, 1, "另一会话", "needle")?;
        batch.commit()?;
    }
    for command in [
        Command::RenameSession {
            session_id: id.clone(),
            title: "项目笔记".into(),
        },
        Command::SetSessionTags {
            session_id: id.clone(),
            tags: vec!["  项目   A ".into(), "项目 A".into()],
        },
        Command::PinSession {
            session_id: id.clone(),
            pinned: true,
        },
        Command::ArchiveSession {
            session_id: id.clone(),
            archived: true,
        },
    ] {
        assert!(matches!(client.command(&command)?, Reply::Accepted {}));
    }
    drop(client);
    server.shutdown()?;

    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let list = Command::ListSessionTags { workspace_id };
    assert!(matches!(client.command(&list)?, Reply::SessionTags {tags} if tags == ["项目 A"]));
    assert!(
        matches!(client.command(&Command::Sessions {archived: Some(true), before: None})?,
        Reply::Sessions {sessions,..} if sessions.iter().any(|s| s.session_id==id && s.tags.as_ref().is_some_and(|tags| tags == &["项目 A"])))
    );
    let search = |query: &str| Command::SearchSessions {
        query: query.into(),
        workspace_id,
        tag: Some("项目 A".into()),
        pinned_only: true,
        limit: 10,
    };
    let Reply::SessionSearchResults { results } = client.command(&search("needle*"))? else {
        return Err("missing results".into());
    };
    assert_eq!(results.len(), 1);
    let hit = &results[0];
    assert_eq!(hit.session_id, id);
    assert!(hit.pinned && hit.archived);
    assert_eq!(hit.tags, ["项目 A"]);
    assert_eq!(hit.workspace_id, workspace_id);
    assert_eq!(hit.match_offset, 5);
    assert!(hit.snippet.contains("\x02needle\x03"));
    assert!(matches!(client.command(&search("项目笔记"))?,
        Reply::SessionSearchResults {results} if results.len()==1 && results[0].turn_no==0));
    assert!(matches!(client.command(&search("needle\" OR \"笔记"))?,
        Reply::SessionSearchResults {results} if results.is_empty()));
    for invalid in [
        search(" "),
        Command::SetSessionTags {
            session_id: id.clone(),
            tags: vec!["长".repeat(25)],
        },
        Command::SetSessionTags {
            session_id: "chat-999".into(),
            tags: vec![],
        },
    ] {
        assert!(matches!(
            client.command(&invalid),
            Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
        ));
    }
    assert!(matches!(client.command(&search("中文"))?,
        Reply::SessionSearchResults {results} if results.len()==1));
    client.command(&Command::DeleteSession { session_id: id })?;
    assert!(matches!(client.command(&list)?, Reply::SessionTags {tags} if tags.is_empty()));
    assert!(matches!(client.command(&Command::SearchSessions{
        query:"needle".into(), workspace_id:None, tag:None, pinned_only:false, limit:10
    })?,Reply::SessionSearchResults{results} if results.len()==1 && results[0].session_id==other.session_id));
    drop(client);
    server.shutdown()?;
    Ok(())
}
