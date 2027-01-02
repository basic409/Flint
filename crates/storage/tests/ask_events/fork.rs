use super::*;
use flint_protocol::{AgentMode, ModelRef};
use flint_storage::{SnapshotFile, SnapshotRecord, StoredBytes, StoredText};

#[test]
fn fork_prefix_replays_independently_and_shares_only_blob_content() -> Test {
    let temp = tempfile::tempdir()?;
    let mut db = History::open(temp.path())?;
    db.init_desktop()?;
    db.enable_code_tasks()?;
    let workspace = db.add_workspace("project", "project")?.workspace_id;
    db.create_chat_in(Some(workspace))?;
    db.select_mode(1, AgentMode::Ask)?;
    db.select_chat_model(
        1,
        Some(&ModelRef {
            provider_id: "fixture".into(),
            model_id: "choice".into(),
            reasoning_effort: None,
        }),
    )?;
    db.select_chat_planner(1, true)?;
    let text = "大对象".repeat(20_000);
    let usage = initial("first");
    let mut turn = db.start_streamed_ask("chat-1", "a", "a", "one", &usage, 1)?;
    let StoredText::External { hash, .. } = turn.record_tool_result("call", true, &text)? else {
        panic!("expected external artifact")
    };
    turn.record_delta(&Payload::TextDelta {
        text: "answer".into(),
    })?;
    turn.finish(AskOutcome::Answered("answer"), 2)?;
    let first_head = db.event_head("chat-1")?;
    let batch = db.begin()?;
    batch.add_snapshot(&SnapshotRecord {
        snapshot_id: "original".into(),
        session_id: "chat-1".into(),
        task_id: "a".into(),
        turn_id: "a".into(),
        operation_fingerprint: [1; 32],
        created_at_ms: 2,
        files: vec![SnapshotFile {
            path: temp.path().join("file").to_string_lossy().into_owned(),
            existed: true,
            read_only: false,
            content: StoredBytes::External {
                hash,
                bytes: text.len() as u64,
            },
        }],
    })?;
    batch.commit()?;
    db.start_streamed_ask("chat-1", "b", "b", "two", &initial("second"), 3)?
        .finish(AskOutcome::Answered("other"), 4)?;
    let before = db.usage_statistics_with(None, |_| Ok(()))?.totals;
    for n in [0, 3, u32::MAX] {
        assert!(db.fork_session(1, Some(n), None).is_err());
    }
    assert!(db.fork_session(1, None, Some("  ")).is_err());
    let child = db.fork_session(1, Some(1), Some(" branch "))?;
    assert_eq!(child.session_id, "chat-2");
    assert_eq!(child.label, "branch");
    assert_eq!(db.session_snapshots("chat-1")?.0.len(), 1);
    assert!(db.session_snapshots("chat-2")?.0.is_empty());
    assert!(db.snapshot_turn("chat-2", "original")?.is_none());
    assert_eq!(child.parent_session_id.as_deref(), Some("chat-1"));
    assert_eq!(child.forked_from_turn, Some(1));
    assert_eq!(child.workspace_id, Some(workspace));
    assert_eq!(child.mode, Some(AgentMode::Ask));
    assert_eq!(child.planner, Some(true));
    assert_eq!(child.model.ok_or("model")?.model_id, "choice");
    assert_eq!(db.usage_statistics_with(None, |_| Ok(()))?.totals, before);
    assert!(
        db.usage_page(UsageScope::Session("chat-2"), None, 10)?
            .is_empty()
    );
    assert_eq!(
        db.page("chat-2", None, 10)?,
        db.page("chat-1", Some(2), 10)?
    );
    let copied = db.events_after("chat-2", 0, 32)?;
    assert_eq!(copied.len() as u64, first_head);
    for (copy, source) in copied.iter().zip(db.events_after("chat-1", 0, 32)?) {
        assert_eq!(copy.session_id, "chat-2");
        assert_ne!(copy.event_id, source.event_id);
        assert_eq!(copy.payload, source.payload);
        assert_eq!(copy.sequence, source.sequence);
    }
    let sql = Connection::open(temp.path().join("history.sqlite3"))?;
    let count = |table: &str| {
        sql.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
            r.get::<_, u32>(0)
        })
    };
    assert_eq!(count("blobs")?, 1);
    assert_eq!(count("blob_refs")?, 3);
    // Delete a nested child first. Its own pre-write snapshot and artifact
    // share the parent's file but must release only their own references.
    let nested = db.fork_session(2, None, None)?;
    let batch = db.begin()?;
    batch.add_snapshot(&SnapshotRecord {
        snapshot_id: "nested".into(),
        session_id: nested.session_id,
        task_id: "a".into(),
        turn_id: "a".into(),
        operation_fingerprint: [2; 32],
        created_at_ms: 4,
        files: vec![SnapshotFile {
            path: temp.path().join("file").to_string_lossy().into_owned(),
            existed: true,
            read_only: false,
            content: StoredBytes::External {
                hash,
                bytes: text.len() as u64,
            },
        }],
    })?;
    batch.commit()?;
    assert_eq!(count("blobs")?, 1);
    assert_eq!(count("blob_refs")?, 5);
    assert!(db.snapshot_turn("chat-1", "nested")?.is_none());
    db.delete_session(3)?;
    assert_eq!(count("blob_refs")?, 3);
    assert!(db.snapshot_turn("chat-1", "original")?.is_some());
    assert_eq!(db.blobs().read_range(hash, 0, 12)?, text.as_bytes()[..12]);
    db.start_streamed_ask("chat-2", "b", "b", "branch only", &initial("child"), 5)?
        .finish(AskOutcome::Answered("new"), 6)?;
    assert_eq!(db.chat_context("chat-1")?[1].0, "two");
    assert_eq!(db.chat_context("chat-2")?[1].0, "branch only");
    db.delete_session(1)?;
    drop(db);
    let db = History::open(temp.path())?;
    db.init_desktop()?;
    let reopened = db.chat_sessions(None)?.0.remove(0);
    assert_eq!(reopened.parent_session_id.as_deref(), Some("chat-1"));
    assert_eq!(reopened.forked_from_turn, Some(1));
    assert_eq!(db.blobs().read_range(hash, 0, 12)?, text.as_bytes()[..12]);
    assert_eq!(count("blob_refs")?, 1);
    assert_eq!(count("pragma_foreign_key_check")?, 0);
    db.delete_session(2)?;
    assert!(db.blobs().open_verified(hash).is_err());
    Ok(())
}

#[test]
fn fork_truncates_streaming_head_and_only_carries_applicable_summary() -> Test {
    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    db.init_desktop()?;
    db.create_chat()?;
    assert!(db.fork_session(1, None, None).is_err());
    for id in ["one", "two", "three"] {
        db.start_streamed_ask("chat-1", id, id, id, &initial(id), 1)?
            .finish(AskOutcome::Answered("done"), 2)?;
    }
    let batch = db
        .summary_batch("chat-1", 1, 1024)?
        .ok_or("missing source")?;
    let mut owner = History::open(root.path())?;
    let usage = initial("running");
    let mut writer =
        owner.start_streamed_ask("chat-1", "active", "active", "partial", &usage, 3)?;
    writer.record_step_usage(&Usage {
        role: ModelRole::Summarizer,
        ..initial("summary")
    })?;
    db.save_summary(&batch, "summary", "saved memo")?;
    assert!(db.fork_session(1, Some(4), None).is_err());
    let fork = db.fork_session(1, None, None)?;
    assert_eq!(fork.forked_from_turn, Some(3));
    assert_eq!(db.chat_context(&fork.session_id)?[0].1, "saved memo");
    assert!(
        db.events_after(&fork.session_id, 0, 32)?
            .iter()
            .all(|e| e.turn_id != "active")
    );
    writer.finish(AskOutcome::Cancelled, 4)?;
    assert!(db.fork_session(1, Some(4), None).is_err());
    let nested = db.fork_session(2, None, None)?;
    assert_eq!(nested.parent_session_id.as_deref(), Some("chat-2"));
    db.delete_session(1)?;
    db.delete_session(2)?;
    assert_eq!(db.chat_context(&nested.session_id)?[0].1, "saved memo");
    Ok(())
}

#[test]
fn fork_replay_skips_interleaved_events_without_a_cursor_gap() -> Test {
    let root = tempfile::tempdir()?;
    let mut first = History::open(root.path())?;
    first.init_desktop()?;
    first.create_chat()?;
    let mut second = History::open(root.path())?;
    let db = History::open(root.path())?;
    let a = initial("a");
    let b = initial("b");
    let one = first.start_streamed_ask("chat-1", "a", "a", "one", &a, 1)?;
    let two = second.start_streamed_ask("chat-1", "b", "b", "two", &b, 2)?;
    one.finish(AskOutcome::Answered("done"), 3)?;
    let child = db.fork_session(1, None, None)?;
    assert_eq!(child.forked_from_turn, Some(1));
    let replay = db.events_after(&child.session_id, 0, 32)?;
    assert!(replay.iter().all(|event| event.turn_id == "a"));
    assert_eq!(replay.len() as u64, db.event_head(&child.session_id)?);
    two.finish(AskOutcome::Answered("also done"), 4)?;
    assert_eq!(db.events_after(&child.session_id, 0, 32)?, replay);
    Ok(())
}

#[test]
fn fork_does_not_copy_a_code_execution_without_its_owner() -> Test {
    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    db.init_desktop()?;
    db.enable_code_tasks()?;
    db.create_chat()?;
    db.start_streamed_ask("chat-1", "a", "a", "one", &initial("a"), 1)?
        .finish(AskOutcome::Answered("done"), 2)?;
    db.start_execution("chat-1", "task", "code", "run", 3)?;
    db.attach_plan(
        "run",
        "write",
        &flint_storage::WorktreeRecord {
            repository: "repo".into(),
            checkout: "checkout".into(),
            branch: "flint/task".into(),
            base_commit: "base".into(),
        },
        &[("file", [1; 32])],
        false,
    )?;
    db.start_streamed_ask("chat-1", "b", "b", "later", &initial("b"), 4)?
        .finish(AskOutcome::Answered("done"), 5)?;
    assert!(db.fork_session(1, Some(3), None).is_err());
    let child = db.fork_session(1, None, None)?;
    assert_eq!(child.forked_from_turn, Some(1));
    let events = db.events_after(&child.session_id, 0, 32)?;
    assert!(events.iter().all(|event| event.turn_id == "a"));
    assert!(db.code_plan("run")?.is_some());
    Ok(())
}

#[test]
fn fork_migrates_legacy_catalog_twice_and_rolls_back_late_failure() -> Test {
    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    let sql = Connection::open(root.path().join("history.sqlite3"))?;
    sql.execute_batch(
        "CREATE TABLE desktop_sessions(id INTEGER PRIMARY KEY) STRICT;
        INSERT INTO desktop_sessions VALUES(1)",
    )?;
    db.init_desktop()?;
    db.init_desktop()?;
    assert!(db.chat_sessions(None)?.0[0].parent_session_id.is_none());
    db.start_streamed_ask("chat-1", "a", "a", "one", &initial("a"), 1)?
        .finish(AskOutcome::Answered("answer"), 2)?;
    sql.execute_batch(
        "CREATE TRIGGER fail_copy BEFORE INSERT ON session_events
        WHEN NEW.session_id='chat-2' BEGIN SELECT RAISE(ABORT,'test'); END",
    )?;
    assert!(db.fork_session(1, None, None).is_err());
    assert!(!db.has_chat(2)?);
    assert_eq!(db.last_turn("chat-2")?, 0);
    sql.execute_batch("DROP TRIGGER fail_copy")?;
    assert_eq!(db.fork_session(1, None, None)?.session_id, "chat-2");
    Ok(())
}

#[test]
fn fork_catalog_survives_the_tag_migration() -> Test {
    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    db.init_desktop()?;
    db.create_chat()?;
    db.start_streamed_ask("chat-1", "a", "a", "prefix", &initial("a"), 1)?
        .finish(AskOutcome::Answered("done"), 2)?;
    let child = db.fork_session(1, Some(1), Some("branch"))?;
    drop(db);
    let sql = Connection::open(root.path().join("history.sqlite3"))?;
    sql.execute_batch("DROP TRIGGER desktop_session_tags_delete; DROP TABLE session_tags;")?;
    let reader = History::read_only(root.path())?;
    let read_child = || -> Result<_, Box<dyn std::error::Error>> {
        reader
            .chat_sessions(None)?
            .0
            .into_iter()
            .find(|s| s.session_id == child.session_id)
            .ok_or_else(|| "fork missing from catalog".into())
    };
    let legacy = read_child()?;
    assert_eq!(legacy.parent_session_id.as_deref(), Some("chat-1"));
    assert_eq!(legacy.forked_from_turn, Some(1));
    assert_eq!(legacy.tags, Some(vec![]));
    assert!(!sql.table_exists(None, "session_tags")?);

    let db = History::open(root.path())?;
    db.init_desktop()?;
    let tags = vec!["review".to_owned()];
    db.set_session_tags(&child.session_id, &tags)?;
    let tagged = read_child()?;
    assert_eq!(tagged.parent_session_id, legacy.parent_session_id);
    assert_eq!(tagged.forked_from_turn, legacy.forked_from_turn);
    assert_eq!(tagged.tags, Some(tags));
    let hits = db.search_sessions("prefix", None, Some("review"), false, 10)?;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].session_id, tagged.session_id);
    assert_eq!(hits[0].turn_no, 1);
    Ok(())
}

#[test]
fn fork_preserves_read_only_legacy_reports_and_archived_source() -> Test {
    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    db.init_desktop()?;
    db.create_chat()?;
    db.start_streamed_ask("chat-1", "a", "a", "one", &initial("a"), 1)?
        .finish(AskOutcome::Answered("done"), 2)?;
    db.archive_session(1, true)?;
    let budget = db.budget_summary(Some("chat-1"), || false)?;
    drop(db);
    let sql = Connection::open(root.path().join("history.sqlite3"))?;
    sql.execute_batch(
        "ALTER TABLE desktop_sessions DROP COLUMN parent_session_id;
         ALTER TABLE desktop_sessions DROP COLUMN forked_from_turn;
         ALTER TABLE usage_snapshots DROP COLUMN inherited;",
    )?;
    let reader = History::read_only(root.path())?;
    let original = reader.chat_sessions_in(None, true)?.0.remove(0);
    assert_eq!(original.parent_session_id, None);
    assert_eq!(original.forked_from_turn, None);
    assert_eq!(reader.budget_summary(Some("chat-1"), || false)?, budget);

    let db = History::open(root.path())?;
    db.init_desktop()?;
    db.init_desktop()?;
    let child = db.fork_session(1, None, None)?;
    assert_eq!(child.workspace_id, None);
    assert_eq!(child.archived, Some(false));
    assert_eq!(reader.chat_sessions(None)?.0[0].forked_from_turn, Some(1));
    assert_eq!(
        reader.chat_sessions_in(None, true)?.0[0].session_id,
        "chat-1"
    );
    assert_eq!(reader.budget_summary(Some("chat-1"), || false)?, budget);
    Ok(())
}
