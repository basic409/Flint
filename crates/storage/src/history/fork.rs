//! Copy a committed desktop conversation, never execution ownership, approvals,
//! undo/redo state, live worktrees or restore authority over the parent.
use super::{History, HistoryError, Result};
use flint_protocol::SessionSummary;
use rusqlite::{Transaction, TransactionBehavior, params};

impl History {
    pub fn fork_session(
        &self,
        id: u32,
        up_to_turn_number: Option<u32>,
        title: Option<&str>,
    ) -> Result<SessionSummary> {
        let title = title.map(Self::validate_title).transpose()?;
        let source = format!("chat-{id}");
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let mut limit = up_to_turn_number.unwrap_or(u32::MAX);
        // A v12 code plan owns its events through a live execution record,
        // which a conversation fork must never inherit. Stay before that
        // boundary rather than copying events with no replay owner.
        if tx.table_exists(None, "code_tasks")? {
            limit = tx.query_row(
                "SELECT coalesce(min(turn_no)-1,?2) FROM code_tasks
                 WHERE session_id=?1 AND turn_no<=?2",
                params![source, limit],
                |r| r.get(0),
            )?;
        }
        // Legacy catalogs can contain plain committed pairs without Ask rows.
        // A failed/cancelled turn may be historical, but cannot be the fork tip.
        let through: u32 = tx.query_row(
            "SELECT coalesce(max(t.turn_no),0) FROM turns t
             LEFT JOIN ask_requests a USING(session_id,turn_no)
             WHERE t.session_id=?1 AND t.turn_no<=?2
               AND (a.state='answered' OR (a.state IS NULL AND t.assistant_text<>''))
               AND t.turn_no<coalesce((SELECT min(turn_no) FROM ask_requests
                   WHERE session_id=?1 AND state='streaming'),?2+1)",
            params![source, limit],
            |r| r.get(0),
        )?;
        if through == 0 || up_to_turn_number.is_some_and(|n| n != through) {
            return Err(HistoryError::Invalid("fork requires a completed turn"));
        }
        let new_id: u32 = tx.query_row(
            "INSERT INTO desktop_sessions(id,workspace_id,mode,planner,trim_through,
                title,custom_title,parent_session_id,forked_from_turn)
             SELECT (SELECT chat+1 FROM desktop_sequence),workspace_id,mode,planner,
                min(trim_through,?2),coalesce(?3,title),1,?4,?2
             FROM desktop_sessions WHERE id=?1 RETURNING id",
            params![id, through, title, source],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO desktop_choices(chat,provider_id,model_id,effort)
             SELECT ?2,provider_id,model_id,effort FROM desktop_choices WHERE chat=?1",
            params![id, new_id],
        )?;
        tx.execute(
            "INSERT INTO desktop_cli_choices(chat,profile_id)
             SELECT ?2,profile_id FROM desktop_cli_choices WHERE chat=?1",
            params![id, new_id],
        )?;
        copy_prefix(&tx, &source, &format!("chat-{new_id}"), through)?;
        let summary = {
            let mut query =
                tx.prepare_cached(concat!(include_str!("chat_sessions.sql"), " WHERE s.id=?1"))?;
            let mut rows = query.query([new_id])?;
            Self::chat_summary(
                rows.next()?.ok_or(HistoryError::Invalid("missing fork"))?,
                false,
            )?
        };
        tx.commit()?;
        Ok(summary)
    }
}

fn copy_prefix(tx: &Transaction<'_>, source: &str, child: &str, through: u32) -> Result<()> {
    let args = params![source, child, through];
    tx.execute(
        "INSERT INTO turns(session_id,turn_no,user_text,assistant_text)
         SELECT ?2,turn_no,user_text,assistant_text FROM turns WHERE session_id=?1 AND turn_no<=?3",
        args,
    )?;
    // Global request IDs cannot be shared. The source sequence is unique and
    // keeps the new ID bounded even for forks of forks. Only copy FK owners.
    // A summary through N may have been generated while starting N+1.
    tx.execute(
        "INSERT INTO usage_snapshots(request_id,session_id,task_id,turn_no,snapshot_json,inherited)
         SELECT 'fork:'||?2||':'||sequence,?2,task_id,min(turn_no,?3),
                json_set(snapshot_json,'$.request_id','fork:'||?2||':'||sequence),1
         FROM usage_snapshots WHERE request_id IN (
            SELECT request_id FROM ask_requests WHERE session_id=?1 AND turn_no<=?3
            UNION ALL SELECT request_id FROM desktop_summaries WHERE session_id=?1 AND through_no<=?3
            UNION ALL SELECT request_id FROM desktop_summary_parts WHERE session_id=?1 AND turn_no<=?3
         ) ORDER BY sequence", args,
    )?;
    tx.execute(
        "INSERT INTO ask_requests(session_id,turn_no,request_id,state,started_at_ms,resolved_at_ms,stream_turn,stream_task)
         SELECT ?2,a.turn_no,'fork:'||?2||':'||u.sequence,a.state,a.started_at_ms,a.resolved_at_ms,a.stream_turn,a.stream_task
         FROM ask_requests a JOIN usage_snapshots u USING(request_id)
         WHERE a.session_id=?1 AND a.turn_no<=?3", args,
    )?;
    // Overlapping streams can interleave their events. Filtering later turns
    // must not leave a hole in the child's session-local replay cursor.
    tx.execute(
        "INSERT INTO session_events(session_id,sequence,turn_no,timestamp_ms,payload_json)
         SELECT ?2,row_number() OVER (ORDER BY sequence),turn_no,timestamp_ms,payload_json FROM session_events
         WHERE session_id=?1 AND turn_no<=?3",
        args,
    )?;
    tx.execute(
        "INSERT INTO desktop_summaries(session_id,through_no,request_id,body)
         SELECT ?2,s.through_no,'fork:'||?2||':'||u.sequence,s.body
         FROM desktop_summaries s JOIN usage_snapshots u USING(request_id)
         WHERE s.session_id=?1 AND s.through_no<=?3",
        args,
    )?;
    tx.execute(
        "INSERT INTO desktop_summary_parts(session_id,turn_no,next_byte,request_id,body)
         SELECT ?2,s.turn_no,s.next_byte,'fork:'||?2||':'||u.sequence,s.body
         FROM desktop_summary_parts s JOIN usage_snapshots u USING(request_id)
         WHERE s.session_id=?1 AND s.turn_no<=?3",
        args,
    )?;
    tx.execute(
        "INSERT INTO desktop_images(session_id,turn_no,position,blob_hash,byte_len,mime_type)
         SELECT ?2,turn_no,position,blob_hash,byte_len,mime_type FROM desktop_images
         WHERE session_id=?1 AND turn_no<=?3",
        args,
    )?;
    tx.execute(
        "INSERT INTO artifacts(session_id,turn_no,call_id,kind,byte_len,inline_text,blob_hash,preview)
         SELECT ?2,turn_no,call_id,kind,byte_len,inline_text,blob_hash,preview
         FROM artifacts WHERE session_id=?1 AND turn_no<=?3", args,
    )?;
    // The owner key format matches WriteBatch::add_artifact and delete_session.
    tx.execute(
        "INSERT INTO blob_refs(blob_hash,owner_kind,owner_key)
         SELECT blob_hash,'artifact',length(CAST(?2 AS BLOB))||':'||?2||':'||turn_no||':'||
                length(CAST(call_id AS BLOB))||':'||call_id
         FROM artifacts WHERE session_id=?1 AND turn_no<=?3 AND blob_hash IS NOT NULL",
        args,
    )?;
    Ok(())
}
