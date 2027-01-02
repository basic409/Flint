use super::*;
use crate::{Artifact, ArtifactKind, SnapshotFile, SnapshotRecord, StoredText};

fn sample_goal() -> SessionGoalRecord {
    SessionGoalRecord {
        objective: "修复导出\n保留格式".into(),
        criteria: vec![
            GoalCriterion {
                id: "csv".into(),
                text: "保留表头".into(),
                done: true,
            },
            GoalCriterion {
                id: "utf8".into(),
                text: "中文、引号和 \"换行\"\r\n可读".into(),
                done: false,
            },
        ],
        status: GoalStatus::Active,
    }
}

#[test]
fn session_goal_json_preserves_the_public_fields_and_status() -> Result<()> {
    let mut goal = sample_goal();
    let value = json!({
        "objective": "修复导出\n保留格式",
        "status": "active",
        "criteria": [
            {"id": "csv", "text": "保留表头", "done": true},
            {"id": "utf8", "text": "中文、引号和 \"换行\"\r\n可读", "done": false}
        ]
    });
    assert_eq!(Value::from(&goal), value);
    assert_eq!(SessionGoalRecord::try_from(&value)?, goal);
    assert_eq!(
        GoalCriterion::try_from(&value["criteria"][0])?,
        goal.criteria[0]
    );
    goal.status = GoalStatus::Completed;
    goal.criteria.clear();
    let value = Value::from(&goal);
    assert_eq!(value["status"], "completed");
    assert_eq!(value["criteria"], json!([]));
    assert_eq!(SessionGoalRecord::try_from(&value)?, goal);
    Ok(())
}

#[test]
fn session_goal_migrates_existing_catalog_and_survives_reopen() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = History::open(temp.path())?;
    db.db.execute_batch(
        "CREATE TABLE desktop_sessions(
            id INTEGER PRIMARY KEY, title TEXT NOT NULL, custom_title INTEGER NOT NULL,
            pinned INTEGER NOT NULL, archived INTEGER NOT NULL, updated_at INTEGER NOT NULL
         ) STRICT;
         INSERT INTO desktop_sessions VALUES(7,'旧标题',1,1,0,42)",
    )?;
    assert_eq!(History::read_only(temp.path())?.session_goal(7)?, None);
    db.init_desktop()?;
    assert!(db.db.column_exists(None, "desktop_sessions", "goal_json")?);
    assert_eq!(db.chat_title(7)?, "旧标题");
    assert_eq!(db.session_goal(7)?, None);
    let goal = sample_goal();
    db.set_session_goal(7, Some(&goal))?;
    db.rename_session(7, "新标题")?;
    db.archive_session(7, true)?;
    drop(db);

    let db = History::open(temp.path())?;
    db.init_desktop()?;
    db.init_desktop()?;
    assert_eq!(db.session_goal(7)?, Some(goal));
    let archived = db.chat_sessions_in(None, true)?.0;
    assert_eq!(archived[0].label, "新标题");
    assert_eq!(archived[0].pinned, Some(true));
    db.delete_session(7)?;
    assert!(db.session_goal(7).is_err());
    Ok(())
}

#[test]
fn session_goal_updates_only_its_chat_and_advances_the_catalog_clock() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = History::open(temp.path())?;
    db.init_desktop()?;
    db.create_chat()?;
    db.create_chat()?;
    let updated = || {
        db.db.query_row(
            "SELECT updated_at FROM desktop_sessions WHERE id=1",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    let mut goal = sample_goal();
    assert_eq!(db.toggle_goal_criterion(1, "csv", false)?, None);
    db.set_session_goal(1, Some(&goal))?;
    assert_eq!(db.chat_sessions(None)?.0[0].session_id, "chat-1");
    let first = updated()?;
    assert_eq!(db.session_goal(2)?, None);
    assert!(db.toggle_goal_criterion(1, "missing", true).is_err());
    assert_eq!(db.session_goal(1)?.as_ref(), Some(&goal));
    assert_eq!(updated()?, first);

    goal.criteria[1].done = true;
    assert_eq!(
        db.toggle_goal_criterion(1, "utf8", true)?.as_ref(),
        Some(&goal)
    );
    assert_eq!(updated()?, first + 1);
    db.toggle_goal_criterion(1, "utf8", true)?;
    assert_eq!(updated()?, first + 1);
    goal.criteria[0].done = false;
    db.toggle_goal_criterion(1, "csv", false)?;
    assert_eq!(db.session_goal(1)?.as_ref(), Some(&goal));
    goal.objective = "导出已验收".into();
    goal.status = GoalStatus::Completed;
    db.set_session_goal(1, Some(&goal))?;
    drop(db);

    let db = History::open(temp.path())?;
    db.init_desktop()?;
    assert_eq!(db.session_goal(1)?, Some(goal));
    db.set_session_goal(1, None)?;
    assert_eq!(db.session_goal(1)?, None);
    assert_eq!(History::read_only(temp.path())?.session_goal(1)?, None);
    Ok(())
}

#[test]
fn session_goal_rejects_unknown_chat_for_all_operations() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = History::open(temp.path())?;
    db.init_desktop()?;
    assert!(db.session_goal(1).is_err());
    assert!(db.set_session_goal(1, Some(&sample_goal())).is_err());
    assert!(db.set_session_goal(1, None).is_err());
    assert!(db.toggle_goal_criterion(1, "csv", true).is_err());
    assert!(!db.has_chat(1)?);
    Ok(())
}

#[test]
fn session_goal_validates_unicode_limits_and_keeps_the_previous_record() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = History::open(temp.path())?;
    db.init_desktop()?;
    db.create_chat()?;
    let goal = SessionGoalRecord {
        objective: "🌿".repeat(512),
        criteria: (0..20)
            .map(|i| GoalCriterion {
                id: format!("🌿{i:02}{}", "🌿".repeat(61)),
                text: "🍀".repeat(256),
                done: i % 2 == 0,
            })
            .collect(),
        status: GoalStatus::Active,
    };
    db.set_session_goal(1, Some(&goal))?;
    let anchor = History::format_goal_anchor(&goal);
    assert_eq!(anchor.lines().count(), 21);
    for (line, item) in anchor.lines().skip(1).zip(&goal.criteria) {
        assert!(line.contains(&item.id));
        assert!(line.ends_with(&item.text));
    }

    let reject = |invalid: &SessionGoalRecord| {
        assert!(matches!(
            db.set_session_goal(1, Some(invalid)),
            Err(HistoryError::Invalid(_))
        ));
    };
    for objective in ["", " \n ", "a\0b", "x\t", &"中".repeat(513)] {
        let mut invalid = sample_goal();
        invalid.objective = objective.into();
        reject(&invalid);
    }
    for text in ["", " \r\n ", "bad\u{7f}", &"中".repeat(257)] {
        let mut invalid = sample_goal();
        invalid.criteria[0].text = text.into();
        reject(&invalid);
    }
    for id in ["", " ", "a\nb", "bad\0", "utf8", &"中".repeat(65)] {
        let mut invalid = sample_goal();
        invalid.criteria[0].id = id.into();
        reject(&invalid);
    }
    let mut too_many = goal.clone();
    too_many.criteria.push(sample_goal().criteria.remove(0));
    reject(&too_many);
    assert_eq!(db.session_goal(1)?, Some(goal));
    Ok(())
}

#[test]
fn session_goal_concurrent_checks_preserve_both_changes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = History::open(temp.path())?;
    db.init_desktop()?;
    db.create_chat()?;
    let mut expected = sample_goal();
    db.set_session_goal(1, Some(&expected))?;
    let first = History::open(temp.path())?;
    let second = History::open(temp.path())?;
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| -> Result<()> {
        let start = &barrier;
        let a = scope.spawn(move || {
            start.wait();
            first.toggle_goal_criterion(1, "csv", false)
        });
        let b = scope.spawn(move || {
            start.wait();
            second.toggle_goal_criterion(1, "utf8", true)
        });
        assert!(a.join().expect("first writer")?.is_some());
        assert!(b.join().expect("second writer")?.is_some());
        Ok(())
    })?;
    expected.criteria[0].done = false;
    expected.criteria[1].done = true;
    assert_eq!(db.session_goal(1)?, Some(expected));
    Ok(())
}

#[test]
fn session_goal_damaged_json_is_reported_and_can_be_cleared() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = History::open(temp.path())?;
    db.init_desktop()?;
    db.create_chat()?;
    for invalid in [
        "{",
        "null",
        r#"{"objective":"test","status":"active"}"#,
        r#"{"objective":"test","status":"unknown","criteria":[]}"#,
        r#"{"objective":"test","status":"active","criteria":[],"extra":true}"#,
        r#"{"objective":"test","status":"active","criteria":[{"id":"csv","text":"a","done":true,"extra":1}]}"#,
        r#"{"objective":" ","status":"active","criteria":[]}"#,
        r#"{"objective":"test","status":"active","criteria":[{"id":"csv","text":"a","done":1}]}"#,
        &" ".repeat(MAX_GOAL_BYTES + 1),
    ] {
        db.db.execute(
            "UPDATE desktop_sessions SET goal_json=?1 WHERE id=1",
            [invalid],
        )?;
        assert!(matches!(db.session_goal(1), Err(HistoryError::Invalid(_))));
        assert!(matches!(
            db.toggle_goal_criterion(1, "csv", true),
            Err(HistoryError::Invalid(_))
        ));
        db.set_session_goal(1, None)?;
        assert_eq!(db.session_goal(1)?, None);
    }
    Ok(())
}

#[test]
fn session_goal_anchor_has_stable_status_and_ordered_checkmarks() {
    let mut goal = sample_goal();
    let expected = "会话目标（进行中） 修复导出 保留格式\n- [x] csv 保留表头\n- [ ] utf8 中文、引号和 \"换行\" 可读";
    assert_eq!(History::format_goal_anchor(&goal), expected);
    goal.status = GoalStatus::Completed;
    assert_eq!(
        History::format_goal_anchor(&goal),
        expected.replace("进行中", "已完成")
    );
    goal.criteria.clear();
    assert_eq!(
        History::format_goal_anchor(&goal),
        "会话目标（已完成） 修复导出 保留格式"
    );
}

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
