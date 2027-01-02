//! Desktop reads metadata without fetching snapshot contents or opening Blobs.
use super::{History, HistoryError, Result, SnapshotRecord, WriteBatch};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior};

pub struct SnapshotRow {
    pub snapshot_id: String,
    pub turn_id: String,
    pub path: String,
    pub checkout: Option<String>,
    pub repository: Option<String>,
    pub created_at_ms: u64,
    pub existed: bool,
    pub size_bytes: u64,
}

impl History {
    /// A single ID must identify exactly one file. Multi-file Git discard
    /// archives belong to the checkout recovery flow.
    pub fn session_snapshots(&self, session: &str) -> Result<(Vec<SnapshotRow>, bool)> {
        let mut statement = self.db.prepare_cached(
            "SELECT s.snapshot_id,s.turn_id,f.path,w.checkout,s.created_at_ms,f.existed,f.byte_len,w.repository
             FROM snapshots s JOIN snapshot_files f USING(snapshot_id)
             LEFT JOIN ask_requests r ON r.session_id=s.session_id AND r.stream_turn=s.turn_id
             LEFT JOIN desktop_worktrees w ON w.session_id=s.session_id AND w.turn_no=r.turn_no
             WHERE s.session_id=?1 AND f.target_index=0
               AND NOT EXISTS(SELECT 1 FROM snapshot_files extra
                   WHERE extra.snapshot_id=s.snapshot_id AND extra.target_index>0)
             ORDER BY s.created_at_ms DESC,s.snapshot_id DESC LIMIT 1025",
        )?;
        let mut rows = statement.query([session])?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next()? {
            if entries.len() == 1024 {
                return Ok((entries, true));
            }
            entries.push(SnapshotRow {
                snapshot_id: row.get(0)?,
                turn_id: row.get(1)?,
                path: row.get(2)?,
                checkout: row.get(3)?,
                repository: row.get(7)?,
                created_at_ms: u64::try_from(row.get::<_, i64>(4)?)
                    .map_err(|_| HistoryError::Invalid("negative snapshot time"))?,
                existed: row.get(5)?,
                size_bytes: u64::try_from(row.get::<_, i64>(6)?)
                    .map_err(|_| HistoryError::Invalid("negative snapshot size"))?,
            });
        }
        Ok((entries, false))
    }

    pub fn snapshot_turn(&self, session: &str, id: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT turn_id FROM snapshots WHERE session_id=?1 AND snapshot_id=?2",
                [session, id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Hold the writer slot from the final idle check through publication.
    /// The backup must already be committed outside this transaction.
    pub fn restore_guard(&self, session: &str) -> Result<impl Drop + '_> {
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        require_idle(&tx, session)?;
        Ok(tx)
    }
}

fn require_idle(tx: &Transaction<'_>, session: &str) -> Result<()> {
    // A Git operation can be owned by the workspace itself. Other tasks and
    // approvals belong to a chat, including those interrupted before restart.
    let busy: bool = tx.query_row(
        "WITH project(id) AS (
             SELECT workspace_id FROM desktop_sessions WHERE 'chat-'||id=?1
             UNION SELECT id FROM desktop_workspaces WHERE 'workspace-'||id=?1
         ), owners(session_id) AS (
             SELECT ?1 UNION SELECT 'chat-'||id FROM desktop_sessions WHERE workspace_id IN project
             UNION SELECT 'workspace-'||id FROM project
         )
         SELECT EXISTS(SELECT 1 FROM ask_requests WHERE session_id IN owners AND state='streaming')
             OR EXISTS(SELECT 1 FROM permission_requests WHERE session_id IN owners AND state IN ('pending','approved'))
             OR EXISTS(SELECT 1 FROM task_executions WHERE session_id IN owners AND state IN ('running','verifying','recovering'))
             OR EXISTS(SELECT 1 FROM stop_hook_runs WHERE session_id IN owners AND state='running')
             OR EXISTS(SELECT 1 FROM native_effects WHERE session_id IN owners AND completed_at_ms IS NULL)
             OR EXISTS(SELECT 1 FROM desktop_undo WHERE session_id IN owners AND completed=0)",
        [session], |r| r.get(0))?;
    if busy {
        return Err(HistoryError::Invalid("session has unfinished changes"));
    }
    Ok(())
}

impl WriteBatch<'_> {
    /// Recheck persisted activity under the writer lock, including interrupted edits.
    pub fn add_restore_backup(&self, mut backup: SnapshotRecord) -> Result<()> {
        let tx = self.transaction()?;
        require_idle(tx, &backup.session_id)?;
        // Keep the latest safety copy first even on a coarse or adjusted clock.
        let last: i64 = tx.query_row(
            "SELECT COALESCE(MAX(created_at_ms),0) FROM snapshots WHERE session_id=?1",
            [&backup.session_id],
            |r| r.get(0),
        )?;
        let last =
            u64::try_from(last).map_err(|_| HistoryError::Invalid("negative snapshot time"))?;
        backup.created_at_ms = backup.created_at_ms.max(last + 1);
        self.add_snapshot(&backup)
    }
}
