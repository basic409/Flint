#[path = "support/perf.rs"]
mod perf;

use flint_storage::{History, StoredText};
use perf::{BLOB_BYTES, CHAT, Test, measure, seed};

// This is the v11 bounded_page access pattern. The public API constructs its
// projection dynamically for legacy schemas. Check its real page below too.
const HISTORY: &str = "
    SELECT t.turn_no,t.user_text,t.assistant_text,
           a.call_id,a.kind,a.byte_len,a.inline_text,a.blob_hash,a.preview,
           (SELECT state FROM ask_requests WHERE session_id=t.session_id AND turn_no=t.turn_no),
           (SELECT stream_task FROM ask_requests WHERE session_id=t.session_id AND turn_no=t.turn_no),
           (SELECT stream_turn FROM ask_requests WHERE session_id=t.session_id AND turn_no=t.turn_no)
    FROM (SELECT session_id,turn_no,user_text,assistant_text FROM turns
          WHERE session_id=?1 AND turn_no<?2 ORDER BY turn_no DESC LIMIT ?3) AS t
    LEFT JOIN artifacts a ON a.session_id=t.session_id AND a.turn_no=t.turn_no
      AND (a.kind!='diff' OR a.call_id NOT GLOB 'diff-snapshot-*'
           OR NOT EXISTS (SELECT 1 FROM desktop_changes c WHERE c.session_id=t.session_id
                          AND c.turn_no=t.turn_no)
           OR EXISTS (SELECT 1 FROM desktop_changes c WHERE c.session_id=t.session_id
                      AND c.turn_no=t.turn_no AND c.diff_id=a.call_id))
    ORDER BY t.turn_no DESC,a.call_id";

fn check_plan(
    db: &rusqlite::Connection,
    label: &str,
    sql: &str,
    params: impl rusqlite::Params + Copy,
    required: &[&str],
) -> Test {
    let mut query = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let details = query
        .query_map(params, |row| row.get::<_, String>(3))?
        .collect::<Result<Vec<_>, _>>()?;
    let plan = details.join("\n");
    println!("{label}\n{plan}");
    for detail in details {
        // SQLite also labels iteration of a single UTC constant and the
        // LIMIT-bounded turn coroutine as SCAN. Neither walks a base table.
        if detail.starts_with("SCAN ") {
            assert!(
                match label {
                    "budget" => matches!(detail.as_str(), "SCAN CONSTANT ROW" | "SCAN day"),
                    "history" => detail == "SCAN t" && plan.contains("CO-ROUTINE t"),
                    _ => false,
                },
                "{label} unexpected scan: {plan}"
            );
        }
    }
    for expected in required {
        assert!(
            plan.contains(expected),
            "{label} missing {expected}: {plan}"
        );
    }
    let mut statement = db.prepare(sql)?;
    let mut rows = statement.query(params)?;
    while rows.next()?.is_some() {}
    drop(rows);
    assert_eq!(
        statement.get_status(rusqlite::StatementStatus::FullscanStep),
        0,
        "{label}"
    );
    if label != "history" {
        assert_eq!(
            statement.get_status(rusqlite::StatementStatus::Sort),
            0,
            "{label}"
        );
    }
    Ok(())
}

#[test]
fn read_plans() -> Test {
    use rusqlite::params;
    let temp = tempfile::tempdir()?;
    seed(temp.path())?;
    let db = rusqlite::Connection::open(temp.path().join("history.sqlite3"))?;
    db.execute_batch("PRAGMA query_only=ON")?;
    let catalog = || {
        check_plan(
            &db,
            "sessions",
            include_str!("../src/history/chat_sessions.sql"),
            params![false, 2, i64::MAX, i64::MAX],
            &[
                "desktop_catalog",
                "desktop_turn_events",
                "SEARCH session_tags",
            ],
        )
    };
    catalog()?;
    check_plan(
        &db,
        "history",
        HISTORY,
        params![CHAT, 501, 50],
        &[
            "SEARCH turns USING PRIMARY KEY",
            "SEARCH a USING PRIMARY KEY",
        ],
    )?;
    check_plan(
        &db,
        "changes",
        include_str!("../src/history/changes.sql"),
        params![CHAT, 401],
        &["desktop_change_page"],
    )?;
    check_plan(
        &db,
        "snapshots",
        include_str!("../src/history/session_snapshots.sql"),
        [CHAT],
        &["snapshots_by_session_time"],
    )?;
    check_plan(
        &db,
        "budget",
        include_str!("../src/history/budget_summary.sql"),
        [CHAT],
        &["usage_by_session", "usage_by_recorded_at"],
    )?;
    // Probe the predicates of the owner's recovery writes without mutating rows.
    check_plan(
        &db,
        "approvals",
        "SELECT request_id FROM permission_requests WHERE state IN ('pending','approved')",
        [],
        &["live_permissions"],
    )?;
    check_plan(
        &db,
        "hooks",
        "SELECT run_id FROM stop_hook_runs WHERE state='running'",
        [],
        &["live_hook_runs"],
    )?;
    let mut history = History::open(temp.path())?;
    history.enable_code_tasks()?;
    catalog()?;
    check_plan(
        &db,
        "replay",
        include_str!("../src/history/replay.sql"),
        params![CHAT, 0, 32],
        &[
            "SEARCH e USING PRIMARY KEY (session_id=? AND sequence>?)",
            "SEARCH a",
            "SEARCH c",
            "SEARCH t",
        ],
    )?;
    // FullscanStep alone cannot detect an indexed walk of the entire tail.
    // The two full pages have identical owners and payload shapes.
    let replay_steps = |cursor: i64| -> rusqlite::Result<i32> {
        let mut stmt = db.prepare(include_str!("../src/history/replay.sql"))?;
        let mut rows = stmt.query(params![CHAT, cursor, 32])?;
        while rows.next()?.is_some() {}
        drop(rows);
        Ok(stmt.get_status(rusqlite::StatementStatus::VmStep))
    };
    assert!(replay_steps(0)? <= 2 * replay_steps(468)?);
    assert_eq!(history.events_after(CHAT, 0, 32)?.len(), 32);
    assert_eq!(history.events_after(CHAT, 498, 32)?.len(), 2);
    assert_eq!(history.events_after(CHAT, 500, 32)?.capacity(), 0);
    let writer = rusqlite::Connection::open(temp.path().join("history.sqlite3"))?;
    writer.execute(
        "DELETE FROM session_events WHERE session_id=?1 AND sequence=2",
        [CHAT],
    )?;
    assert!(matches!(
        history.events_after(CHAT, 0, 2),
        Err(flint_storage::HistoryError::Invalid("session event gap"))
    ));
    Ok(())
}

#[test]
fn desktop_read_paths_keep_pages_bounded() -> Test {
    let temp = tempfile::tempdir()?;
    seed(temp.path())?;
    let history = History::open(temp.path())?;
    history.init_desktop()?;
    assert_eq!(history.chat_sessions_in(None, true)?.0.capacity(), 0);
    let (sessions, cursor) = history.chat_sessions(None)?;
    assert_eq!(sessions.len(), 50);
    assert_eq!(sessions[0].session_id, CHAT);
    assert_eq!(sessions[0].after.0, 499);
    assert_eq!(history.chat_sessions(cursor)?.0[0].session_id, "chat-451");
    let page = history.bounded_page(CHAT, None, 50)?;
    assert_eq!(page.len(), 50);
    let StoredText::External {
        hash,
        bytes,
        preview,
    } = &page[0].artifacts[2].body
    else {
        panic!("large artifact must be external")
    };
    assert_eq!(*bytes, BLOB_BYTES as u64);
    assert_eq!(preview.as_str().len(), 4096);
    assert_eq!(history.blobs().open_verified_blob(*hash)?.len(), *bytes);
    // A list or replay that tried to open the body would now fail.
    std::fs::remove_file(temp.path().join("blobs").join(hash.to_hex().as_str()))?;
    assert_eq!(history.bounded_page(CHAT, None, 50)?, page);
    let (files, next) = history.changes(CHAT, None)?;
    assert_eq!((files.len(), next), (64, Some(469)));
    assert_eq!((&*files[0].path, &*files[1].path), ("a.rs", "b.rs"));
    assert_eq!(history.changes(CHAT, next)?.0[0].number, 468);
    assert_eq!(history.session_snapshots(CHAT)?.0.len(), 1000);
    assert_eq!(history.events_after(CHAT, 400, 100)?.len(), 100);
    assert_eq!(history.events_after(CHAT, 500, 100)?.capacity(), 0);
    let budget = history.budget_summary(Some(CHAT), || false)?;
    assert_eq!(budget.session_usd_micros.0, 125250);
    assert_eq!(budget.daily_usd_micros.0, 500);
    Ok(())
}

#[test]
#[ignore = "offline latency report: run with --ignored --nocapture --test-threads=1"]
fn storage_latency() -> Test {
    let temp = tempfile::tempdir()?;
    seed(temp.path())?;
    let mut db = History::open(temp.path())?;
    db.init_desktop()?;
    let idle = db.events_after(CHAT, 500, 100)?;
    println!("idle events: capacity={}", idle.capacity());
    measure("sessions/50", 101, || {
        db.chat_sessions(Some(201)).expect("sessions")
    });
    measure("history/50", 101, || {
        db.bounded_page(CHAT, None, 50).expect("history")
    });
    measure("changes/64", 101, || {
        db.changes(CHAT, Some(401)).expect("changes")
    });
    measure("budget", 101, || {
        db.budget_summary(Some(CHAT), || false).expect("budget")
    });
    measure("snapshots/1000", 101, || {
        db.session_snapshots(CHAT).expect("snapshots")
    });
    measure("events/100", 101, || {
        db.events_after(CHAT, 400, 100).expect("events")
    });
    db.enable_code_tasks()?;
    measure("events/v12-first-32", 101, || {
        db.events_after(CHAT, 0, 32).expect("replay")
    });
    measure("sessions/v12", 101, || {
        db.chat_sessions(None).expect("sessions")
    });
    Ok(())
}
