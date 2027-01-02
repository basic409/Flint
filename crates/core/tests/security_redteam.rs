//! Recovery and diagnostic privacy checks using disposable workspaces.
use flint_core::{
    CheckCommand, CheckResult, HookLimits, HookOutcome, NativeToolCancellationToken,
    NativeToolContext, NativeToolError, NativeToolResult, NativeTools, StopHook, StopHookError,
    StopHookRunContext, StopHookRunIdentity, StopHookRunner,
};
use flint_protocol::AgentMode;
use flint_storage::{History, StopHookCheckState, StopHookRunState};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

type Test = Result<(), Box<dyn std::error::Error>>;

fn context(call_id: &str) -> NativeToolContext<'_> {
    NativeToolContext {
        session_id: "session",
        task_id: "task",
        turn_id: "turn",
        call_id,
        mode: AgentMode::SandboxAuto,
        plan_approved: false,
        approved_plan_scope: &[],
        can_intercept_effects: true,
        approval_request_id: None,
        now_ms: 100,
        deadline: Instant::now() + Duration::from_secs(30),
        cancellation: NativeToolCancellationToken::default(),
    }
}

#[test]
fn snapshot_insert_failure_leaves_no_edit_or_partial_record_and_allows_retry() -> Test {
    for stage in [
        "BEFORE INSERT ON snapshots",
        "AFTER INSERT ON snapshot_files",
    ] {
        let work = tempfile::tempdir()?;
        let store = tempfile::tempdir()?;
        let mut tools = NativeTools::open(work.path(), History::open(store.path())?)?;
        let path = Path::new("记录.txt");
        let original = "初稿\r\n";
        fs::write(work.path().join(path), original)?;
        let db = rusqlite::Connection::open(store.path().join("history.sqlite3"))?;
        db.execute_batch(&format!(
            "CREATE TRIGGER unavailable {stage}
             BEGIN SELECT RAISE(ABORT, 'snapshot unavailable'); END;"
        ))?;

        let check = |result: Result<NativeToolResult, NativeToolError>| -> Test {
            assert!(
                matches!(&result, Err(NativeToolError::History(e)) if e.to_string().contains("snapshot unavailable")),
                "{stage}: expected a snapshot failure, got {result:?}"
            );
            assert_eq!(fs::read(work.path().join(path))?, original.as_bytes());
            assert!(!work.path().join("new").try_exists()?);
            let empty: bool = db.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM snapshots)
                    AND NOT EXISTS(SELECT 1 FROM snapshot_files)
                    AND NOT EXISTS(SELECT 1 FROM native_effects)",
                [],
                |row| row.get(0),
            )?;
            assert!(empty, "{stage}: an incomplete edit survived rollback");
            Ok(())
        };
        check(tools.write_file(&context("write"), path, b"revision"))?;
        check(tools.create_file(&context("create"), Path::new("new/docs/note"), b"new"))?;
        check(tools.replace_in_file(&context("replace"), path, "初稿", "定稿", None))?;
        let patch = "@@ -1,1 +1,1 @@\n-初稿\n+定稿";
        check(tools.apply_patch(&context("patch"), path, patch))?;

        db.execute_batch("DROP TRIGGER unavailable")?;
        let NativeToolResult::Completed {
            snapshot_id: Some(id),
            ..
        } = tools.apply_patch(&context("retry"), path, patch)?
        else {
            return Err("retry did not commit a snapshot".into());
        };
        assert_eq!(fs::read_to_string(work.path().join(path))?, "定稿\r\n");
        let history = History::read_only(store.path())?;
        let saved = history.before_image("session", "turn", &id)?;
        assert_eq!(saved.content.as_deref(), Some(original.as_bytes()));
        assert!(
            history
                .unconfirmed_native_effect("session", "task")?
                .is_none()
        );
    }
    Ok(())
}

#[test]
fn patch_error_keeps_line_numbers_and_masks_the_expected_line_preview() -> Test {
    let work = tempfile::tempdir()?;
    let store = tempfile::tempdir()?;
    let mut tools = NativeTools::open(work.path(), History::open(store.path())?)?;
    let path = Path::new("config.txt");
    let original = "section\nlocal-only-value\n";
    fs::write(work.path().join(path), original)?;
    let patch = concat!(
        "@@ -1,2 +1,2 @@\n section\n-",
        "api_",
        "key=",
        "sample-",
        "old\n+updated"
    );
    let error = tools
        .apply_patch(&context("patch"), path, patch)
        .expect_err("second line does not match");
    assert!(matches!(error, NativeToolError::PatchMismatch(_)));
    let message = error.to_string();
    assert!(message.contains("target line 2") && message.contains("section"));
    assert!(message.contains("[redacted sensitive output]"));
    assert!(!message.contains("sample-old") && !message.contains("local-only-value"));
    assert_eq!(fs::read_to_string(work.path().join(path))?, original);
    Ok(())
}

struct InterruptedCheck {
    cancelled: bool,
}

impl StopHookRunner for InterruptedCheck {
    fn run(
        &mut self,
        check: &CheckCommand,
        _: Duration,
        _: &NativeToolCancellationToken,
    ) -> Result<CheckResult, StopHookError> {
        Ok(CheckResult {
            check_id: check.id.clone(),
            exit_code: None,
            timed_out: !self.cancelled,
            cancelled: self.cancelled,
            summary: concat!("started\r\n", "pass", "word=", "sample-", "log\r\nstopped").into(),
        })
    }
}

#[test]
fn interrupted_check_persists_a_masked_log_and_leaves_the_next_check_pending() -> Test {
    let hook = StopHook::new(
        vec![
            CheckCommand::new("compile", "fixture", vec![]),
            CheckCommand::new("test", "fixture", vec![]),
        ],
        HookLimits::default(),
    )?;
    for (cancelled, run_state, check_state) in [
        (
            true,
            StopHookRunState::Cancelled,
            StopHookCheckState::Cancelled,
        ),
        (
            false,
            StopHookRunState::TimedOut,
            StopHookCheckState::TimedOut,
        ),
    ] {
        let store = tempfile::tempdir()?;
        let outcome = hook.run_persisted(
            &mut InterruptedCheck { cancelled },
            &mut History::open(store.path())?,
            &StopHookRunIdentity {
                run_id: "run".into(),
                session_id: "session".into(),
                task_id: "task".into(),
                turn_id: "turn".into(),
            },
            StopHookRunContext {
                cancellation: &NativeToolCancellationToken::default(),
                estimated_cost_micros: None,
                repair_attempt: 0,
                repeated_error_count: 0,
            },
        )?;
        let log = "started\n[redacted sensitive output]\nstopped\n";
        match outcome {
            HookOutcome::Cancelled { completed } if cancelled => assert!(completed.is_empty()),
            HookOutcome::FailedCheck { result } if !cancelled => {
                assert!(result.timed_out);
                assert_eq!(result.summary, log);
            }
            _ => return Err("unexpected interrupted check outcome".into()),
        }
        let run = History::read_only(store.path())?
            .stop_hook_run("run")?
            .ok_or("missing run after reopening history")?;
        assert_eq!(run.state, run_state);
        assert_eq!(run.checks[0].state, check_state);
        assert_eq!(run.checks[0].summary.as_deref(), Some(log));
        assert_eq!(run.checks[1].state, StopHookCheckState::Pending);
        assert!(run.checks[1].started_at_ms.is_none());
    }
    Ok(())
}
