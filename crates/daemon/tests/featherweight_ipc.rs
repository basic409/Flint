#[path = "../../storage/tests/support/perf.rs"]
mod perf;

use flint_daemon::{LocalHistoryClient, LocalHistoryServer};
use flint_protocol::{
    DesktopCommand, DesktopReply, EventQuery, HistoryPage, HistoryQuery, WireU64,
};
use perf::{CHAT, Test, measure, seed};

#[test]
fn desktop_reads_notice_other_writers_and_keep_blobs_bounded() -> Test {
    const CHILD: &str = "FLINT_TEST_BUDGET_WRITER";
    if std::env::var_os(CHILD).is_some() {
        let db = rusqlite::Connection::open_with_flags(
            "history.sqlite3",
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        assert_eq!(db.execute(
            "UPDATE usage_snapshots SET snapshot_json=json_set(snapshot_json,'$.cost.confidence','Unknown')
             WHERE request_id='chat-1:500'",
            [],
        )?, 1);
        return Ok(());
    }
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let _private = private_fs::PrivateDir::ensure(&store)?;
    seed(&store)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let budget = DesktopCommand::GetBudgetSummary {
        session_id: Some(CHAT.into()),
    };
    let mut read = || {
        let DesktopReply::BudgetSummary { summary, .. } = client.command(&budget).expect("budget")
        else {
            panic!("expected budget")
        };
        summary
    };
    let first = read();
    assert_eq!(first.session_usd_micros, WireU64(125250));
    assert_eq!(read(), first);
    let status = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", std::thread::current().name().ok_or("test name")?])
        .current_dir(&store)
        .env(CHILD, "1")
        .status()?;
    assert!(status.success());
    let partial = read();
    assert_eq!(partial.session_usd_micros, WireU64(124750));
    assert!(partial.session_has_unknown_cost);
    assert!(!partial.daily_has_unknown_cost);
    assert_eq!(read(), partial);
    let db = rusqlite::Connection::open(store.join("history.sqlite3"))?;
    db.execute_batch(
        "BEGIN;
         UPDATE usage_snapshots SET snapshot_json='{}' WHERE request_id='chat-1:499'",
    )?;
    assert_eq!(read(), partial);
    db.execute_batch("ROLLBACK")?;
    assert_eq!(read(), partial);
    db.execute(
        "UPDATE usage_snapshots SET snapshot_json=json_set(snapshot_json,
            '$.cost.display_cost','1','$.cost.confidence','Estimated')
        WHERE request_id='chat-1:500'",
        [],
    )?;
    let restored = read();
    assert_eq!(restored.session_usd_micros, WireU64(1124750));
    assert!(!restored.session_has_unknown_cost);
    db.execute(
        "UPDATE usage_snapshots SET snapshot_json=json_set(snapshot_json,'$.request_id','wrong')
        WHERE request_id='chat-1:500'",
        [],
    )?;
    assert!(client.command(&budget).is_err());
    let read = |session: &str, offset| DesktopCommand::ReadArtifact {
        session_id: session.into(),
        turn_id: "turn-500".into(),
        call_id: "large".into(),
        offset,
    };
    let DesktopReply::ArtifactPage { text, next_offset } = client.command(&read(CHAT, 0))? else {
        panic!("expected artifact")
    };
    assert_eq!(text.len(), 16384);
    assert_eq!(next_offset, Some(16384));
    assert!(client.command(&read("chat-2", 16384)).is_err());
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
#[ignore = "offline latency report: run with --ignored --nocapture --test-threads=1"]
fn desktop_latency() -> Test {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("private");
    let _private = private_fs::PrivateDir::ensure(&store)?;
    seed(&store)?;
    measure("desktop/reopen", 41, || {
        LocalHistoryServer::desktop(&store).expect("start")
    });
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let sessions = DesktopCommand::Sessions {
        before: None,
        archived: None,
    };
    let DesktopReply::Sessions {
        sessions: chats,
        workspaces: Some(projects),
        ..
    } = client.command(&sessions)?
    else {
        panic!("missing catalog")
    };
    assert_eq!((chats.len(), projects.len()), (50, 32));
    assert_eq!(projects.iter().filter(|p| p.cli.is_some()).count(), 16);
    let query = serde_json::to_vec(&HistoryQuery {
        session_id: CHAT.into(),
        before: None,
        limit: 50,
    })?;
    let bytes = client.query(&query)?;
    let page: HistoryPage = serde_json::from_slice(&bytes)?;
    assert_eq!(page.turns.len(), 50);
    assert!(bytes.len() < 64 * 1024);
    println!(
        "history response={} bytes, external artifact={} bytes",
        bytes.len(),
        perf::BLOB_BYTES
    );
    let replay = serde_json::to_vec(&EventQuery {
        session_id: CHAT.into(),
        after: WireU64(400),
        limit: 100,
    })?;
    let budget = DesktopCommand::GetBudgetSummary {
        session_id: Some(CHAT.into()),
    };
    measure("ipc/sessions", 101, || {
        client.command(&sessions).expect("sessions")
    });
    measure("ipc/history", 101, || {
        client.query(&query).expect("history")
    });
    measure("ipc/events", 101, || client.query(&replay).expect("events"));
    measure("ipc/budget", 101, || {
        client.command(&budget).expect("budget")
    });
    let other = DesktopCommand::GetBudgetSummary {
        session_id: Some("chat-2".into()),
    };
    let mut alternate = false;
    measure("ipc/budget-switch", 101, || {
        alternate = !alternate;
        client
            .command(if alternate { &other } else { &budget })
            .expect("switch")
    });
    drop(client);
    server.shutdown()?;
    Ok(())
}
