use super::*;
use crate::{Artifact, ArtifactKind, SnapshotFile, SnapshotRecord, StoredText};

#[test]
fn desktop_indexes_survive_every_supported_upgrade_and_reopen() -> Result<()> {
    let upgrades = [
        include_str!("../snapshot_schema.sql"),
        include_str!("../approval_schema.sql"),
        include_str!("../stop_hook_schema.sql"),
        include_str!("../execution_schema.sql"),
        include_str!("../revocation_schema.sql"),
        include_str!("../native_effect_schema.sql"),
        include_str!("../ask_schema.sql"),
        include_str!("../event_schema.sql"),
        include_str!("../plan_schema.sql"),
    ];
    for version in 1_u32..=12 {
        let temp = tempfile::tempdir()?;
        let old = rusqlite::Connection::open(temp.path().join("history.sqlite3"))?;
        old.execute_batch(include_str!("../schema.sql"))?;
        // v1 and v2 share the original turns and artifacts definitions.
        if version < 3 {
            old.execute_batch("DROP TABLE usage_snapshots; PRAGMA user_version=2")?;
        }
        if version == 1 {
            old.execute_batch("DROP TABLE blob_refs; DROP TABLE blobs; PRAGMA user_version=1")?;
        }
        for schema in upgrades.iter().take(version.saturating_sub(3) as usize) {
            old.execute_batch(schema)?;
        }
        old.execute_batch(
            "CREATE TABLE desktop_sessions(id INTEGER PRIMARY KEY) STRICT;
             INSERT INTO desktop_sessions VALUES(41);
             INSERT INTO turns VALUES('chat-41',1,'legacy','answer')",
        )?;
        assert_eq!(crate::history::version(&old)?, version);
        drop(old);

        for pass in 0..2 {
            let mut history = History::open(temp.path())?;
            if pass == 0 {
                history.init_desktop()?;
                history.init_desktop()?;
            }
            history.enable_code_tasks()?;
            let db = &history.db;
            assert_eq!(history.schema_version(), 12);
            assert_eq!(history.chat_title(41)?, "legacy");
            assert_eq!(
                db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))?,
                "wal"
            );
            assert!(db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, bool>(0))?);
            assert!(
                db.prepare("PRAGMA foreign_key_check")?
                    .query([])?
                    .next()?
                    .is_none()
            );
            for name in [
                "desktop_catalog",
                "desktop_turn_events",
                "desktop_change_page",
                "live_permissions",
                "live_hook_runs",
                "snapshots_by_session_time",
                "usage_by_recorded_at",
            ] {
                assert!(
                    db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='index' AND name=?1)",
                        [name],
                        |row| row.get::<_, bool>(0),
                    )?,
                    "missing {name} after v{version}, pass {pass}"
                );
            }
            // A reopened catalog must never recycle the last deleted ID.
            assert_eq!(
                history.create_chat()?.session_id,
                format!("chat-{}", 42 + pass)
            );
            history.delete_session(42 + pass)?;
            if pass == 0 {
                db.execute_batch(
                    "DROP INDEX usage_by_recorded_at; DROP INDEX desktop_turn_events",
                )?;
            }
        }
    }
    Ok(())
}

#[test]
fn workspace_alias_migrates_reopens_and_preserves_directory_identity() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = History::open(temp.path())?;
    db.db.execute_batch(
        "CREATE TABLE desktop_workspaces (
            id INTEGER PRIMARY KEY, name TEXT NOT NULL, root_path TEXT NOT NULL UNIQUE) STRICT;
         INSERT INTO desktop_workspaces VALUES (7, 'original', 'project/original')",
    )?;
    let old = History::read_only(temp.path())?;
    assert_eq!(old.workspaces()?[0].alias, None);
    assert_eq!(
        old.workspace(7)?.expect("legacy workspace").name,
        "original"
    );
    drop(old);
    db.init_desktop()?;
    assert_eq!(db.workspace(7)?.expect("migrated workspace").alias, None);
    let label = "🌿".repeat(64);
    db.rename_workspace(7, Some(&format!(" {label} ")))?;
    assert!(db.rename_workspace(8, Some("other")).is_err());
    for invalid in ["one\ntwo", "a\0", &"中".repeat(65)] {
        assert!(db.rename_workspace(7, Some(invalid)).is_err());
    }
    drop(db);

    let db = History::open(temp.path())?;
    db.init_desktop()?;
    db.init_desktop()?;
    let project = db.add_workspace("original", "project/original")?;
    assert_eq!(project.workspace_id, 7);
    assert_eq!(project.name, "original");
    assert_eq!(project.root_path, "project/original");
    assert_eq!(project.alias.as_deref(), Some(label.as_str()));
    assert_eq!(db.workspaces()?[0].alias, project.alias);
    for clear in [None, Some(""), Some("  ")] {
        db.rename_workspace(7, Some("一"))?;
        db.rename_workspace(7, clear)?;
        assert_eq!(db.workspace(7)?.expect("cleared workspace").alias, None);
    }
    Ok(())
}

#[test]
fn migration_first_prompt_manual_lock_and_archive_pagination() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut db = History::open(temp.path())?;
    let batch = db.begin()?;
    batch.add_turn("chat-1", 1, " # 你好  世界。后半句", "")?;
    batch.commit()?;
    db.db.execute_batch("CREATE TABLE desktop_sessions(id INTEGER PRIMARY KEY) STRICT; INSERT INTO desktop_sessions VALUES (1)")?;
    db.init_desktop()?;
    assert_eq!(db.chat_title(1)?, "你好 世界");
    db.create_chat()?;
    db.rename_session(2, " 手工 ")?;
    for bad in ["", " ", "标题\n", "\t标题", &"中".repeat(43)] {
        assert!(db.rename_session(2, bad).is_err());
    }
    let batch = db.begin()?;
    batch.add_turn("chat-2", 1, "不覆盖", "回答")?;
    batch.add_turn("chat-1", 2, "无效覆盖", "")?;
    batch.commit()?;
    db.init_desktop()?;
    assert_eq!(db.chat_title(2)?, "手工");
    assert_eq!(db.chat_title(1)?, "你好 世界");
    for _ in 0..100 {
        db.create_chat()?;
    }
    for id in 1..=51 {
        db.archive_session(id, true)?;
    }
    for (id, archived) in [(1, true), (52, false)] {
        db.pin_session(id, true)?;
        let (first, cursor) = db.chat_sessions_in(None, archived)?;
        assert_eq!(first.len(), 50);
        assert_eq!(first[0].session_id, format!("chat-{id}"));
        let (last, end) = db.chat_sessions_in(cursor, archived)?;
        assert!(end.is_none());
        assert_eq!(last.len(), 1);
        assert_eq!(last[0].session_id, format!("chat-{}", id + 1));
    }
    Ok(())
}

#[test]
fn deletion_also_handles_catalogs_with_the_optional_plan_schema() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = History::open(temp.path())?;
    db.db.execute_batch(include_str!("../plan_schema.sql"))?;
    db.init_desktop()?;
    db.create_chat()?;
    db.delete_session(1)?;
    assert!(!db.has_chat(1)?);
    Ok(())
}

#[test]
fn deleting_shared_artifacts_and_snapshots_respects_owners_and_pending_approval() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut db = History::open(temp.path())?;
    db.init_desktop()?;
    db.create_chat()?;
    db.create_chat()?;
    let text = "临时".repeat(1000);
    let body = db.blobs().put_text([Ok(&text)])?;
    let StoredText::External { hash, .. } = body else {
        panic!("external")
    };
    let content = db.blobs().put_reader(text.as_bytes())?;
    let batch = db.begin()?;
    batch.add_turn("chat-1", 1, "q", "a")?;
    batch.add_artifact(
        "chat-1",
        1,
        &Artifact {
            call_id: "测试".into(),
            kind: ArtifactKind::Tool,
            body,
        },
    )?;
    batch.add_snapshot(&SnapshotRecord {
        snapshot_id: "快照".into(),
        session_id: "chat-2".into(),
        task_id: "t".into(),
        turn_id: "u".into(),
        operation_fingerprint: [1; 32],
        created_at_ms: 1,
        files: vec![SnapshotFile {
            path: temp.path().join("file").to_string_lossy().into_owned(),
            existed: true,
            read_only: false,
            content,
        }],
    })?;
    batch.commit()?;
    db.db.execute_batch("INSERT INTO permission_requests(request_id,session_id,task_id,turn_id,operation_fingerprint,operation,target,arguments_json,impact,risk,created_at_ms,expires_at_ms,state)
        VALUES('approval','chat-1','task','turn',zeroblob(32),'op','target','[]','impact','risk',1,2,'pending')")?;
    assert!(db.delete_session(1).is_err());
    assert!(db.has_chat(1)?);
    db.db
        .execute_batch("UPDATE permission_requests SET state='denied',resolved_at_ms=2")?;
    db.delete_session(1)?;
    assert!(db.blobs().open_verified(hash).is_ok());
    db.delete_session(2)?;
    assert!(db.blobs().open_verified(hash).is_err());
    for table in [
        "blob_refs",
        "blobs",
        "desktop_blob_gc",
        "pragma_foreign_key_check",
    ] {
        assert_eq!(
            db.db
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, u32>(0))?,
            0
        );
    }
    Ok(())
}
