//! Persistence failures and privacy of local session exports.
use flint_core::{
    CheckCommand, HookLimits, NativeToolCancellationToken, NativeToolError, OperationClass,
    SandboxCheck, StopHookRunContext, StopHookRunIdentity,
};
use flint_daemon::{
    ExecutionError, LocalHistoryClient, LocalHistoryServer, ToolCall, run_headless,
};
use flint_protocol::{DesktopCommand, DesktopReply, ExportFormat, TaskState};
use flint_storage::{Artifact, ArtifactKind, History, HistoryError};
use std::fs;

type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn failed_snapshot_commit_keeps_disk_unchanged_and_restart_requires_recovery() -> Test {
    let work = tempfile::tempdir()?;
    let store = tempfile::tempdir()?;
    let path = work.path().join("draft.txt");
    fs::write(&path, b"original\r\n")?;
    drop(History::open(store.path())?);
    let db = rusqlite::Connection::open(store.path().join("history.sqlite3"))?;
    // Both snapshot inserts succeed. Only COMMIT checks the missing reference.
    db.execute_batch(
        "CREATE TABLE commit_check(
             id TEXT REFERENCES snapshots(snapshot_id) DEFERRABLE INITIALLY DEFERRED
         );
         CREATE TRIGGER reject_commit AFTER INSERT ON snapshot_files BEGIN
             INSERT INTO commit_check VALUES ('missing');
         END;",
    )?;
    run_headless(store.path(), |host| {
        let id = StopHookRunIdentity {
            run_id: "run".into(),
            session_id: "session".into(),
            task_id: "task".into(),
            turn_id: "turn".into(),
        };
        let check = CheckCommand::new(
            "list",
            std::env::current_exe()?.display().to_string(),
            vec!["--list".into()],
        );
        let mut task = host.start_sandbox_task(
            work.path(),
            id,
            vec![
                SandboxCheck::new(check, OperationClass::ReadOnly).approve_external_program_once(),
            ],
            HookLimits::default(),
        )?;
        let write = ToolCall::Write {
            path: "draft.txt".into(),
            bytes: b"revision".to_vec(),
        };
        let cancellation = NativeToolCancellationToken::default();
        let error = task
            .call(write, cancellation.clone())
            .expect_err("commit must fail");
        assert!(matches!(
            error,
            ExecutionError::Native(NativeToolError::History(HistoryError::Sqlite(
                rusqlite::Error::SqliteFailure(code, _)
            ))) if code.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY
        ));
        assert_eq!(fs::read(&path)?, b"original\r\n");
        let result = task.request_completion(StopHookRunContext {
            cancellation: &cancellation,
            estimated_cost_micros: None,
            repair_attempt: 0,
            repeated_error_count: 0,
        });
        assert!(matches!(result, Err(ExecutionError::Approval)));
        Ok(())
    })?;

    db.execute_batch("DROP TRIGGER reject_commit")?;
    fs::write(&path, b"operator revision")?;
    let state = run_headless(store.path(), |host| host.state("run"))?;
    assert_eq!(state, Some(TaskState::Recovering));
    assert_eq!(fs::read(&path)?, b"operator revision");
    assert!(
        History::read_only(store.path())?
            .stop_hook_run("run")?
            .is_none()
    );
    let empty: bool = db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM snapshots)
            AND NOT EXISTS(SELECT 1 FROM snapshot_files)
            AND NOT EXISTS(SELECT 1 FROM native_effects)
            AND NOT EXISTS(SELECT 1 FROM commit_check)",
        [],
        |row| row.get(0),
    )?;
    assert!(empty, "failed commit left a partial record");
    Ok(())
}

#[test]
fn session_exports_mask_multiline_blocks_and_large_tool_previews() -> Test {
    let root = tempfile::tempdir()?;
    let store = root.path().join("store");
    let _private = private_fs::PrivateDir::ensure(&store)?;
    let mut history = History::open(&store)?;
    history.init_desktop()?;
    let session = history.create_chat()?.session_id;
    let block = concat!(
        "回答开始\n",
        "-----BE",
        "GIN PRI",
        "VATE K",
        "EY-----\n",
        "sample-",
        "body\n",
        "-----EN",
        "D PRI",
        "VATE K",
        "EY-----\n",
        "回答结束"
    );
    let preview = concat!("工具开始\n", "api_", "key=", "sample-", "tool\n工具结束\n");
    // Above 64 KiB the exporter uses the stored preview instead of the full body.
    let body = history
        .blobs()
        .put_text([Ok(format!("{preview}{}end-of-blob", "x".repeat(64 * 1024)))])?;
    let batch = history.begin()?;
    batch.add_turn(
        &session,
        1,
        concat!(
            "请求开始。\n",
            "pass",
            "word=",
            "sample-",
            "input\n请求结束"
        ),
        block,
    )?;
    batch.add_artifact(
        &session,
        1,
        &Artifact {
            call_id: "tool".into(),
            kind: ArtifactKind::Tool,
            body,
        },
    )?;
    batch.commit()?;
    drop(history);

    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    for format in [ExportFormat::Json, ExportFormat::Markdown] {
        let DesktopReply::Exported {
            content,
            next_after: None,
            through: 1,
        } = client.command(&DesktopCommand::ExportSession {
            session_id: session.clone(),
            format,
        })?
        else {
            return Err("expected a complete one-turn export".into());
        };
        assert!(!content.contains("sample-"));
        assert!(!content.contains(concat!("PRI", "VATE K", "EY")));
        assert!(!content.contains("end-of-blob"));
        assert!(content.contains(" bytes)"));
        let masked = "[redacted sensitive output]";
        assert!(content.matches(masked).count() >= 3);
        for visible in [
            "请求开始",
            "请求结束",
            "回答开始",
            "回答结束",
            "工具开始",
            "工具结束",
        ] {
            assert!(content.contains(visible), "missing visible text: {visible}");
        }
        if matches!(format, ExportFormat::Json) {
            let value: serde_json::Value = serde_json::from_str(&content)?;
            let turn = &value["turns"][0];
            for field in [
                &turn["user"],
                &turn["assistant"],
                &turn["tools"][0]["summary"],
            ] {
                assert!(field.as_str().is_some_and(|text| text.contains(masked)));
            }
        }
    }
    drop(client);
    server.shutdown()?;
    Ok(())
}
