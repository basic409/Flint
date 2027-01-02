//! Append-only session journal. Writers append under the transaction that changes the
//! owning request. Connections, subscriber counts and clocks never allocate IDs.
use super::{AskState, History, HistoryError, PermissionRevocation, Result};
use flint_protocol::{EventDelta, Payload, WireU64};
use rusqlite::{Connection, params};

pub(super) const TURN_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS desktop_turn_events ON session_events(session_id,turn_no,sequence)";

impl History {
    /// Only a committed answer for the exact worker being reaped can hand
    /// off. A tool denial can be followed by an otherwise successful answer.
    pub fn follow_up_allowed(&self, session: &str, turn: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM ask_requests a
             WHERE a.session_id=?1 AND a.stream_turn=?2 AND a.state='answered'
             AND NOT EXISTS(SELECT 1 FROM session_events e
                WHERE e.session_id=a.session_id AND e.turn_no=a.turn_no AND (
                   (json_extract(e.payload_json,'$.type')='ApprovalResolved'
                    AND json_extract(e.payload_json,'$.approved')=0)
                   OR (json_extract(e.payload_json,'$.type')='Error'
                    AND json_extract(e.payload_json,'$.retryable')=0))))",
            params![session, turn],
            |row| row.get(0),
        )?)
    }

    /// Concatenate only recorded display deltas for one exported turn. The
    /// caller must redact the joined text before publishing it, because a
    /// sensitive span may cross provider frame boundaries.
    pub fn turn_thinking(&self, session: &str, turn: u32) -> Result<String> {
        if self.schema_version < 11 {
            return Ok(String::new());
        }
        let mut stmt = self.db.prepare_cached(
            "SELECT payload_json FROM session_events
             WHERE session_id=?1 AND turn_no=?2 AND json_extract(payload_json,'$.type')='ThinkingDelta'
             ORDER BY sequence",
        )?;
        let mut rows = stmt.query(params![session, turn])?;
        let mut result = String::new();
        while let Some(row) = rows.next()? {
            let json = row
                .get_ref(0)?
                .as_str()
                .map_err(|_| HistoryError::Invalid("invalid thinking delta"))?;
            let Payload::ThinkingDelta { text } = serde_json::from_str(json)
                .map_err(|_| HistoryError::Invalid("invalid thinking delta"))?
            else {
                return Err(HistoryError::Invalid("unexpected thinking event"));
            };
            if result.len().saturating_add(text.len()) > 1024 * 1024 {
                return Err(HistoryError::PageBudget);
            }
            result.push_str(&text);
        }
        Ok(result)
    }

    pub fn event_head(&self, session: &str) -> Result<u64> {
        if self.schema_version < 11 {
            return Ok(0);
        }
        head(&self.db, session)
    }

    /// Oldest first, strictly after the acknowledged cursor. Stop at a byte
    /// budget as well as a row limit; one large provider frame can travel alone.
    pub fn events_after(&self, session: &str, after: u64, limit: u32) -> Result<Vec<EventDelta>> {
        if !(1..=100).contains(&limit) {
            return Err(HistoryError::PageSize);
        }
        let cursor =
            i64::try_from(after).map_err(|_| HistoryError::Invalid("event cursor overflow"))?;
        if self.schema_version < 11 {
            return Ok(Vec::new());
        }
        let (version, _snapshot) = self.turn_snapshot()?;
        let sql = if version >= 12 {
            include_str!("replay.sql")
        } else {
            "SELECT e.sequence,e.timestamp_ms,a.stream_task,a.stream_turn,e.payload_json
             FROM session_events e LEFT JOIN ask_requests a USING(session_id,turn_no)
             WHERE e.session_id=?1 AND e.sequence>?2 ORDER BY e.sequence LIMIT ?3"
        };
        let mut query = self.db.prepare_cached(sql)?;
        let mut rows = query.query(params![session, cursor, limit])?;
        let mut result = Vec::new();
        let mut bytes = 0;
        while let Some(row) = rows.next()? {
            let sequence = u64::try_from(row.get::<_, i64>(0)?)
                .map_err(|_| HistoryError::Invalid("negative event cursor"))?;
            if sequence != after + result.len() as u64 + 1 {
                return Err(HistoryError::Invalid("session event gap"));
            }
            let json = row
                .get_ref(4)?
                .as_str()
                .map_err(|_| HistoryError::Invalid("invalid event text"))?;
            bytes += json.len();
            if bytes > 256 * 1024 && !result.is_empty() {
                break;
            }
            // An idle subscriber retains the returned iterator until the
            // next wakeup. Keep empty pages allocation-free.
            if result.is_empty() {
                result.reserve_exact(limit as usize);
            }
            result.push(EventDelta {
                event_id: format!("{}:{session}:{sequence}", session.len()),
                session_id: session.into(),
                task_id: row
                    .get::<_, Option<String>>(2)?
                    .ok_or(HistoryError::Invalid("invalid event owner"))?,
                turn_id: row.get(3)?,
                sequence: WireU64(sequence),
                timestamp: WireU64(
                    u64::try_from(row.get::<_, i64>(1)?)
                        .map_err(|_| HistoryError::Invalid("negative event time"))?,
                ),
                payload: serde_json::from_str(json)
                    .map_err(|_| HistoryError::Invalid("invalid event payload"))?,
            });
        }
        Ok(result)
    }
}

fn head(db: &Connection, session: &str) -> Result<u64> {
    let last: i64 = db
        .prepare_cached("SELECT COALESCE(MAX(sequence),0) FROM session_events WHERE session_id=?1")?
        .query_row([session], |row| row.get(0))?;
    u64::try_from(last).map_err(|_| HistoryError::Invalid("negative event cursor"))
}

pub(super) fn append(db: &Connection, session: &str, turn: u32, payload: &Payload) -> Result<u64> {
    let json = serde_json::to_string(payload)
        .map_err(|_| HistoryError::Invalid("event serialization failed"))?;
    let sequence = head(db, session)? + 1;
    let value =
        i64::try_from(sequence).map_err(|_| HistoryError::Invalid("event sequence overflow"))?;
    if db
        .prepare_cached(
            "INSERT INTO session_events (session_id,sequence,turn_no,timestamp_ms,payload_json)
         VALUES (?1,?2,?3,CAST(unixepoch('subsec')*1000 AS INTEGER),?4)",
        )?
        .execute(params![session, value, turn, json])?
        != 1
    {
        return Err(HistoryError::Invalid("event not recorded"));
    }
    Ok(sequence)
}

pub(super) fn status(db: &Connection, session: &str, turn: u32, state: AskState) -> Result<()> {
    for payload in state.status_events() {
        append(db, session, turn, &payload)?;
    }
    Ok(())
}

pub(super) fn interrupt(
    db: &Connection,
    now: i64,
    session: Option<&str>,
    reason: PermissionRevocation,
) -> Result<()> {
    let mut statement = db.prepare("SELECT session_id,turn_no,stream_task,stream_turn FROM ask_requests WHERE state='streaming' AND (?1 IS NULL OR session_id=?1)")?;
    // Streamed owners are disjoint from task_executions. Revoke only the
    // interrupted turn's unspent decisions in the same transaction as its
    // terminal events, including approvals received just before a crash.
    let mut revoke = db.prepare(
        "UPDATE permission_requests SET state='denied',resolved_at_ms=COALESCE(resolved_at_ms,?1),
            revoked_at_ms=?1,revocation_reason=CASE WHEN expires_at_ms<=?1 THEN 'expired' ELSE ?2 END
         WHERE session_id=?3 AND task_id=?4 AND turn_id=?5 AND state IN ('pending','approved')
         RETURNING request_id"
    )?;
    let mut rows = statement.query([session])?;
    let mut expected = 0;
    while let Some(row) = rows.next()? {
        if let Some(task) = row.get::<_, Option<String>>(2)? {
            let owner: String = row.get(0)?;
            let turn: u32 = row.get(1)?;
            let wire: String = row.get(3)?;
            let mut removed = revoke.query(params![now, reason.label(), owner, task, wire])?;
            while let Some(ticket) = removed.next()? {
                let request_id: String = ticket.get(0)?;
                // Registration precedes publication. A crash in that gap
                // must not manufacture an approval card in the replay.
                let shown: bool = db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM session_events WHERE session_id=?1 AND turn_no=?2
                        AND json_extract(payload_json,'$.type')='ApprovalRequested'
                        AND json_extract(payload_json,'$.request_id')=?3)",
                    params![owner, turn, request_id],
                    |r| r.get(0),
                )?;
                if shown {
                    append(
                        db,
                        &owner,
                        turn,
                        &Payload::ApprovalResolved {
                            request_id,
                            approved: false,
                        },
                    )?;
                }
            }
            status(db, &owner, turn, AskState::Interrupted)?;
        }
        expected += 1;
    }
    let updated = db.execute(
        "UPDATE ask_requests SET state='interrupted',resolved_at_ms=?1 WHERE state='streaming' AND (?2 IS NULL OR session_id=?2)",
        rusqlite::params![now,session],
    )?;
    if updated != expected {
        return Err(HistoryError::Invalid("Ask recovery not recorded"));
    }
    Ok(())
}
