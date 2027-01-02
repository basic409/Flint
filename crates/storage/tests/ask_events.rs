use flint_protocol::{Confidence, ModelRole, Payload, TaskState, Usage, WireU64};
use flint_storage::{AskOutcome, AskState, History, UsageScope, UsageWrite};
use rusqlite::Connection;

#[path = "ask_events/fork.rs"]
mod fork;

type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn follow_up_requires_a_clean_answer_even_when_the_final_state_is_answered() -> Test {
    let dir = tempfile::tempdir()?;
    let mut db = History::open(dir.path())?;
    for (turn, event, allowed) in [
        (
            "denied",
            Payload::ApprovalResolved {
                request_id: "ticket".into(),
                approved: false,
            },
            false,
        ),
        (
            "fatal",
            Payload::Error {
                code: "test".into(),
                message: "failed".into(),
                retryable: false,
            },
            false,
        ),
        (
            "recovered",
            Payload::Error {
                code: "test".into(),
                message: "retry".into(),
                retryable: true,
            },
            true,
        ),
    ] {
        let usage = initial(turn);
        let mut writer = db.start_streamed_ask("chat-1", turn, turn, "one", &usage, 1)?;
        writer.record_workflow(&event)?;
        writer.finish(AskOutcome::Answered("done"), 2)?;
        assert_eq!(db.follow_up_allowed("chat-1", turn)?, allowed);
    }
    assert!(!db.follow_up_allowed("chat-1", "unknown")?);
    Ok(())
}

fn initial(id: &str) -> Usage {
    Usage {
        request_id: id.into(),
        provider: "fixture".into(),
        model: "model".into(),
        role: ModelRole::Planner,
        confidence: Confidence::Unknown,
        input_tokens: None,
        output_tokens: None,
        reasoning_tokens: None,
        cache_read_tokens: None,
        cache_write_tokens: None,
        uncached_tokens: None,
        context_used: None,
        context_limit: None,
        cost: None,
    }
}

#[test]
fn interrupted_turn_recovers_bounded_progress_without_publishing_an_answer() -> Test {
    use flint_protocol::StepState;
    use flint_storage::{SnapshotFile, SnapshotRecord, StoredBytes};
    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    db.init_desktop()?;
    db.start_streamed_ask("s", "first", "first", "约束", &initial("base"), 1)?
        .finish(AskOutcome::Answered("保留"), 2)?;
    let usage = initial("request");
    {
        let mut writer = db.start_streamed_ask("s", "task", "turn", "实现中文搜索", &usage, 3)?;
        for (id, text, state) in [
            ("step-1", "旧描述", StepState::Running),
            ("step-1", "建立索引", StepState::Completed),
            ("step-2", "核对结果", StepState::Running),
        ] {
            writer.record_workflow(&Payload::PlanUpdated {
                step_id: id.into(),
                description: text.into(),
                state,
            })?;
        }
        writer.record_tool_result("build", true, &"原始日志".repeat(5000))?;
        writer.record_delta(&Payload::ThinkingDelta {
            text: "内部思考".into(),
        })?;
        for text in [concat!("api_", "ke"), "y=隐藏值\n正在核", "对第三项"] {
            writer.record_delta(&Payload::TextDelta { text: text.into() })?;
        }
    }
    let batch = db.begin()?;
    batch.add_snapshot(&SnapshotRecord {
        snapshot_id: "snap".into(),
        session_id: "s".into(),
        task_id: "task".into(),
        turn_id: "turn".into(),
        operation_fingerprint: [1; 32],
        created_at_ms: 4,
        files: vec![SnapshotFile {
            path: root.path().join("索引.rs").to_string_lossy().into_owned(),
            existed: false,
            read_only: false,
            content: StoredBytes::Inline(vec![]),
        }],
    })?;
    batch.commit()?;
    let effect = db.begin_native_effect("snap", "edit", "write_file", None)?;
    let change = db.prepare_change("snap", "src/索引.rs", None, Some(b"contents"))?;
    effect.complete_change(change, Some(*blake3::hash(b"contents").as_bytes()))?;
    assert_eq!(db.chat_context_for_turn("s", 4096)?, db.chat_context("s")?);
    drop(db);
    let mut db = History::open(root.path())?;
    db.init_desktop()?;
    db.recover_incomplete_stop_hook_runs(5)?;
    assert_eq!(
        db.page("s", None, 1)?[0].ask_state,
        Some(AskState::Interrupted)
    );
    let answered = db.chat_context("s")?;
    assert_eq!(answered, [("约束".into(), "保留".into())]);
    assert_eq!(db.chat_context_in("s", 4096)?, answered);
    let context = db.chat_context_for_turn("s", 4096)?;
    assert_eq!(context.len(), 2);
    assert_eq!(context[0], answered[0]);
    assert_eq!(context[1].0, "实现中文搜索");
    let progress = &context[1].1;
    assert!(progress.len() <= 3072);
    for expected in [
        "interrupted",
        "中断",
        "权限",
        "建立索引",
        "Completed",
        "核对结果",
        "Running",
        "src/索引.rs",
        "正在核对第三项",
    ] {
        assert!(progress.contains(expected), "missing {expected}");
    }
    for omitted in ["旧描述", "隐藏值", "原始日志", "内部思考", "contents"] {
        assert!(!progress.contains(omitted));
    }
    Ok(())
}

#[test]
fn unfinished_context_limits_multibyte_steps_and_keeps_terminal_turn_order() -> Test {
    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    db.init_desktop()?;
    for (id, outcome) in [
        ("cancelled", AskOutcome::Cancelled),
        ("timed_out", AskOutcome::TimedOut),
        ("failed", AskOutcome::Failed),
    ] {
        let usage = initial(id);
        let mut writer = db.start_streamed_ask("s", id, id, id, &usage, 1)?;
        for step in 1..=20 {
            writer.record_workflow(&Payload::PlanUpdated {
                step_id: format!("step-{step}"),
                description: "𠮷中".repeat(80),
                state: flint_protocol::StepState::Running,
            })?;
        }
        writer.record_delta(&Payload::TextDelta {
            text: format!("{}最后片段", "流𠮷".repeat(1800)),
        })?;
        writer.finish(outcome, 2)?;
    }
    let context = db.chat_context_for_turn("s", usize::MAX)?;
    assert_eq!(context.len(), 3);
    for ((question, progress), state) in context.iter().zip(["cancelled", "timed_out", "failed"]) {
        assert_eq!(question, state);
        assert!(progress.contains(state) && progress.contains("step-20"));
        assert!(progress.contains("最后片段") && progress.len() <= 3072);
        assert!(
            progress
                .lines()
                .filter(|line| line.contains("Running"))
                .all(|line| line.len() <= 120)
        );
    }
    assert!(db.chat_context("s")?.is_empty());
    Ok(())
}

#[test]
fn completed_summary_must_leave_room_for_the_next_escaped_source() -> Test {
    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    db.init_desktop()?;
    for (id, question) in [("one", "first"), ("two", "\0"), ("three", "tail")] {
        db.start_streamed_ask("s", id, id, question, &initial(id), 1)?
            .finish(AskOutcome::Answered("done"), 2)?;
    }
    let limit = 1024;
    let batch = db.summary_batch("s", 1, limit)?.ok_or("missing source")?;
    assert_eq!(batch.target(), 1);
    assert!(batch.next_byte().is_none());
    let mut owner = History::open(root.path())?;
    let primary = initial("primary");
    let mut writer = owner.start_streamed_ask("s", "active", "active", "q", &primary, 3)?;
    writer.record_step_usage(&Usage {
        role: ModelRole::Summarizer,
        ..initial("summary")
    })?;
    // Both fit the raw memo limit. Only the second survives two JSON encodings.
    let escaped = "\\".repeat(300);
    assert!(!batch.accepts_memo(&escaped));
    assert!(db.save_summary(&batch, "summary", &escaped).is_err());
    assert_eq!(
        db.summary_batch("s", 1, limit)?.ok_or("no retry")?.input(),
        batch.input()
    );
    let memo = "约".repeat(100);
    assert!(batch.accepts_memo(&memo));
    db.save_summary(&batch, "summary", &memo)?;
    writer.finish(AskOutcome::Cancelled, 4)?;
    let next = db.summary_batch("s", 1, limit)?.ok_or("stalled")?;
    assert_eq!(next.target(), 2);
    let input: serde_json::Value = serde_json::from_str(next.input())?;
    assert_eq!(input["previous"], memo);
    assert_eq!(input["turns"][0]["user"], "\0");
    assert!(serde_json::to_vec(next.input())?.len() - 2 <= limit);
    Ok(())
}

#[test]
fn oversized_first_turn_can_start_a_bounded_summary() -> Test {
    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    db.init_desktop()?;
    let answer = "中文𠮷\n\"\\\t".repeat(12000);
    let question = "保留约束\0".repeat(500);
    let plan = Payload::PlanUpdated {
        step_id: "1".into(),
        description: "保留路径 src/中文.rs".repeat(80),
        state: flint_protocol::StepState::Completed,
    };
    let first = initial("first");
    let mut turn = db.start_streamed_ask("s", "one", "one", &question, &first, 1)?;
    turn.record_workflow(&plan)?;
    turn.finish(AskOutcome::Answered(&answer), 2)?;
    assert!(db.summary_batch("s", 96 * 1024, 6144)?.is_some());
    db.start_ask("s", "two", 2, "继续", &initial("second"), 3)?
        .finish(AskOutcome::Answered("最近的回答"), 4)?;
    assert!(db.summary_batch("s", 96 * 1024, 6144)?.is_some());
    assert!(db.summary_batch("s", 96 * 1024, 10)?.is_none());
    let before = db.chat_context("s")?;
    assert_eq!(before, [("继续".to_owned(), "最近的回答".to_owned())]);
    let mut owner = History::open(root.path())?;
    let active = initial("primary");
    let mut writer = owner.start_streamed_ask("s", "three", "three", "问", &active, 5)?;
    let mut collected = [String::new(), String::new(), String::new()];
    let mut offset = 0;
    let mut memo = String::new();
    let mut last_request = String::new();
    for n in 0..128 {
        let limit = if n % 2 == 0 { 6144 } else { 16384 };
        let batch = db
            .summary_batch("s", 96 * 1024, limit)?
            .ok_or("lost source")?;
        assert!(serde_json::to_vec(batch.input())?.len() - 2 <= limit);
        assert_eq!(batch.target(), 1);
        let input: serde_json::Value = serde_json::from_str(batch.input())?;
        assert_eq!(input["previous"], memo);
        assert_eq!(input["previous_through"], 0);
        let item = &input["turns"][0];
        assert_eq!(item["segment"]["start_byte"], offset);
        for (slot, key) in collected
            .iter_mut()
            .zip(["user", "assistant", "metadata_json"])
        {
            let fragment = item[key].as_str().ok_or("missing fragment")?;
            offset += fragment.len();
            slot.push_str(fragment);
        }
        assert_eq!(item["segment"]["end_byte"], offset);
        let usage = Usage {
            role: ModelRole::Summarizer,
            ..initial(&format!("summary-{n}"))
        };
        writer.record_step_usage(&usage)?;
        assert!(db.save_summary(&batch, "primary", "wrong role").is_err());
        if n > 0 {
            assert!(db.save_summary(&batch, &last_request, "reused").is_err());
        }
        memo = format!("accepted-{n}");
        if batch.next_byte().is_none() {
            assert_eq!(item["segment"]["total_bytes"], offset);
            let oversized = "\0".repeat(3000);
            assert!(!batch.accepts_memo(&oversized));
            assert!(
                db.save_summary(&batch, &usage.request_id, &oversized)
                    .is_err()
            );
            assert_eq!(
                db.summary_batch("s", usize::MAX, limit)?
                    .ok_or("lost final segment")?
                    .input(),
                batch.input()
            );
            let sql = Connection::open(root.path().join("history.sqlite3"))?;
            sql.execute_batch("CREATE TRIGGER refuse BEFORE INSERT ON desktop_summaries BEGIN SELECT RAISE(IGNORE); END;")?;
            assert!(db.save_summary(&batch, &usage.request_id, &memo).is_err());
            assert_eq!(db.chat_context("s")?, before);
            assert_eq!(
                db.summary_batch("s", usize::MAX, limit)?
                    .ok_or("lost draft")?
                    .input(),
                batch.input()
            );
            sql.execute_batch("DROP TRIGGER refuse")?;
            db.save_summary(&batch, &usage.request_id, &memo)?;
            assert_eq!(
                sql.query_row("SELECT count(*) FROM desktop_summary_parts", [], |r| r
                    .get::<_, i64>(0))?,
                0
            );
            break;
        }
        assert_eq!(batch.next_byte(), Some(offset));
        db.save_summary(&batch, &usage.request_id, &memo)?;
        assert!(db.save_summary(&batch, &usage.request_id, "stale").is_err());
        last_request = usage.request_id;
        assert_eq!(db.chat_context("s")?, before);
    }
    writer.finish(AskOutcome::Cancelled, 6)?;
    assert_eq!(collected[0], question);
    assert_eq!(collected[1], answer);
    let meta: serde_json::Value = serde_json::from_str(&collected[2])?;
    assert_eq!(meta["plan"][0], serde_json::to_string(&plan)?);
    let context = db.chat_context("s")?;
    assert_eq!(context.len(), 2);
    assert!(context[0].0.contains("through #1"));
    assert_eq!(context[0].1, memo);
    assert_eq!(context[1], before[0]);
    let original = db.page("s", Some(2), 1)?;
    assert_eq!(original[0].user_text, question);
    assert_eq!(original[0].assistant_text, answer);
    Ok(())
}

#[test]
fn pending_permission_blocks_summary_selection_and_publication() -> Test {
    use flint_storage::{PermissionRequestRecord, PermissionRequestState};
    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    db.init_desktop()?;
    for id in ["one", "two"] {
        db.start_streamed_ask("s", id, id, &"\\".repeat(3000), &initial(id), 1)?
            .finish(AskOutcome::Answered("done"), 2)?;
    }
    let batch = db.summary_batch("s", 1, 6144)?.ok_or("no batch")?;
    assert!(batch.next_byte().is_some());
    let mut owner = History::open(root.path())?;
    let active = initial("primary");
    let mut writer = owner.start_streamed_ask("s", "task", "turn", "问", &active, 3)?;
    writer.record_step_usage(&Usage {
        role: ModelRole::Summarizer,
        ..initial("summary")
    })?;
    assert!(!batch.accepts_memo(&"\\".repeat(3000)));
    assert!(
        db.save_summary(&batch, "summary", &"\\".repeat(3000))
            .is_err()
    );
    db.register_permission_request(&PermissionRequestRecord {
        request_id: "ask".into(),
        session_id: "s".into(),
        task_id: "task".into(),
        turn_id: "turn".into(),
        operation_fingerprint: [1; 32],
        operation: "read_file".into(),
        target: "sample".into(),
        arguments: vec![],
        impact: "read".into(),
        risk: "outside".into(),
        created_at_ms: 4,
        expires_at_ms: 10,
        state: PermissionRequestState::Pending,
        resolved_at_ms: None,
        consumed_at_ms: None,
    })?;
    assert!(db.summary_batch("s", 1, 6144)?.is_none());
    assert!(db.save_summary(&batch, "summary", "draft").is_err());
    assert!(db.reply_permission_request("ask", "s", "task", true, 5)?);
    assert!(db.summary_batch("s", 1, 6144)?.is_none());
    assert!(db.save_summary(&batch, "summary", "draft").is_err());
    assert!(db.consume_permission_request("ask", "s", "task", [1; 32], 6)?);
    assert_eq!(
        db.summary_batch("s", 1, 6144)?
            .ok_or("missing retry")?
            .input(),
        batch.input()
    );
    db.save_summary(&batch, "summary", "draft")?;
    writer.finish(AskOutcome::Cancelled, 7)?;
    Ok(())
}

#[test]
fn hosted_turns_keep_opaque_ids_and_independent_durable_cursors() -> Test {
    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    let batch = db.begin()?;
    batch.add_turn("甲", 41, "早先", "内容")?;
    batch.commit()?;
    let usage = initial("r1");
    let mut writer = db.start_streamed_ask("甲", "task", "turn-a", "问题", &usage, 1)?;
    assert_eq!(writer.first_sequence(), Some(1));
    writer.record_delta(&Payload::TextDelta {
        text: "回答".into(),
    })?;
    assert!(
        writer
            .record_delta(&Payload::TaskStateChanged {
                state: TaskState::Completed
            })
            .is_err()
    );
    let reported = Usage {
        output_tokens: Some(5),
        confidence: Confidence::Reported,
        ..initial("r1")
    };
    assert_eq!(writer.record_usage(&reported)?, UsageWrite::Updated);
    assert_eq!(writer.record_usage(&reported)?, UsageWrite::Duplicate);
    writer.finish(AskOutcome::Answered("回答"), 3)?;
    let first = db.page("甲", None, 1)?.remove(0);
    assert_eq!(first.number, 42);
    assert_eq!(first.task_id.as_deref(), Some("task"));
    assert_eq!(first.turn_id.as_deref(), Some("turn-a"));
    for (task, turn) in [("task", "new"), ("other", "turn-a")] {
        assert!(
            db.start_streamed_ask("甲", task, turn, "重复", &initial("dup"), 4)
                .is_err()
        );
    }
    assert!(
        db.start_execution("甲", "task", "turn-s", "run", 4)
            .is_err()
    );
    db.start_execution("甲", "sandbox", "turn-s", "run", 4)?;
    assert!(
        db.start_streamed_ask(
            "甲",
            "sandbox",
            "turn-s",
            "不能冒充",
            &initial("collision"),
            4
        )
        .is_err()
    );
    db.start_streamed_ask("乙", "task", "turn-a", "不同会话", &initial("r2"), 5)?
        .finish(AskOutcome::Cancelled, 6)?;
    let usage = initial("r3");
    let writer = db.start_streamed_ask("甲", "task2", "turn-b", "再问", &usage, 7)?;
    assert_eq!(writer.first_sequence(), Some(5));
    writer.finish(AskOutcome::TimedOut, 8)?;
    drop(db);
    let db = History::read_only(root.path())?;
    assert_eq!(db.event_head("乙")?, 2);
    assert_eq!(db.event_head("甲")?, 7);
    assert_eq!(db.event_head("丙")?, 0);
    let turns = db.page("甲", None, 10)?;
    assert_eq!(
        turns
            .iter()
            .map(|turn| (
                turn.number,
                turn.task_id.as_deref(),
                turn.turn_id.as_deref()
            ))
            .collect::<Vec<_>>(),
        [
            (43, Some("task2"), Some("turn-b")),
            (42, Some("task"), Some("turn-a")),
            (41, None, None),
        ]
    );
    let events = db.events_after("甲", 0, 7)?;
    assert_eq!(events.len(), 7);
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event.sequence, WireU64(1 + index as u64));
        assert_eq!(event.session_id, "甲");
        assert_eq!(event.turn_id, if index < 4 { "turn-a" } else { "turn-b" });
        assert_eq!(event.task_id, if index < 4 { "task" } else { "task2" });
        assert_eq!(
            db.events_after("甲", index as u64, 1)?,
            std::slice::from_ref(event)
        );
    }
    assert_ne!(events[0].event_id, db.events_after("乙", 0, 1)?[0].event_id);
    assert!(matches!(&events[2].payload, Payload::UsageUpdated { usage } if **usage == reported));
    assert!(matches!(
        events[3].payload,
        Payload::TaskStateChanged {
            state: TaskState::Completed
        }
    ));
    assert!(matches!(&events[5].payload, Payload::Error { code, .. } if code == "ask_timeout"));
    assert!(matches!(
        events[6].payload,
        Payload::TaskStateChanged {
            state: TaskState::Failed
        }
    ));
    assert!(db.events_after("甲", 7, 1)?.is_empty());
    assert!(db.events_after("甲", 0, 0).is_err());
    assert!(db.events_after("甲", 0, 101).is_err());
    assert!(db.events_after("甲", u64::MAX, 1).is_err());
    Ok(())
}

#[test]
fn interrupted_stream_revokes_only_its_unspent_approvals_atomically() -> Test {
    use flint_storage::{PermissionRequestRecord, PermissionRequestState, PermissionRevocation};
    let temp = tempfile::tempdir()?;
    let mut db = History::open(temp.path())?;
    let mut owner = History::open(temp.path())?;
    for session in ["active", "sibling"] {
        let usage = initial(session);
        let mut writer = owner.start_streamed_ask(session, "task", "turn", "q", &usage, 1)?;
        let ticket = PermissionRequestRecord {
            request_id: session.into(),
            session_id: session.into(),
            task_id: "task".into(),
            turn_id: "turn".into(),
            operation_fingerprint: [4; 32],
            operation: "cli_review".into(),
            target: "fixture".into(),
            arguments: vec![],
            impact: "read".into(),
            risk: "local".into(),
            created_at_ms: 2,
            expires_at_ms: 20,
            state: PermissionRequestState::Pending,
            resolved_at_ms: None,
            consumed_at_ms: None,
        };
        db.register_permission_request(&ticket)?;
        if session == "active" {
            writer.record_workflow(&Payload::ApprovalRequested {
                request_id: ticket.request_id,
                call_id: "review".into(),
                operation: ticket.operation,
                target: ticket.target,
                arguments: ticket.arguments,
                impact: ticket.impact,
                risk: ticket.risk,
            })?;
            assert!(db.reply_permission_request("active", session, "task", true, 3)?);
        }
    }
    let sql = Connection::open(temp.path().join("history.sqlite3"))?;
    sql.execute_batch("CREATE TRIGGER reject_resolution BEFORE INSERT ON session_events
        WHEN json_extract(NEW.payload_json,'$.type')='ApprovalResolved' BEGIN SELECT RAISE(IGNORE); END;")?;
    assert!(db.interrupt_chat("active", 4).is_err());
    assert_eq!(
        db.permission_request("active")?.ok_or("ticket")?.state,
        PermissionRequestState::Approved
    );
    assert_eq!(db.event_head("active")?, 2);
    sql.execute_batch("DROP TRIGGER reject_resolution")?;
    db.interrupt_chat("active", 5)?;
    db.interrupt_chat("active", 6)?;
    assert_eq!(
        db.permission_revocation("active")?,
        Some((PermissionRevocation::Interrupted, 5))
    );
    assert_eq!(
        db.permission_request("active")?
            .ok_or("audit")?
            .resolved_at_ms,
        Some(3)
    );
    assert!(!db.consume_permission_request("active", "active", "task", [4; 32], 7)?);
    assert_eq!(
        db.permission_request("sibling")?.ok_or("sibling")?.state,
        PermissionRequestState::Pending
    );
    let events = db.events_after("active", 2, 10)?;
    assert_eq!(events.len(), 3);
    assert!(
        matches!(&events[0].payload, Payload::ApprovalResolved { request_id, approved: false } if request_id == "active")
    );
    db.recover_incomplete_stop_hook_runs(21)?;
    assert_eq!(
        db.permission_revocation("sibling")?,
        Some((PermissionRevocation::Expired, 21))
    );
    // The sibling's approval never reached the event stream.
    assert_eq!(db.event_head("sibling")?, 3);
    Ok(())
}

#[test]
fn journal_failure_rolls_back_admission_billing_answer_and_owner_recovery() -> Test {
    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    let sql = Connection::open(root.path().join("history.sqlite3"))?;
    let refuse = "CREATE TRIGGER block_delta BEFORE INSERT ON session_events BEGIN SELECT RAISE(IGNORE); END;";
    let allow = "DROP TRIGGER block_delta;";
    let usage = initial("request");
    sql.execute_batch(refuse)?;
    assert!(
        db.start_streamed_ask("s", "t", "a", "问", &usage, 1)
            .is_err()
    );
    assert!(db.page("s", None, 1)?.is_empty());
    assert_eq!(db.usage_totals(UsageScope::Session("s"))?.request_count, 0);
    sql.execute_batch(allow)?;
    let mut writer = db.start_streamed_ask("s", "t", "a", "问", &usage, 2)?;
    sql.execute_batch(refuse)?;
    let reported = Usage {
        output_tokens: Some(8),
        confidence: Confidence::Reported,
        ..initial("request")
    };
    assert!(writer.record_usage(&reported).is_err());
    assert!(writer.finish(AskOutcome::Answered("错误发布"), 3).is_err());
    assert!(db.recover_incomplete_stop_hook_runs(4).is_err());
    assert_eq!(
        db.usage_totals(UsageScope::Session("s"))?.output_tokens,
        None
    );
    assert_eq!(
        db.page("s", None, 1)?[0].ask_state,
        Some(AskState::Streaming)
    );
    assert!(db.page("s", None, 1)?[0].assistant_text.is_empty());
    assert_eq!(db.event_head("s")?, 1);
    sql.execute_batch(allow)?;
    db.recover_incomplete_stop_hook_runs(5)?;
    db.recover_incomplete_stop_hook_runs(6)?;
    let events = db.events_after("s", 1, 5)?;
    assert_eq!(events.len(), 2);
    assert!(matches!(&events[0].payload, Payload::Error { code, .. } if code == "ask_interrupted"));
    assert!(matches!(
        events[1].payload,
        Payload::TaskStateChanged {
            state: TaskState::Failed
        }
    ));
    assert_eq!(
        db.page("s", None, 1)?[0].ask_state,
        Some(AskState::Interrupted)
    );
    Ok(())
}

#[test]
fn version_ten_asks_retain_answers_and_usage_without_invented_events() -> Test {
    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    db.start_ask("s", "old", 1, "旧", &initial("old"), 1)?
        .finish(AskOutcome::Answered("原文"), 2)?;
    let turns = db.page("s", None, 1)?;
    assert_eq!(turns[0].task_id, None);
    assert_eq!(turns[0].turn_id, None);
    let billing = db.usage_page(UsageScope::Session("s"), None, 1)?;
    drop(db);
    Connection::open(root.path().join("history.sqlite3"))?.execute_batch(
        "DROP TABLE session_events; DROP INDEX ask_stream_tasks; DROP INDEX ask_stream_turns;
         ALTER TABLE ask_requests DROP COLUMN stream_task;
         ALTER TABLE ask_requests DROP COLUMN stream_turn; PRAGMA user_version=10;",
    )?;
    let old = History::read_only(root.path())?;
    assert_eq!(old.schema_version(), 10);
    assert!(old.events_after("s", 0, 1)?.is_empty());
    drop(old);
    let db = History::open(root.path())?;
    assert_eq!(db.schema_version(), 11);
    let migrated = db.page("s", None, 1)?;
    assert_eq!(migrated, turns);
    assert_eq!(migrated[0].task_id, None);
    assert_eq!(migrated[0].turn_id, None);
    assert_eq!(db.usage_page(UsageScope::Session("s"), None, 1)?, billing);
    assert_eq!(db.event_head("s")?, 0);
    Ok(())
}

#[test]
fn hosted_usage_cannot_change_the_reserved_tariff_or_context_limit() -> Test {
    use flint_protocol::CostSnapshot;
    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    let quote = CostSnapshot {
        confidence: Confidence::Unknown,
        source: "catalog".into(),
        price_version: "one".into(),
        price_effective_from_ms: Some(WireU64(1)),
        input_tier: None,
        input_price: Some("1".into()),
        output_price: Some("3".into()),
        cache_read_price: None,
        cache_write_price: None,
        currency: "USD".into(),
        display_currency: "USD".into(),
        exchange_rate: "1".into(),
        multiplier: "1".into(),
        original_cost: None,
        display_cost: None,
    };
    let start = Usage {
        cost: Some(quote.clone()),
        context_limit: Some(8192),
        ..initial("quoted")
    };
    let mut writer = db.start_streamed_ask("s", "task", "turn", "question", &start, 1)?;
    let report = Usage {
        output_tokens: Some(2),
        confidence: Confidence::Reported,
        ..start.clone()
    };
    for changed in [
        Usage {
            cost: None,
            ..report.clone()
        },
        Usage {
            context_limit: None,
            ..report.clone()
        },
        Usage {
            cost: Some(CostSnapshot {
                input_tier: Some(Box::new(flint_protocol::InputPriceTier {
                    starts_at: 1,
                    input_price: Some("0".into()),
                    output_price: Some("0".into()),
                    cache_read_price: None,
                    cache_write_price: None,
                })),
                ..quote.clone()
            }),
            ..report.clone()
        },
        Usage {
            cost: Some(CostSnapshot {
                price_version: "two".into(),
                ..quote.clone()
            }),
            ..report.clone()
        },
        Usage {
            cost: Some(CostSnapshot {
                multiplier: "0".into(),
                ..quote
            }),
            ..report.clone()
        },
    ] {
        assert!(matches!(
            writer.record_usage(&changed),
            Err(flint_storage::HistoryError::UsageIdentity)
        ));
    }
    assert_eq!(writer.record_usage(&report)?, UsageWrite::Updated);
    writer.finish(AskOutcome::Cancelled, 2)?;
    assert_eq!(db.event_head("s")?, 3);
    assert_eq!(
        db.usage_page(UsageScope::Task("task"), None, 1)?[0].usage,
        report
    );
    Ok(())
}

#[test]
fn worktree_upgrade_preserves_ask_and_recovers_one_unfinished_step() -> Test {
    use flint_storage::WorktreeRecord;
    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    db.start_streamed_ask("s", "ask", "a", "起点", &initial("usage"), 1)?
        .finish(AskOutcome::Answered("回答"), 2)?;
    let saved = db.events_after("s", 0, 100)?;
    assert_eq!(db.schema_version(), 11);
    let reader = History::read_only(root.path())?;
    assert_eq!(reader.events_after("s", 0, 100)?, saved);
    db.enable_code_tasks()?;
    db.enable_code_tasks()?;
    assert_eq!(db.schema_version(), 12);
    assert_eq!(db.events_after("s", 0, 100)?, saved);
    db.start_execution("s", "task", "t", "run", 3)?;
    let tree = WorktreeRecord {
        repository: "repo".into(),
        checkout: "checkout".into(),
        branch: "flint/task".into(),
        base_commit: "base".into(),
    };
    let digest = *blake3::hash(b"change").as_bytes();
    let writes = [("a.txt", digest), ("b.txt", digest)];
    db.attach_plan("run", "编辑", &tree, &writes, false)?;
    // A reader opened before the table swap must see both kinds of owner.
    let mixed = db.events_after("s", 0, 100)?;
    assert_eq!(reader.events_after("s", 0, 100)?, mixed);
    assert_eq!(reader.page("s", None, 1)?, db.page("s", None, 1)?);
    let mut cursor = 0;
    for pair in mixed.chunks(2) {
        let page = reader.events_after("s", cursor, 2)?;
        assert_eq!(page, pair);
        cursor += pair.len() as u64;
    }
    assert!(
        db.start_streamed_ask("s", "new", "t", "冲突", &initial("other"), 4)
            .is_err()
    );
    assert_eq!(db.page("s", None, 1)?[0].turn_id.as_deref(), Some("t"));
    let cursor = db.event_head("s")?;
    assert!(db.begin_code_write("run", 2, "b.txt", &digest).is_err());
    assert!(
        db.begin_code_write("run", 1, "renamed.txt", &digest)
            .is_err()
    );
    assert_eq!(db.event_head("s")?, cursor);
    db.begin_code_write("run", 1, "a.txt", &digest)?;
    assert!(db.finish_code_write("run", 1, "missing").is_err());
    let plan = db.code_plan("run")?.ok_or("missing plan")?;
    assert_eq!(
        plan.steps[0].started_sequence,
        Some(i64::try_from(cursor)? + 2)
    );
    assert!(plan.steps[0].completed_sequence.is_none());
    drop(db);
    let mut db = History::open(root.path())?;
    db.recover_incomplete_stop_hook_runs(10)?;
    db.recover_incomplete_stop_hook_runs(11)?;
    assert_eq!(db.code_plan("run")?, Some(plan));
    assert_eq!(db.execution_state("run")?, Some(TaskState::Recovering));
    let tail = db.events_after("s", cursor, 100)?;
    assert_eq!(tail.len(), 3);
    assert!(matches!(
        tail[2].payload,
        Payload::TaskStateChanged {
            state: TaskState::Recovering
        }
    ));
    assert!(db.begin_code_write("run", 1, "a.txt", &digest).is_err());
    Ok(())
}

#[test]
fn bounded_replay_keeps_high_keys_byte_boundaries_and_missing_owners_visible() -> Test {
    let root = tempfile::tempdir()?;
    let mut db = History::open(root.path())?;
    db.start_streamed_ask("s", "ask", "a", "question", &initial("usage"), 1)?
        .finish(AskOutcome::Answered("answer"), 2)?;
    db.enable_code_tasks()?;
    let writer = Connection::open(root.path().join("history.sqlite3"))?;
    writer.execute_batch(
        "PRAGMA foreign_keys=ON;
         DELETE FROM session_events;
         WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<100)
         INSERT INTO session_events
         SELECT 's',9223372036854775707+i,1,i,json_object('type','TextDelta','text','x') FROM n;",
    )?;
    let last = i64::MAX as u64;
    for limit in [1, 2, 32, 100] {
        let mut cursor = last - 101;
        while cursor < last {
            let page = db.events_after("s", cursor, limit)?;
            assert_eq!(page.len() as u64, (last - cursor).min(u64::from(limit)));
            for item in page {
                cursor += 1;
                assert_eq!(item.sequence, WireU64(cursor));
            }
        }
        assert!(db.events_after("s", cursor, limit)?.is_empty());
    }
    assert!(db.events_after("s", last + 1, 1).is_err());
    writer.execute(
        "UPDATE session_events SET payload_json=json_object('type','TextDelta','text',?1)
         WHERE sequence=?2",
        rusqlite::params!["x".repeat(256 * 1024), i64::MAX - 1],
    )?;
    for cursor in last - 3..last {
        let page = db.events_after("s", cursor, 3)?;
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].sequence, WireU64(cursor + 1));
    }
    // v12's foreign key still permits events for a turn with no stream owner.
    writer.execute("DELETE FROM ask_requests", [])?;
    assert!(db.events_after("s", last - 1, 1).is_err());
    Ok(())
}

#[test]
fn local_usage_window_counts_only_dated_turns_and_latest_request_snapshots() -> Test {
    let dir = tempfile::tempdir()?;
    let mut db = History::open(dir.path())?;
    db.start_ask("old", "before", 1, "earlier", &initial("earlier"), 99)?
        .finish(AskOutcome::Answered("answer"), 100)?;
    let first = initial("first");
    let mut turn = db.start_streamed_ask("active", "task", "turn", "question", &first, 100)?;
    for count in [4, 9] {
        turn.record_usage(&Usage {
            input_tokens: Some(count),
            output_tokens: Some(0),
            confidence: Confidence::Reported,
            ..initial("first")
        })?;
    }
    turn.record_step_usage(&Usage {
        input_tokens: Some(1),
        role: ModelRole::Summarizer,
        ..initial("step")
    })?;
    turn.finish(AskOutcome::Cancelled, 101)?;
    let batch = db.begin()?;
    batch.add_turn("legacy", 1, "undated", "answer")?;
    batch.commit()?;
    for version in [11, 12] {
        if version == 12 {
            db.enable_code_tasks()?;
        }
        let reader = History::report_reader(dir.path())?;
        assert_eq!(reader.schema_version(), version);
        let mut visited = Vec::new();
        let stats = reader.usage_statistics_with(Some(100..=100), |usage| {
            visited.push(usage.request_id.clone());
            Ok(())
        })?;
        visited.sort();
        assert_eq!(visited, ["first", "step"]);
        assert_eq!((stats.session_count, stats.message_count), (1, 1));
        assert_eq!(stats.totals.request_count, 2);
        assert_eq!(stats.totals.input_tokens, Some(10));
        assert_eq!(stats.totals.output_tokens, None);
        let all = reader.usage_statistics_with(None, |_| Ok(()))?;
        assert_eq!((all.session_count, all.message_count), (3, 5));
        assert_eq!(all.totals.request_count, 3);
        assert_eq!(
            reader
                .usage_statistics_with(Some(101..=200), |_| Ok(()))?
                .totals
                .request_count,
            0
        );
        let early = reader.usage_statistics_with(Some(1..=99), |_| Ok(()))?;
        assert_eq!((early.message_count, early.totals.request_count), (2, 1));
    }
    Ok(())
}
