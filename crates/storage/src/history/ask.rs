//! An Ask answer is not a task completion. It carries no execution rights and never
//! transitions a sandbox task. Persist usage even if the stream later fails.
use super::{History, HistoryError, Result, UsageWrite, events, validate_stop_hook_id};
use flint_protocol::{Confidence, ModelRole, Payload, TaskState, Usage};
use rusqlite::{OptionalExtension, TransactionBehavior, params};

pub use flint_protocol::AskState;

pub(super) fn parse_state(state: String) -> Result<AskState> {
    match state.as_str() {
        "streaming" => Ok(AskState::Streaming),
        "answered" => Ok(AskState::Answered),
        "cancelled" => Ok(AskState::Cancelled),
        "timed_out" => Ok(AskState::TimedOut),
        "failed" => Ok(AskState::Failed),
        "interrupted" => Ok(AskState::Interrupted),
        _ => Err(HistoryError::Invalid("invalid Ask state")),
    }
}

pub enum AskOutcome<'a> {
    Answered(&'a str),
    Cancelled,
    TimedOut,
    Failed,
    FailedWith {
        code: &'static str,
        message: String,
        retryable: bool,
    },
    BudgetExceeded,
}

/// Non-replayable local writer. Holds no SQLite transaction across network IO.
pub struct AskWriter<'a> {
    history: &'a mut History,
    session: &'a str,
    task: &'a str,
    turn: u32,
    request: &'a str,
    first_sequence: Option<u64>,
}

enum TurnId<'a> {
    Number(u32),
    Stream(&'a str, &'a [super::TurnImage], Option<u32>),
}

// Provider reports can refine counters and calculated totals, not the terms
// selected by the host before dispatch. Never substitute a new or missing quote.
pub(super) fn same_terms(previous: &Usage, current: &Usage) -> bool {
    if previous.context_limit != current.context_limit {
        return false;
    }
    match (&previous.cost, &current.cost) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.source == b.source
                && a.price_version == b.price_version
                && a.price_effective_from_ms == b.price_effective_from_ms
                && a.input_tier == b.input_tier
                && a.input_price == b.input_price
                && a.output_price == b.output_price
                && a.cache_read_price == b.cache_read_price
                && a.cache_write_price == b.cache_write_price
                && a.currency == b.currency
                && a.display_currency == b.display_currency
                && a.exchange_rate == b.exchange_rate
                && a.multiplier == b.multiplier
        }
        _ => false,
    }
}

fn timestamp(now: u64) -> Result<i64> {
    i64::try_from(now).map_err(|_| HistoryError::Invalid("Ask timestamp overflow"))
}

impl History {
    /// Reserve the turn and request ID together before submitting any billable work.
    pub fn start_ask<'a>(
        &'a mut self,
        session: &'a str,
        task: &'a str,
        turn: u32,
        user: &str,
        initial: &'a Usage,
        now_ms: u64,
    ) -> Result<AskWriter<'a>> {
        self.reserve_ask(session, task, TurnId::Number(turn), user, initial, now_ms)
    }

    /// Bind the opaque wire IDs and allocate a local turn number under the same
    /// lock as the initial usage snapshot and first durable event.
    pub fn start_streamed_ask<'a>(
        &'a mut self,
        session: &'a str,
        task: &'a str,
        turn_id: &str,
        user: &str,
        initial: &'a Usage,
        now_ms: u64,
    ) -> Result<AskWriter<'a>> {
        self.start_with_images(session, task, turn_id, (user, &[]), initial, now_ms)
    }

    pub fn start_with_images<'a>(
        &'a mut self,
        session: &'a str,
        task: &'a str,
        turn_id: &str,
        (user, images): (&str, &[super::TurnImage]),
        initial: &'a Usage,
        now_ms: u64,
    ) -> Result<AskWriter<'a>> {
        self.start_routed_ask(
            (session, None),
            task,
            turn_id,
            (user, images),
            initial,
            now_ms,
        )
    }

    /// The desktop owner supplies the validated catalog ID. Commit the selected
    /// role with admission so a rejected or duplicate send cannot change it.
    pub fn start_routed_ask<'a>(
        &'a mut self,
        (session, chat): (&'a str, Option<u32>),
        task: &'a str,
        turn_id: &str,
        (user, images): (&str, &[super::TurnImage]),
        initial: &'a Usage,
        now_ms: u64,
    ) -> Result<AskWriter<'a>> {
        validate_stop_hook_id(turn_id, "invalid Ask turn ID")?;
        self.reserve_ask(
            session,
            task,
            TurnId::Stream(turn_id, images, chat),
            user,
            initial,
            now_ms,
        )
    }

    fn reserve_ask<'a>(
        &'a mut self,
        session: &'a str,
        task: &'a str,
        id: TurnId<'_>,
        user: &str,
        initial: &'a Usage,
        now_ms: u64,
    ) -> Result<AskWriter<'a>> {
        for id in [
            session,
            task,
            &initial.request_id,
            &initial.provider,
            &initial.model,
        ] {
            validate_stop_hook_id(id, "invalid Ask identity")?;
        }
        if matches!(id, TurnId::Number(0))
            || user.trim().is_empty()
            || initial.confidence != Confidence::Unknown
            || [
                initial.input_tokens,
                initial.output_tokens,
                initial.reasoning_tokens,
                initial.cache_read_tokens,
                initial.cache_write_tokens,
                initial.uncached_tokens,
                initial.context_used,
            ]
            .iter()
            .any(Option::is_some)
            || initial.cost.as_ref().is_some_and(|cost| {
                cost.confidence != Confidence::Unknown
                    || cost.original_cost.is_some()
                    || cost.display_cost.is_some()
            })
        {
            return Err(HistoryError::Invalid("invalid initial Ask snapshot"));
        }
        let images = match id {
            TurnId::Stream(_, images, _) => images,
            TurnId::Number(_) => &[],
        };
        // Stage and sync files before taking the SQLite writer lock.
        let (batch, staged) = self.begin_with_images(images)?;
        let tx = batch.transaction()?;
        let (turn, stream_turn, stream_task) = match id {
            TurnId::Number(n) => (n, None, None),
            TurnId::Stream(wire, _, chat) => {
                let taken: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM task_executions WHERE session_id=?1 AND task_id=?2)
                        OR EXISTS(SELECT 1 FROM ask_requests WHERE session_id=?1 AND stream_task=?2)
                        OR EXISTS(SELECT 1 FROM ask_requests WHERE session_id=?1 AND stream_turn=?3)",
                    params![session,task,wire], |row| row.get(0),
                )?;
                if taken {
                    return Err(HistoryError::Invalid("Ask task or turn already used"));
                }
                if let Some(id) = chat
                    && initial.role != ModelRole::Summarizer
                    && tx.execute(
                        "UPDATE desktop_sessions SET planner=?3 WHERE id=?1 AND 'chat-'||id=?2
                         AND NOT EXISTS(SELECT 1 FROM desktop_cli_choices WHERE chat=?1)",
                        params![id, session, initial.role == ModelRole::Planner],
                    )? != 1
                {
                    return Err(HistoryError::Invalid("desktop route changed"));
                }
                let n: u32 = tx.query_row(
                    "SELECT COALESCE(MAX(turn_no),0)+1 FROM turns WHERE session_id=?1",
                    [session],
                    |row| row.get(0),
                )?;
                (n, Some(wire), Some(task))
            }
        };
        batch.add_turn(session, turn, user, "")?;
        for (index, (hash, image)) in staged.iter().zip(images).enumerate() {
            tx.execute("INSERT INTO desktop_images (session_id,turn_no,position,blob_hash,byte_len,mime_type)
                VALUES (?1,?2,?3,?4,?5,?6)",params![session,turn,index as u32,hash.to_hex().as_str(),image.bytes().len() as u32,image.mime_type()])?;
        }
        if batch.upsert_usage(session, task, turn, initial)? != UsageWrite::Inserted {
            return Err(HistoryError::UsageIdentity);
        }
        // Admission may precede the first write across a UTC day boundary.
        tx.execute(
            "UPDATE usage_snapshots SET recorded_at_ms=?1 WHERE request_id=?2",
            params![timestamp(now_ms)?, initial.request_id],
        )?;
        if tx.execute(
            "INSERT INTO ask_requests(session_id,turn_no,request_id,state,started_at_ms,stream_turn,stream_task)
             VALUES (?1,?2,?3,'streaming',?4,?5,?6)",
            params![session, turn, initial.request_id, timestamp(now_ms)?, stream_turn, stream_task],
        )? != 1
        {
            return Err(HistoryError::Invalid("Ask admission not recorded"));
        }
        let first_sequence = if stream_turn.is_some() {
            Some(events::append(
                tx,
                session,
                turn,
                &Payload::TaskStateChanged {
                    state: TaskState::Running,
                },
            )?)
        } else {
            None
        };
        batch.commit()?;
        Ok(AskWriter {
            history: self,
            session,
            task,
            turn,
            request: &initial.request_id,
            first_sequence,
        })
    }
}

impl History {
    /// Record a cumulative provider snapshot only while this exact Ask is live.
    pub fn record_ask_usage(
        &mut self,
        session: &str,
        task: &str,
        turn: u32,
        request: &str,
        snapshot: &Usage,
    ) -> Result<UsageWrite> {
        if snapshot.request_id != request {
            return Err(HistoryError::UsageIdentity);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let hosted: bool = tx.query_row(
            "SELECT stream_task IS NOT NULL FROM ask_requests WHERE session_id=?1 AND turn_no=?2
             AND request_id=?3 AND state='streaming'",
            params![session, turn, request], |r| r.get(0),
        ).optional()?.ok_or(HistoryError::Invalid("Ask stream is not active"))?;
        let result = super::WriteBatch::store_usage(&tx, session, task, turn, snapshot, hosted)?;
        if hosted && result != UsageWrite::Duplicate {
            events::append(
                &tx,
                session,
                turn,
                &Payload::UsageUpdated {
                    usage: Box::new(snapshot.clone()),
                },
            )?;
        }
        tx.commit()?;
        Ok(result)
    }

    /// Publish a complete answer or a terminal failure atomically with its Ask state.
    pub fn finish_ask(
        &mut self,
        session: &str,
        turn: u32,
        request: &str,
        outcome: AskOutcome<'_>,
        now_ms: u64,
    ) -> Result<()> {
        let state = match outcome {
            AskOutcome::Answered(answer) if answer.trim().is_empty() => {
                return Err(HistoryError::Invalid("empty Ask answer"));
            }
            AskOutcome::Answered(_) => "answered",
            AskOutcome::Cancelled => "cancelled",
            AskOutcome::TimedOut => "timed_out",
            AskOutcome::Failed | AskOutcome::FailedWith { .. } | AskOutcome::BudgetExceeded => {
                "failed"
            }
        };
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let hosted: bool = tx
            .query_row(
                "UPDATE ask_requests SET state=?4,resolved_at_ms=?5
             WHERE session_id=?1 AND turn_no=?2 AND request_id=?3 AND state='streaming'
             RETURNING stream_task IS NOT NULL",
                params![session, turn, request, state, timestamp(now_ms)?],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(HistoryError::Invalid("Ask stream is not active"))?;
        if let AskOutcome::Answered(answer) = outcome
            && tx.execute(
                "UPDATE turns SET assistant_text=?3
                 WHERE session_id=?1 AND turn_no=?2 AND assistant_text=''",
                params![session, turn, answer],
            )? != 1
        {
            return Err(HistoryError::Invalid("Ask turn changed"));
        }
        if hosted
            && let AskOutcome::FailedWith {
                code,
                message,
                retryable,
            } = outcome
        {
            events::append(
                &tx,
                session,
                turn,
                &Payload::Error {
                    code: code.into(),
                    message,
                    retryable,
                },
            )?;
            events::append(
                &tx,
                session,
                turn,
                &Payload::TaskStateChanged {
                    state: TaskState::Failed,
                },
            )?;
        } else if hosted && matches!(outcome, AskOutcome::BudgetExceeded) {
            // The legacy Ask table tracks publication failure. The task journal
            // retains the specific terminal state, atomically with that failure.
            events::append(
                &tx,
                session,
                turn,
                &Payload::Error {
                    code: "turn_budget_exceeded".into(),
                    message: "本轮费用、上下文或调用次数达到预算，已停止派发。".into(),
                    retryable: false,
                },
            )?;
            events::append(
                &tx,
                session,
                turn,
                &Payload::TaskStateChanged {
                    state: TaskState::BudgetExceeded,
                },
            )?;
        } else if hosted {
            events::status(&tx, session, turn, parse_state(state.into())?)?;
        }
        tx.commit()?;
        Ok(())
    }
}

impl AskWriter<'_> {
    pub fn number(&self) -> u32 {
        self.turn
    }

    pub fn record_workflow(&mut self, payload: &Payload) -> Result<()> {
        if self.first_sequence.is_none() {
            return Err(HistoryError::Invalid("workflow requires a streamed turn"));
        }
        let tx = self.history.begin()?;
        events::append(tx.transaction()?, self.session, self.turn, payload)?;
        tx.commit()
    }

    pub fn record_step_usage(&mut self, usage: &Usage) -> Result<()> {
        let batch = self.history.begin()?;
        let tx = batch.transaction()?;
        if super::WriteBatch::store_usage(tx, self.session, self.task, self.turn, usage, true)?
            != UsageWrite::Duplicate
        {
            events::append(
                tx,
                self.session,
                self.turn,
                &Payload::UsageUpdated {
                    usage: Box::new(usage.clone()),
                },
            )?;
        }
        batch.commit()
    }

    pub fn record_tool_result(
        &mut self,
        call_id: &str,
        success: bool,
        text: &str,
    ) -> Result<super::StoredText> {
        let body = self.history.blobs().put_text([Ok(text)])?;
        let artifact = super::Artifact {
            call_id: call_id.into(),
            kind: super::ArtifactKind::Tool,
            body,
        };
        let batch = self.history.begin()?;
        batch.add_artifact(self.session, self.turn, &artifact)?;
        let tx = batch.transaction()?;
        let output = match &artifact.body {
            super::StoredText::Inline(text) => Some(
                flint_protocol::InlineText::try_from(text.as_str().to_owned())
                    .map_err(HistoryError::Invalid)?,
            ),
            super::StoredText::External {
                hash,
                bytes,
                preview,
            } => {
                events::append(
                    tx,
                    self.session,
                    self.turn,
                    &Payload::BlobRef {
                        call_id: call_id.into(),
                        blob: flint_protocol::BlobRef {
                            hash: hash.to_hex().to_string(),
                            bytes: flint_protocol::WireU64(*bytes),
                            media_type: "text/plain".into(),
                            preview: flint_protocol::InlineText::try_from(
                                preview.as_str().to_owned(),
                            )
                            .map_err(HistoryError::Invalid)?,
                        },
                    },
                )?;
                None
            }
        };
        events::append(
            tx,
            self.session,
            self.turn,
            &Payload::ToolCompleted {
                call_id: call_id.into(),
                success,
                output,
            },
        )?;
        batch.commit()?;
        Ok(artifact.body)
    }

    pub fn first_sequence(&self) -> Option<u64> {
        self.first_sequence
    }

    /// Only provider display deltas, never approvals, usage or task state.
    pub fn record_delta(&mut self, payload: &Payload) -> Result<()> {
        if self.first_sequence.is_none()
            || !matches!(payload,
            Payload::TextDelta { text } | Payload::ThinkingDelta { text }
            if !text.is_empty() && text.len() <= 8 * 1024 * 1024)
        {
            return Err(HistoryError::Invalid("invalid Ask delta"));
        }
        let tx = self
            .history
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let active: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM ask_requests WHERE session_id=?1 AND turn_no=?2
             AND request_id=?3 AND stream_task=?4 AND state='streaming')",
            params![self.session, self.turn, self.request, self.task],
            |r| r.get(0),
        )?;
        if !active {
            return Err(HistoryError::Invalid("Ask stream is not active"));
        }
        events::append(&tx, self.session, self.turn, payload)?;
        tx.commit()?;
        Ok(())
    }

    pub fn record_usage(&mut self, snapshot: &Usage) -> Result<UsageWrite> {
        self.history
            .record_ask_usage(self.session, self.task, self.turn, self.request, snapshot)
    }

    pub fn finish(self, outcome: AskOutcome<'_>, now_ms: u64) -> Result<()> {
        self.history
            .finish_ask(self.session, self.turn, self.request, outcome, now_ms)
    }
}
