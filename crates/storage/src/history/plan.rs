//! Durable positions for an ordered plan of native file writes. Persist only
//! the target and content digest. A checkpoint cannot recreate an invocation.
use super::{History, HistoryError, Result, events, version};
use flint_protocol::{Payload, StepState, TaskState};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

#[derive(Debug, PartialEq, Eq)]
pub struct WorktreeRecord {
    pub repository: String,
    pub checkout: String,
    pub branch: String,
    pub base_commit: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CodeStep {
    pub call_id: String,
    pub target: String,
    pub content_hash: [u8; 32],
    pub started_sequence: Option<i64>,
    pub completed_sequence: Option<i64>,
    pub snapshot_id: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CodePlan {
    pub tree: WorktreeRecord,
    pub steps: Vec<CodeStep>,
}

fn invalid() -> HistoryError {
    HistoryError::Invalid("invalid or stale code checkpoint")
}

fn owner(tx: &Transaction<'_>, run: &str) -> Result<(String, u32)> {
    Ok(tx.query_row(
        "SELECT c.session_id,c.turn_no FROM code_tasks c JOIN task_executions e USING(run_id)
        WHERE c.run_id=?1 AND e.state='running'",
        [run],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

impl History {
    /// Opt in before opening session readers. Uniformly preserve v11 for stores
    /// that only serve existing Ask/history clients.
    pub fn enable_code_tasks(&mut self) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        match version(&tx)? {
            11 => {
                tx.execute_batch(include_str!("../plan_schema.sql"))?;
                // v12 replaces session_events. Restore the catalog's head-turn
                // lookup before any existing desktop reader can see the swap.
                if tx.table_exists(None, "desktop_sessions")? {
                    tx.execute_batch(events::TURN_INDEX)?;
                }
            }
            12 => (),
            other => return Err(HistoryError::Version(other)),
        }
        tx.commit()?;
        self.schema_version = 12;
        Ok(())
    }

    pub fn attach_plan(
        &mut self,
        run: &str,
        prompt: &str,
        tree: &WorktreeRecord,
        writes: &[(&str, [u8; 32])],
        dirty: bool,
    ) -> Result<()> {
        if prompt.trim().is_empty() || prompt.len() > 65536 || !(1..=100).contains(&writes.len()) {
            return Err(invalid());
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (session, turn): (String, u32) = tx.query_row(
            "SELECT e.session_id,(SELECT COALESCE(MAX(turn_no),0)+1 FROM turns WHERE session_id=e.session_id)
             FROM task_executions e WHERE run_id=?1 AND state='running'
             AND NOT EXISTS (SELECT 1 FROM turn_owners o WHERE o.session_id=e.session_id AND o.stream_turn=e.turn_id)",
            [run], |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        tx.execute(
            "INSERT INTO turns(session_id,turn_no,user_text,assistant_text) VALUES(?1,?2,?3,'')",
            params![session, turn, prompt],
        )?;
        tx.execute(
            "INSERT INTO code_tasks(run_id,session_id,turn_no,repository,checkout,branch,base_commit)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![run, session, turn, tree.repository, tree.checkout, tree.branch, tree.base_commit],
        )?;
        events::append(
            &tx,
            &session,
            turn,
            &Payload::WorktreeUpdated {
                path: tree.checkout.to_owned(),
                branch: tree.branch.to_owned(),
                dirty,
            },
        )?;
        for (index, (target, digest)) in writes.iter().enumerate() {
            if target.is_empty() || target.len() > 256 {
                return Err(invalid());
            }
            let ordinal = u32::try_from(index + 1).map_err(|_| invalid())?;
            let call_id = format!("{run}:{ordinal}");
            tx.execute(
                "INSERT INTO code_steps(run_id,ordinal,call_id,target,content_hash) VALUES(?1,?2,?3,?4,?5)",
                params![run, ordinal, call_id, target, digest],
            )?;
            events::append(
                &tx,
                &session,
                turn,
                &Payload::PlanUpdated {
                    step_id: call_id,
                    description: (*target).into(),
                    state: StepState::Pending,
                },
            )?;
        }
        status(&tx, run, TaskState::Running)?;
        tx.commit()?;
        Ok(())
    }

    pub fn begin_code_write(
        &mut self,
        run: &str,
        ordinal: u32,
        target: &str,
        digest: &[u8; 32],
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (session, turn) = owner(&tx, run)?;
        let call_id = format!("{run}:{ordinal}");
        events::append(
            &tx,
            &session,
            turn,
            &Payload::PlanUpdated {
                step_id: call_id.to_owned(),
                description: target.into(),
                state: StepState::Running,
            },
        )?;
        let sequence = events::append(
            &tx,
            &session,
            turn,
            &Payload::ToolStarted {
                call_id,
                tool: "write_file".into(),
                detail: None,
            },
        )?;
        let sequence = i64::try_from(sequence).map_err(|_| invalid())?;
        let changed = tx.execute(
            "UPDATE code_steps SET started_sequence=?1 WHERE run_id=?2 AND ordinal=?3
            AND target=?4 AND content_hash=?5 AND started_sequence IS NULL
            AND NOT EXISTS(SELECT 1 FROM code_steps WHERE run_id=?2 AND ordinal<?3 AND completed_sequence IS NULL)",
            params![sequence, run, ordinal, target, digest],
        )?;
        if changed != 1 {
            return Err(invalid());
        }
        tx.commit()?;
        Ok(())
    }

    pub fn mark_worktree_dirty(&mut self, run: &str) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (session, turn) = owner(&tx, run)?;
        let (path, branch) = tx.query_row(
            "SELECT checkout,branch FROM code_tasks WHERE run_id=?1",
            [run],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        events::append(
            &tx,
            &session,
            turn,
            &Payload::WorktreeUpdated {
                path,
                branch,
                dirty: true,
            },
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn finish_code_write(&mut self, run: &str, ordinal: u32, snapshot: &str) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (session, turn) = owner(&tx, run)?;
        let (call_id, target): (String, String) = tx.query_row(
            "SELECT s.call_id,s.target FROM code_steps s JOIN task_executions e USING(run_id)
            JOIN native_effects n ON n.session_id=e.session_id AND n.task_id=e.task_id AND n.turn_id=e.turn_id AND n.call_id=s.call_id
            WHERE s.run_id=?1 AND ordinal=?2 AND n.snapshot_id=?3 AND n.operation='write_file' AND n.completed_at_ms IS NOT NULL
              AND s.started_sequence IS NOT NULL AND s.completed_sequence IS NULL",
            params![run, ordinal, snapshot], |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        events::append(
            &tx,
            &session,
            turn,
            &Payload::ToolCompleted {
                call_id: call_id.to_owned(),
                success: true,
                output: None,
            },
        )?;
        events::append(
            &tx,
            &session,
            turn,
            &Payload::PlanUpdated {
                step_id: call_id.to_owned(),
                description: target,
                state: StepState::Completed,
            },
        )?;
        let sequence = events::append(
            &tx,
            &session,
            turn,
            &Payload::CheckpointSaved {
                checkpoint_id: call_id,
            },
        )?;
        let sequence = i64::try_from(sequence).map_err(|_| invalid())?;
        let changed = tx.execute(
            "UPDATE code_steps SET completed_sequence=?1,snapshot_id=?2 WHERE run_id=?3 AND ordinal=?4",
            params![sequence, snapshot, run, ordinal],
        )?;
        if changed != 1 {
            return Err(invalid());
        }
        tx.commit()?;
        Ok(())
    }

    /// Report a reconciliation boundary without modifying the original call or
    /// its disposition. Repeated inspections of the same fault are idempotent.
    pub fn report_code_issue(&mut self, run: &str, code: &str, message: &str) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (session, turn): (String, u32) = tx.query_row(
            "SELECT session_id,turn_no FROM code_tasks WHERE run_id=?1",
            [run],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let last: Option<String> = tx
            .query_row(
                "SELECT payload_json FROM session_events WHERE session_id=?1 AND turn_no=?2
             ORDER BY sequence DESC LIMIT 1",
                params![session, turn],
                |row| row.get(0),
            )
            .optional()?;
        let issue = Payload::Error {
            code: code.into(),
            message: message.into(),
            retryable: false,
        };
        let previous = last
            .as_deref()
            .map(serde_json::from_str::<Payload>)
            .transpose()
            .map_err(|_| invalid())?;
        if previous.as_ref() != Some(&issue) {
            events::append(&tx, &session, turn, &issue)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn code_plan(&self, run: &str) -> Result<Option<CodePlan>> {
        if self.schema_version < 12 {
            return Ok(None);
        }
        let Some(tree) = self
            .db
            .query_row(
                "SELECT repository,checkout,branch,base_commit FROM code_tasks WHERE run_id=?1",
                [run],
                |r| {
                    Ok(WorktreeRecord {
                        repository: r.get(0)?,
                        checkout: r.get(1)?,
                        branch: r.get(2)?,
                        base_commit: r.get(3)?,
                    })
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        let mut stmt = self.db.prepare(
            "SELECT call_id,target,content_hash,started_sequence,completed_sequence,snapshot_id
             FROM code_steps WHERE run_id=?1 ORDER BY ordinal",
        )?;
        let steps = stmt
            .query_map([run], |r| {
                Ok(CodeStep {
                    call_id: r.get(0)?,
                    target: r.get(1)?,
                    content_hash: r.get(2)?,
                    started_sequence: r.get(3)?,
                    completed_sequence: r.get(4)?,
                    snapshot_id: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if steps.is_empty() {
            return Err(invalid());
        }
        Ok(Some(CodePlan { tree, steps }))
    }
}

// A completed execution only certifies its checks. A checkout still needs
// human review. Legacy executions without a checkout end at Completed.
pub(super) fn after_verification(db: &Connection, run: &str) -> Result<TaskState> {
    let code: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM code_tasks WHERE run_id=?1)",
        [run],
        |row| row.get(0),
    )?;
    Ok(if code {
        TaskState::AwaitingReview
    } else {
        TaskState::Completed
    })
}

pub(super) fn status(tx: &Transaction<'_>, run: &str, state: TaskState) -> Result<()> {
    let identity: Option<(String, u32)> = tx
        .query_row(
            "SELECT session_id,turn_no FROM code_tasks WHERE run_id=?1",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((session, turn)) = identity {
        events::append(tx, &session, turn, &Payload::TaskStateChanged { state })?;
    }
    Ok(())
}

pub(super) fn verifying(tx: &Transaction<'_>, run: &str) -> Result<()> {
    let incomplete: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM code_steps WHERE run_id=?1 AND completed_sequence IS NULL)",
        [run],
        |r| r.get(0),
    )?;
    if incomplete {
        return Err(invalid());
    }
    status(tx, run, TaskState::Verifying)
}

pub(super) fn interrupt(tx: &Transaction<'_>) -> Result<()> {
    let mut stmt = tx.prepare(
        "SELECT session_id,turn_no FROM code_tasks JOIN task_executions USING(run_id,session_id)
         WHERE state IN ('running','verifying')",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let session: String = row.get(0)?;
        let turn = row.get(1)?;
        events::append(
            tx,
            &session,
            turn,
            &Payload::TaskStateChanged {
                state: TaskState::Recovering,
            },
        )?;
    }
    Ok(())
}
