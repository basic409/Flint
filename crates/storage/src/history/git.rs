//! A consumed decision with no outcome is an inspection boundary, never a job to replay.
use super::{History, HistoryError, Result, WorktreeRecord};
use rusqlite::{OptionalExtension, params};

pub struct CheckoutOwner {
    pub session: String,
    pub title: String,
    pub turn: String,
    pub active: bool,
    pub completed: bool,
}

pub struct CheckoutRow {
    pub record: WorktreeRecord,
    pub owner: Option<CheckoutOwner>,
    pub expected: Option<String>,
}

fn timestamp(ms: u64) -> Result<i64> {
    i64::try_from(ms).map_err(|_| HistoryError::Invalid("Git timestamp overflow"))
}

impl History {
    fn checkout_head(&self, session: &str, turn: &str, base: &str) -> Result<Option<String>> {
        match self.reviewed_git_head(session, turn) {
            Ok(tip) => Ok(Some(tip.unwrap_or_else(|| base.to_owned()))),
            Err(HistoryError::Invalid(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Called inside delete_session's immediate transaction, before removing
    /// the Git journal. Never revive discarded or ambiguous checkouts.
    pub(super) fn retain_worktrees(&self, session: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO desktop_retained_worktrees(branch,repository,checkout,base_commit,head)
             SELECT branch,repository,checkout,base_commit,base_commit FROM desktop_session_checkouts
             WHERE session_id=?1 AND claimed_turn IS NULL", [session])?;
        self.db.execute(
            "DELETE FROM desktop_session_checkouts WHERE session_id=?1",
            [session],
        )?;
        let mut query = self.db.prepare(
            "SELECT w.branch,r.stream_turn,w.base_commit FROM desktop_worktrees w
             JOIN ask_requests r USING(session_id,turn_no) WHERE w.session_id=?1",
        )?;
        let mut rows = query.query([session])?;
        while let Some(row) = rows.next()? {
            let Some(head) = self.checkout_head(
                session,
                &row.get::<_, String>(1)?,
                &row.get::<_, String>(2)?,
            )?
            else {
                continue;
            };
            self.db.execute(
                "INSERT INTO desktop_retained_worktrees(branch,repository,checkout,base_commit,head)
                 SELECT branch,repository,checkout,base_commit,?2 FROM desktop_worktrees WHERE branch=?1",
                params![row.get::<_, String>(0)?, head],
            )?;
        }
        Ok(())
    }

    /// One keyset page of registrations, including archived chats. Do not
    /// load prompts, transcripts, or artifacts to discover checkout owners.
    pub fn workspace_checkouts(
        &self,
        workspace: u32,
        repository: &str,
        after: Option<&str>,
        branch: Option<&str>,
    ) -> Result<(Vec<CheckoutRow>, bool)> {
        let mut query = self.db.prepare_cached(
            "SELECT w.branch,w.checkout,w.base_commit,w.session_id,s.title,r.stream_turn,
                EXISTS(SELECT 1 FROM ask_requests a WHERE a.session_id=w.session_id AND state='streaming')
                OR EXISTS(SELECT 1 FROM task_executions e WHERE e.session_id=w.session_id AND state IN ('running','verifying','recovering'))
                OR EXISTS(SELECT 1 FROM stop_hook_runs h WHERE h.session_id=w.session_id AND state='running'),
                r.state='answered' AND NOT EXISTS(SELECT 1 FROM desktop_undo u
                    WHERE u.session_id=w.session_id AND u.turn_no=w.turn_no), NULL
             FROM desktop_worktrees w JOIN ask_requests r USING(session_id,turn_no)
             JOIN desktop_sessions s ON w.session_id='chat-'||s.id
             WHERE s.workspace_id=?1 AND w.repository=?2 AND w.branch>?3 AND (?4 IS NULL OR w.branch=?4)
             UNION ALL
             SELECT w.branch,w.checkout,w.base_commit,w.session_id,s.title,'',
                EXISTS(SELECT 1 FROM ask_requests a WHERE a.session_id=w.session_id AND state='streaming'),
                0,NULL
             FROM desktop_session_checkouts w JOIN desktop_sessions s ON w.session_id='chat-'||s.id
             WHERE w.claimed_turn IS NULL AND s.workspace_id=?1 AND w.repository=?2
               AND w.branch>?3 AND (?4 IS NULL OR w.branch=?4)
             UNION ALL
             SELECT branch,checkout,base_commit,NULL,NULL,NULL,0,1,
                CASE WHEN NOT EXISTS (
                    SELECT 1 FROM desktop_git_actions a JOIN permission_requests p USING(request_id)
                    WHERE p.operation='git_discard' AND p.turn_id=t.branch
                      AND p.session_id GLOB 'workspace-*' AND a.finished_at_ms IS NULL
                ) THEN head END
             FROM desktop_retained_worktrees t
             WHERE repository=?2 AND branch>?3 AND (?4 IS NULL OR branch=?4)
             ORDER BY 1 LIMIT 33",
        )?;
        let mut rows = query.query(params![
            workspace,
            repository,
            after.unwrap_or_default(),
            branch
        ])?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next()? {
            if entries.len() == 32 {
                return Ok((entries, true));
            }
            let record = WorktreeRecord {
                repository: repository.to_owned(),
                branch: row.get(0)?,
                checkout: row.get(1)?,
                base_commit: row.get(2)?,
            };
            let (owner, expected) = if let Some(session) = row.get::<_, Option<String>>(3)? {
                let owner = CheckoutOwner {
                    session,
                    title: row.get(4)?,
                    turn: row.get(5)?,
                    active: row.get(6)?,
                    completed: row.get(7)?,
                };
                let expected =
                    self.checkout_head(&owner.session, &owner.turn, &record.base_commit)?;
                (Some(owner), expected)
            } else {
                (None, row.get(8)?)
            };
            entries.push(CheckoutRow {
                record,
                owner,
                expected,
            });
        }
        Ok((entries, false))
    }

    pub fn git_request_id(&self) -> Result<String> {
        Ok(self
            .db
            .query_row("SELECT 'git:'||lower(hex(randomblob(16)))", [], |row| {
                row.get(0)
            })?)
    }

    /// Only the exclusive desktop owner calls this on startup and shutdown.
    pub fn interrupt_git_approvals(&self, now: u64) -> Result<()> {
        self.db.execute("UPDATE permission_requests SET state='denied',
            resolved_at_ms=COALESCE(resolved_at_ms,?1),revoked_at_ms=?1,revocation_reason='interrupted'
            WHERE operation IN ('git_commit','git_merge','git_switch','git_discard','git_push')
              AND state IN ('pending','approved')", [timestamp(now)?])?;
        Ok(())
    }

    pub fn git_turn_completed(&self, session: &str, turn: &str) -> Result<bool> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM ask_requests r
            WHERE r.session_id=?1 AND r.stream_turn=?2 AND r.state='answered'
              AND NOT EXISTS(SELECT 1 FROM desktop_undo u WHERE u.session_id=r.session_id AND u.turn_no=r.turn_no))",
            params![session,turn], |r|r.get(0))?)
    }

    /// Keep the immutable original base for the diff and for the stricter undo path.
    /// Only a successful, daemon-authored commit may advance the inspected HEAD.
    pub fn reviewed_git_head(&self, session: &str, turn: &str) -> Result<Option<String>> {
        let latest = self.db.query_row(
            "SELECT p.operation,a.after_head FROM desktop_git_actions a JOIN permission_requests p USING(request_id)
             WHERE p.session_id=?1 AND p.turn_id=?2 AND p.operation IN ('git_commit','git_discard')
               AND (a.finished_at_ms IS NULL OR a.after_head IS NOT NULL)
             ORDER BY a.seq DESC LIMIT 1",params![session,turn],
            |r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?))).optional()?;
        match latest {
            None => Ok(None),
            Some((op, Some(head))) if op == "git_commit" => Ok(Some(head)),
            _ => Err(HistoryError::Invalid(
                "worktree discarded or requires manual inspection",
            )),
        }
    }

    pub fn begin_git_action(&self, id: &str, before: &str) -> Result<()> {
        if self.db.execute(
            "INSERT INTO desktop_git_actions(request_id,before_head)
            SELECT request_id,?2 FROM permission_requests WHERE request_id=?1 AND state='consumed'
            AND operation IN ('git_commit','git_merge','git_switch','git_discard','git_push')",
            params![id, before],
        )? != 1
        {
            return Err(HistoryError::Invalid(
                "Git write requires a consumed approval",
            ));
        }
        Ok(())
    }

    pub fn finish_git_action(&self, id: &str, after: Option<&str>, now: u64) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        if tx.execute(
            "UPDATE desktop_git_actions SET after_head=?2,finished_at_ms=?3
            WHERE request_id=?1 AND finished_at_ms IS NULL",
            params![id, after, timestamp(now)?],
        )? != 1
        {
            return Err(HistoryError::Invalid("missing Git intent"));
        }
        if after.is_some() {
            tx.execute(
                "DELETE FROM desktop_retained_worktrees WHERE branch=(
                    SELECT turn_id FROM permission_requests WHERE request_id=?1
                    AND operation='git_discard' AND session_id GLOB 'workspace-*')",
                [id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}
