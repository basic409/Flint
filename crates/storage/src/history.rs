mod ask;
mod budget;
mod changes;
mod desktop;
mod fork;
mod git;
mod images;
mod maintenance;
pub use maintenance::{BlobPruneReport, DEFAULT_BLOB_GRACE_PERIOD, IntegrityReport};
mod mcp;
mod memory;
pub use mcp::mcp_binding;
mod search;
mod sessions;
mod snapshots;
pub use desktop::CliAdapter;
pub use git::{CheckoutOwner, CheckoutRow};
pub use images::TurnImage;
pub use snapshots::SnapshotRow;
mod summary;
pub use ask::{AskOutcome, AskState, AskWriter};
pub use changes::{
    BeforeImage, ChangeRow, PendingChange, RedoFile, RedoImage, UndoFile, snapshot_diff,
};
pub use summary::SummaryBatch;
mod effects;
pub use effects::{NativeEffect, UnconfirmedNativeEffect};
mod events;
mod execution;
mod plan;
pub use plan::{CodePlan, CodeStep, WorktreeRecord};
mod revocation;
pub use revocation::PermissionRevocation;

use crate::{BlobStore, StoredBytes, StoredText};
use blake3::Hash;
use flint_protocol::{INLINE_LIMIT, InlineText, Usage};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use std::{cell::RefCell, collections::HashSet, fs, io, path::Path};

#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("unsupported history database version: {0}")]
    Version(u32),
    #[error("invalid history record: {0}")]
    Invalid(&'static str),
    #[error("page length must be between 1 and 100")]
    PageSize,
    #[error("history page exceeds delivery budget")]
    PageBudget,
    #[error("usage identity changed for an existing request id")]
    UsageIdentity,
    #[error("usage snapshot regressed at {0}")]
    UsageRegressed(&'static str),
    #[error("permission request ID was reused for different immutable content")]
    PermissionRequestIdentity,
    #[error("stop hook run ID was already used")]
    StopHookRunIdentity,
}
type Result<T> = std::result::Result<T, HistoryError>;

impl HistoryError {
    pub fn is_busy(&self) -> bool {
        use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
        match self {
            Self::Sqlite(e) => matches!(e.sqlite_error_code(), Some(DatabaseBusy | DatabaseLocked)),
            Self::Io(e) => e.kind() == io::ErrorKind::WouldBlock,
            _ => false,
        }
    }
}

pub use flint_protocol::ArtifactKind;

#[derive(Debug, PartialEq, Eq)]
pub struct Artifact {
    pub call_id: String,
    pub kind: ArtifactKind,
    pub body: StoredText,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Turn {
    pub number: u32,
    pub user_text: String,
    pub assistant_text: String,
    /// None for legacy turns or turns not submitted through Ask.
    pub ask_state: Option<AskState>,
    /// Opaque live task identity. None for v10 records and local Ask turns.
    pub task_id: Option<String>,
    /// Opaque live turn identity. None for v10 records and local Ask turns.
    pub turn_id: Option<String>,
    pub artifacts: Vec<Artifact>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct UsageRecord {
    pub sequence: u64,
    pub session_id: String,
    pub task_id: String,
    pub turn_no: u32,
    pub usage: Usage,
    /// Observed local prefix differences only. Missing audit data cannot
    /// explain a cache miss, even when the provider reports zero hits.
    pub prefix_changes: Option<String>,
}

/// Counts and token totals from a single local read transaction.
#[derive(Debug, PartialEq, Eq)]
pub struct UsageStatistics {
    pub session_count: u64,
    pub message_count: u64,
    pub totals: UsageTotals,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SnapshotFile {
    pub path: String,
    pub existed: bool,
    pub read_only: bool,
    pub content: StoredBytes,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SnapshotRecord {
    pub snapshot_id: String,
    pub session_id: String,
    pub task_id: String,
    pub turn_id: String,
    pub operation_fingerprint: [u8; 32],
    pub created_at_ms: u64,
    pub files: Vec<SnapshotFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionRequestState {
    Pending,
    Approved,
    Denied,
    Consumed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRequestRecord {
    pub request_id: String,
    pub session_id: String,
    pub task_id: String,
    pub turn_id: String,
    pub operation_fingerprint: [u8; 32],
    pub operation: String,
    pub target: String,
    pub arguments: Vec<String>,
    pub impact: String,
    pub risk: String,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub state: PermissionRequestState,
    pub resolved_at_ms: Option<u64>,
    pub consumed_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopHookRunState {
    Running,
    Passed,
    Failed,
    Cancelled,
    TimedOut,
    BudgetExceeded,
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopHookCheckState {
    Pending,
    Running,
    Passed,
    Failed,
    Cancelled,
    TimedOut,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopHookCheckRecord {
    pub ordinal: u32,
    pub check_id: String,
    pub program: String,
    pub args: Vec<String>,
    pub state: StopHookCheckState,
    pub started_at_ms: Option<u64>,
    pub completed_at_ms: Option<u64>,
    pub exit_code: Option<i32>,
    pub summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopHookRunRecord {
    pub run_id: String,
    pub session_id: String,
    pub task_id: String,
    pub turn_id: String,
    pub state: StopHookRunState,
    pub created_at_ms: u64,
    pub completed_at_ms: Option<u64>,
    pub checks: Vec<StopHookCheckRecord>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageScope<'a> {
    Session(&'a str),
    Task(&'a str),
    Turn { session_id: &'a str, turn_no: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageWrite {
    Inserted,
    Updated,
    Duplicate,
}

#[derive(Debug, PartialEq, Eq)]
pub struct UsageTotals {
    pub request_count: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub uncached_tokens: Option<u64>,
    pub context_used: Option<u64>,
}

impl UsageTotals {
    fn empty() -> Self {
        Self {
            request_count: 0,
            input_tokens: Some(0),
            output_tokens: Some(0),
            reasoning_tokens: Some(0),
            cache_read_tokens: Some(0),
            cache_write_tokens: Some(0),
            uncached_tokens: Some(0),
            context_used: Some(0),
        }
    }
}

pub struct History {
    db: Connection,
    blobs: BlobStore,
    schema_version: u32,
    search_index: RefCell<search::Index>,
}

impl History {
    /// Run after joining all desktop writers. SQLite reports a busy checkpoint
    /// as a result row, even when the pragma itself succeeded.
    pub fn checkpoint_wal(&self) -> Result<()> {
        self.require_writable()?;
        self.stop_search_check();
        let busy: i32 = self
            .db
            .query_row("PRAGMA main.wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
        if busy != 0 {
            return Err(HistoryError::Invalid("WAL checkpoint busy"));
        }
        Ok(())
    }

    /// One connection per blocking worker. Keep the store under a private application root.
    pub fn open(root: &Path) -> Result<Self> {
        fs::create_dir_all(root)?;
        let mut db = Connection::open(root.join("history.sqlite3"))?;
        search::register(&db)?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;",
        )?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let original = checked_version(&tx)?;
        match original {
            0 => {
                tx.execute_batch(include_str!("schema.sql"))?;
                migrate_v3(&tx)?;
                migrate_v4(&tx)?;
                migrate_v5(&tx)?;
            }
            1 => {
                migrate_v1(&tx)?;
                migrate_v2(&tx)?;
                migrate_v3(&tx)?;
                migrate_v4(&tx)?;
                migrate_v5(&tx)?;
            }
            2 => {
                migrate_v2(&tx)?;
                migrate_v3(&tx)?;
                migrate_v4(&tx)?;
                migrate_v5(&tx)?;
            }
            3 => {
                migrate_v3(&tx)?;
                migrate_v4(&tx)?;
                migrate_v5(&tx)?;
            }
            4 => {
                migrate_v4(&tx)?;
                migrate_v5(&tx)?;
            }
            5 => migrate_v5(&tx)?,
            6..=12 => (),
            other => return Err(HistoryError::Version(other)),
        }
        if original < 7 {
            tx.execute_batch(include_str!("execution_schema.sql"))?;
        }
        if original < 8 {
            tx.execute_batch(include_str!("revocation_schema.sql"))?;
        }
        if original < 9 {
            tx.execute_batch(include_str!("native_effect_schema.sql"))?;
        }
        if original < 10 {
            tx.execute_batch(include_str!("ask_schema.sql"))?;
        }
        if original < 11 {
            tx.execute_batch(include_str!("event_schema.sql"))?;
        }
        budget::migrate(&tx)?;
        tx.commit()?;
        let blobs = BlobStore::open(root.join("blobs"))?;
        let schema_version = version(&db)?;
        let history = Self {
            db,
            blobs,
            schema_version,
            search_index: RefCell::default(),
        };
        let recovery = Transaction::new_unchecked(&history.db, TransactionBehavior::Immediate)?;
        history.recover_blobs(&recovery)?;
        recovery.commit()?;
        Ok(history)
    }

    pub fn read_only(root: &Path) -> Result<Self> {
        let db = Connection::open_with_flags(
            root.join("history.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        search::register(&db)?;
        Self::from_existing(root, db, false)
    }

    /// A regular SQLite read-only open can create -wal and -shm for a
    /// checkpointed database. Use SQLite's immutable reader only for a closed
    /// database with no journal. Never ignore a live WAL or attempt recovery.
    pub fn report_reader(root: &Path) -> Result<Self> {
        let file = root.join("history.sqlite3");
        if !root.is_absolute()
            || !root.symlink_metadata()?.is_dir()
            || !crate::blob::regular_file(&file.symlink_metadata()?)
        {
            return Err(HistoryError::Invalid("invalid report store"));
        }
        let present = |name: &str| -> Result<bool> {
            match root.join(name).symlink_metadata() {
                Ok(meta) if crate::blob::regular_file(&meta) => Ok(true),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
                _ => Err(HistoryError::Invalid("invalid journal")),
            }
        };
        let wal = present("history.sqlite3-wal")?;
        let shm = present("history.sqlite3-shm")?;
        if wal != shm || present("history.sqlite3-journal")? {
            return Err(HistoryError::Invalid("incomplete journal"));
        }
        let db = if wal {
            Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?
        } else {
            Self::immutable_reader(&file)?
        };
        // Window joins and distinct counts must not spill to a temporary file.
        db.execute_batch(
            "PRAGMA query_only=ON; PRAGMA temp_store=MEMORY; PRAGMA trusted_schema=OFF;",
        )?;
        Self::from_existing(root, db, false)
    }

    fn immutable_reader(file: &Path) -> Result<Connection> {
        let path = file
            .to_str()
            .ok_or(HistoryError::Invalid("invalid store path"))?;
        #[cfg(windows)]
        let path = path
            .strip_prefix(r"\\?\")
            .unwrap_or(path)
            .replace('\\', "/");
        let path = path
            .replace('%', "%25")
            .replace('?', "%3F")
            .replace('#', "%23");
        let db = Connection::open_with_flags(
            format!("file:{path}?immutable=1"),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )?;
        Ok(db)
    }

    fn from_existing(root: &Path, db: Connection, writable: bool) -> Result<Self> {
        let version = checked_version(&db)?;
        if !(1..=12).contains(&version) {
            return Err(HistoryError::Version(version));
        }
        let blobs = BlobStore::existing(root.join("blobs"), writable)?;
        Ok(Self {
            db,
            blobs,
            schema_version: version,
            search_index: RefCell::default(),
        })
    }

    /// Stage content before taking a write lock. Only committed references are visible to readers.
    pub fn blobs(&self) -> &BlobStore {
        &self.blobs
    }

    pub fn schema_version(&self) -> u32 {
        self.schema_version
    }

    /// Another connection may replace v11's Ask-only journal with v12 while
    /// a reader stays open. Pin the version and owner lookup to one WAL snapshot.
    fn turn_snapshot(&self) -> Result<(u32, Option<Transaction<'_>>)> {
        if self.schema_version != 11 {
            return Ok((self.schema_version, None));
        }
        let snapshot = self.db.unchecked_transaction()?;
        let current = snapshot
            .prepare_cached("PRAGMA user_version")?
            .query_row([], |row| row.get(0))?;
        match current {
            11 | 12 => Ok((current, Some(snapshot))),
            other => Err(HistoryError::Version(other)),
        }
    }

    pub fn begin(&mut self) -> Result<WriteBatch<'_>> {
        self.write_batch()
    }

    fn require_writable(&self) -> Result<()> {
        if !self.blobs.writable {
            return Err(
                io::Error::new(io::ErrorKind::PermissionDenied, "read-only history").into(),
            );
        }
        Ok(())
    }

    fn write_batch(&self) -> Result<WriteBatch<'_>> {
        self.require_writable()?;
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        self.recover_blobs(&tx)?;
        Ok(WriteBatch {
            tx: Some(tx),
            blobs: &self.blobs,
            pending_hashes: RefCell::new(Vec::new()),
        })
    }

    fn recover_blobs(&self, tx: &Transaction<'_>) -> Result<()> {
        let mut may_remove = maintenance::removal_lookup(tx, &self.blobs);
        self.blobs
            .recover(|hash| may_remove(hash).map_err(io::Error::other))
            .map_err(HistoryError::Io)
    }

    /// Newest first, exclusive cursor. Limit the turn set *before* joining zero or more results.
    /// Each page sees one WAL snapshot and never opens an external file.
    pub fn page(&self, session: &str, before: Option<u32>, limit: u32) -> Result<Vec<Turn>> {
        self.read_turns::<false>(session, before, limit)
    }

    /// On the delivery path, bound both strings and per-artifact overhead before
    /// materializing each row. Never return a partial turn or a truncated answer.
    pub fn bounded_page(
        &self,
        session: &str,
        before: Option<u32>,
        limit: u32,
    ) -> Result<Vec<Turn>> {
        self.read_turns::<true>(session, before, limit)
    }

    fn read_turns<const BOUNDED: bool>(
        &self,
        session: &str,
        before: Option<u32>,
        limit: u32,
    ) -> Result<Vec<Turn>> {
        if !(1..=100).contains(&limit) {
            return Err(HistoryError::PageSize);
        }
        let cursor = before.map(i64::from).unwrap_or(i64::MAX);
        let (version, _snapshot) = self.turn_snapshot()?;
        let state = if version >= 10 {
            "(SELECT state FROM ask_requests WHERE session_id=t.session_id AND turn_no=t.turn_no)"
        } else {
            "NULL"
        };
        let identity = if version >= 12 {
            "(SELECT stream_task FROM turn_owners WHERE session_id=t.session_id AND turn_no=t.turn_no),
             (SELECT stream_turn FROM turn_owners WHERE session_id=t.session_id AND turn_no=t.turn_no)"
        } else if version >= 11 {
            "(SELECT stream_task FROM ask_requests WHERE session_id=t.session_id AND turn_no=t.turn_no),
             (SELECT stream_turn FROM ask_requests WHERE session_id=t.session_id AND turn_no=t.turn_no)"
        } else {
            "NULL,NULL"
        };
        // A desktop edit stores a cumulative diff against the turn's first
        // snapshot. Only the journal knows which revision is current: snapshot
        // identifiers are opaque and their lexical order is unrelated to time.
        let current_diff =
            if BOUNDED && version >= 11 && self.db.table_exists(None, "desktop_changes")? {
                "AND (a.kind != 'diff' OR a.call_id NOT GLOB 'diff-snapshot-*'
                  OR NOT EXISTS (SELECT 1 FROM desktop_changes c WHERE c.session_id=t.session_id
                                 AND c.turn_no=t.turn_no)
                  OR EXISTS (SELECT 1 FROM desktop_changes c WHERE c.session_id=t.session_id
                             AND c.turn_no=t.turn_no AND c.diff_id=a.call_id))"
            } else {
                ""
            };
        let mut statement = self.db.prepare_cached(&format!(
            "SELECT t.turn_no,t.user_text,t.assistant_text,
                    a.call_id,a.kind,a.byte_len,a.inline_text,a.blob_hash,a.preview,{state},{identity}
             FROM (SELECT session_id,turn_no,user_text,assistant_text FROM turns
                   WHERE session_id=?1 AND turn_no < ?2 ORDER BY turn_no DESC LIMIT ?3) AS t
             LEFT JOIN artifacts AS a ON a.session_id=t.session_id AND a.turn_no=t.turn_no {current_diff}
             ORDER BY t.turn_no DESC,a.call_id",
        ))?;
        let mut rows = statement.query(params![session, cursor, limit])?;
        let mut turns = Vec::<Turn>::with_capacity(limit as usize);
        let mut remaining = 10 * 1024 * 1024_usize;
        while let Some(row) = rows.next()? {
            let number = row.get(0)?;
            if turns.last().is_none_or(|turn| turn.number != number) {
                if BOUNDED {
                    charge_page(&mut remaining, row, &[1, 2, 9, 10, 11])?;
                }
                turns.push(Turn {
                    number,
                    user_text: row.get(1)?,
                    assistant_text: row.get(2)?,
                    ask_state: row
                        .get::<_, Option<String>>(9)?
                        .map(ask::parse_state)
                        .transpose()?,
                    task_id: row.get(10)?,
                    turn_id: row.get(11)?,
                    artifacts: Vec::new(),
                });
            }
            if BOUNDED && !matches!(row.get_ref(3)?, rusqlite::types::ValueRef::Null) {
                charge_page(&mut remaining, row, &[3, 6, 7, 8])?;
            }
            if let Some(call_id) = row.get::<_, Option<String>>(3)? {
                let kind = match row.get::<_, String>(4)?.as_str() {
                    "tool" => ArtifactKind::Tool,
                    "diff" => ArtifactKind::Diff,
                    _ => return Err(HistoryError::Invalid("unknown artifact kind")),
                };
                let body = decode_body(row, 5)?;
                let turn = turns
                    .last_mut()
                    .ok_or(HistoryError::Invalid("artifact without turn"))?;
                turn.artifacts.push(Artifact {
                    call_id,
                    kind,
                    body,
                });
            }
        }
        Ok(turns)
    }

    // Read-only reports may be opened on a pre-fork store without migrating it.
    fn usage_ledger(&self) -> Result<&'static str> {
        Ok(
            if self
                .db
                .column_exists(None, "usage_snapshots", "inherited")?
            {
                "(SELECT * FROM usage_snapshots WHERE inherited=0)"
            } else {
                "usage_snapshots"
            },
        )
    }

    /// The desktop only accepts cursors issued for the selected session.
    pub fn has_usage_sequence(&self, session: &str, sequence: u64) -> Result<bool> {
        let Ok(sequence) = i64::try_from(sequence) else {
            return Ok(false);
        };
        if sequence == 0 || self.schema_version < 3 {
            return Ok(false);
        }
        Ok(self
            .db
            .prepare_cached(&format!(
                "SELECT EXISTS(SELECT 1 FROM {} WHERE session_id=?1 AND sequence=?2)",
                self.usage_ledger()?
            ))?
            .query_row(params![session, sequence], |r| r.get(0))?)
    }

    /// Read a bounded newest-first page of immutable request IDs with their latest snapshots.
    pub fn usage_page(
        &self,
        scope: UsageScope<'_>,
        before_sequence: Option<u64>,
        limit: u32,
    ) -> Result<Vec<UsageRecord>> {
        if !(1..=100).contains(&limit) {
            return Err(HistoryError::PageSize);
        }
        if self.schema_version < 3 {
            return Ok(Vec::new());
        }
        // Use an inclusive SQL upper bound so the first page includes i64::MAX.
        let last = before_sequence
            .map(i64::try_from)
            .transpose()
            .map_err(|_| HistoryError::Invalid("usage cursor overflow"))?
            .map_or(i64::MAX, |before| before - 1);
        let limit = i64::from(limit);
        match scope {
            UsageScope::Session(session_id) => self.usage_page_query(
                "WHERE session_id=?1
                   AND sequence <= ?2
                 ORDER BY sequence DESC LIMIT ?3",
                params![session_id, last, limit],
            ),
            UsageScope::Task(task_id) => self.usage_page_query(
                "WHERE task_id=?1
                   AND sequence <= ?2
                 ORDER BY sequence DESC LIMIT ?3",
                params![task_id, last, limit],
            ),
            UsageScope::Turn {
                session_id,
                turn_no,
            } => self.usage_page_query(
                "WHERE session_id=?1 AND turn_no=?2
                   AND sequence <= ?3
                 ORDER BY sequence DESC LIMIT ?4",
                params![session_id, turn_no, last, limit],
            ),
        }
    }

    /// Fold the latest snapshot of every request without collecting the ledger.
    /// A time window counts active sessions only. Legacy undated turns are
    /// included only in all-time reports. An empty assistant slot is not a reply.
    pub fn usage_statistics_with(
        &self,
        window_ms: Option<std::ops::RangeInclusive<u64>>,
        visit: impl FnMut(&Usage) -> Result<()>,
    ) -> Result<UsageStatistics> {
        let tx = self.db.unchecked_transaction()?;
        let time =
            |ms| i64::try_from(ms).map_err(|_| HistoryError::Invalid("statistics time overflow"));
        let bounds = match window_ms {
            Some(window) => Some([time(*window.start())?, time(*window.end())?]),
            None => None,
        };
        let dated = match (bounds, self.schema_version) {
            (None, _) => "",
            (Some(_), 12) => {
                "JOIN (
                SELECT session_id,turn_no FROM ask_requests WHERE started_at_ms BETWEEN ?1 AND ?2
                UNION SELECT c.session_id,c.turn_no FROM code_tasks c
                JOIN task_executions e USING(run_id) WHERE e.started_at_ms BETWEEN ?1 AND ?2
            ) USING(session_id,turn_no)"
            }
            (Some(_), 10..=11) => {
                "JOIN (
                SELECT session_id,turn_no FROM ask_requests WHERE started_at_ms BETWEEN ?1 AND ?2
            ) USING(session_id,turn_no)"
            }
            _ => return Err(HistoryError::Invalid("no recorded turn timestamps")),
        };
        let parameters = || rusqlite::params_from_iter(bounds.into_iter().flatten());
        let (sessions, messages): (i64, i64) = tx.query_row(
            &format!(
                "SELECT count(DISTINCT session_id),
                      coalesce(sum((user_text!='') + (assistant_text!='')),0)
                      FROM turns {dated}"
            ),
            parameters(),
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let count = |n| u64::try_from(n).map_err(|_| HistoryError::Invalid("invalid usage count"));
        let mut session_count = count(sessions)?;
        let message_count = count(messages)?;
        if bounds.is_none() && tx.table_exists(None, "desktop_sessions")? {
            let empty: i64 = tx.query_row(
                "SELECT count(*) FROM desktop_sessions s WHERE NOT EXISTS
                 (SELECT 1 FROM turns WHERE session_id='chat-'||s.id)",
                [],
                |row| row.get(0),
            )?;
            session_count = session_count.saturating_add(count(empty)?);
        }
        let totals = if self.schema_version < 3 {
            UsageTotals::empty()
        } else {
            self.usage_totals_query(dated, parameters(), visit)?
        };
        tx.commit()?;
        Ok(UsageStatistics {
            session_count,
            message_count,
            totals,
        })
    }

    pub fn usage_totals(&self, scope: UsageScope<'_>) -> Result<UsageTotals> {
        self.usage_totals_with(scope, |_| Ok(()))
    }

    /// Visit each latest request in the same WAL snapshot as the token totals.
    /// Callers can fold prices or cancel without collecting the whole session.
    pub fn usage_totals_with(
        &self,
        scope: UsageScope<'_>,
        visit: impl FnMut(&Usage) -> Result<()>,
    ) -> Result<UsageTotals> {
        if self.schema_version < 3 {
            return Ok(UsageTotals::empty());
        }
        match scope {
            UsageScope::Session(session_id) => self.usage_totals_query(
                "WHERE session_id=?1 ORDER BY sequence",
                params![session_id],
                visit,
            ),
            UsageScope::Task(task_id) => self.usage_totals_query(
                "WHERE task_id=?1 ORDER BY sequence",
                params![task_id],
                visit,
            ),
            UsageScope::Turn {
                session_id,
                turn_no,
            } => self.usage_totals_query(
                "WHERE session_id=?1 AND turn_no=?2 ORDER BY sequence",
                params![session_id, turn_no],
                visit,
            ),
        }
    }

    /// Load durable pre-operation state without opening external content automatically.
    pub fn snapshot(&self, snapshot_id: &str) -> Result<Option<SnapshotRecord>> {
        if self.schema_version < 4 {
            return Ok(None);
        }
        let header = self
            .db
            .query_row(
                "SELECT session_id,task_id,turn_id,operation_fingerprint,created_at_ms
                 FROM snapshots WHERE snapshot_id=?1",
                params![snapshot_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Vec<u8>>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((session_id, task_id, turn_id, fingerprint, created_at_ms)) = header else {
            return Ok(None);
        };
        let operation_fingerprint: [u8; 32] = fingerprint
            .try_into()
            .map_err(|_| HistoryError::Invalid("invalid snapshot fingerprint"))?;
        let created_at_ms = u64::try_from(created_at_ms)
            .map_err(|_| HistoryError::Invalid("negative snapshot time"))?;
        let mut statement = self.db.prepare_cached(
            "SELECT path,existed,read_only,byte_len,inline_bytes,blob_hash
             FROM snapshot_files WHERE snapshot_id=?1 ORDER BY target_index",
        )?;
        let rows = statement.query_map(params![snapshot_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<Vec<u8>>>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })?;
        let mut files = Vec::new();
        for row in rows {
            let (path, existed, read_only, byte_len, inline_bytes, blob_hash) = row?;
            let existed = decode_bool(existed, "invalid snapshot existence flag")?;
            let read_only = decode_bool(read_only, "invalid snapshot permissions flag")?;
            let byte_len = u64::try_from(byte_len)
                .map_err(|_| HistoryError::Invalid("negative snapshot length"))?;
            let content = if byte_len <= INLINE_LIMIT as u64 {
                if blob_hash.is_some() {
                    return Err(HistoryError::Invalid("inline snapshot has a Blob ID"));
                }
                let bytes =
                    inline_bytes.ok_or(HistoryError::Invalid("missing inline snapshot bytes"))?;
                if bytes.len() as u64 != byte_len {
                    return Err(HistoryError::Invalid("wrong inline snapshot length"));
                }
                StoredBytes::Inline(bytes)
            } else {
                if inline_bytes.is_some() {
                    return Err(HistoryError::Invalid("external snapshot has inline bytes"));
                }
                let hash = blake3::Hash::from_hex(
                    blob_hash.ok_or(HistoryError::Invalid("missing snapshot Blob ID"))?,
                )
                .map_err(|_| HistoryError::Invalid("invalid snapshot Blob ID"))?;
                if self.blobs.file_len(hash)? != byte_len {
                    return Err(HistoryError::Invalid("wrong snapshot Blob length"));
                }
                StoredBytes::External {
                    hash,
                    bytes: byte_len,
                }
            };
            files.push(SnapshotFile {
                path,
                existed,
                read_only,
                content,
            });
        }
        Ok(Some(SnapshotRecord {
            snapshot_id: snapshot_id.to_owned(),
            session_id,
            task_id,
            turn_id,
            operation_fingerprint,
            created_at_ms,
            files,
        }))
    }

    /// Register an immutable approval request before exposing it to a human. Replays are
    /// idempotent only when every displayed field and the bound operation match.
    pub fn register_permission_request(
        &mut self,
        request: &PermissionRequestRecord,
    ) -> Result<PermissionRequestRecord> {
        if self.schema_version < 5 {
            return Err(HistoryError::Version(5));
        }
        validate_permission_request(request)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = permission_request_query(&tx, &request.request_id)?;
        if let Some(existing) = existing {
            if !same_permission_request_identity(&existing, request) {
                return Err(HistoryError::PermissionRequestIdentity);
            }
            tx.commit()?;
            return Ok(existing);
        }

        if effects::MUTATIONS.contains(&request.operation.as_str()) {
            effects::require_settled(&tx, &request.session_id, &request.task_id)?;
        }
        let arguments_json = serde_json::to_string(&request.arguments)
            .map_err(|_| HistoryError::Invalid("approval arguments serialization failed"))?;
        tx.execute(
            "INSERT INTO permission_requests
                 (request_id,session_id,task_id,turn_id,operation_fingerprint,operation,target,
                  arguments_json,impact,risk,created_at_ms,expires_at_ms,state)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,'pending')",
            params![
                request.request_id,
                request.session_id,
                request.task_id,
                request.turn_id,
                request.operation_fingerprint.as_slice(),
                request.operation,
                request.target,
                arguments_json,
                request.impact,
                request.risk,
                i64::try_from(request.created_at_ms)
                    .map_err(|_| HistoryError::Invalid("approval request time overflow"))?,
                i64::try_from(request.expires_at_ms)
                    .map_err(|_| HistoryError::Invalid("approval request expiry overflow"))?
            ],
        )?;
        tx.commit()?;
        Ok(request.clone())
    }

    pub fn permission_request(&self, request_id: &str) -> Result<Option<PermissionRequestRecord>> {
        if self.schema_version < 5 {
            return Ok(None);
        }
        permission_request_query(&self.db, request_id)
    }

    /// Apply the human reply to the persisted immutable request ID.
    pub fn reply_permission_request(
        &mut self,
        request_id: &str,
        session_id: &str,
        task_id: &str,
        approved: bool,
        now_ms: u64,
    ) -> Result<bool> {
        if self.schema_version < 5 {
            return Err(HistoryError::Version(5));
        }
        let now_ms = i64::try_from(now_ms)
            .map_err(|_| HistoryError::Invalid("approval reply time overflow"))?;
        let state = if approved { "approved" } else { "denied" };
        let changed = self.db.execute(
            "UPDATE permission_requests SET state=?1,resolved_at_ms=?2
             WHERE request_id=?3 AND session_id=?4 AND task_id=?5 AND state='pending'
               AND created_at_ms <= ?2 AND expires_at_ms > ?2",
            params![state, now_ms, request_id, session_id, task_id],
        )?;
        Ok(changed == 1)
    }

    /// Atomically consume one approval for the exact session, task, and operation fingerprint.
    pub fn consume_permission_request(
        &mut self,
        request_id: &str,
        session_id: &str,
        task_id: &str,
        operation_fingerprint: [u8; 32],
        now_ms: u64,
    ) -> Result<bool> {
        if self.schema_version < 5 {
            return Err(HistoryError::Version(5));
        }
        let now_ms = i64::try_from(now_ms)
            .map_err(|_| HistoryError::Invalid("approval consumption time overflow"))?;
        // The same statement checks the journal and consumes the grant. A separate
        // preflight here could race another connection's intent commit.
        let [write, patch, delete] = effects::MUTATIONS;
        let changed = self.db.execute(
            "UPDATE permission_requests SET state='consumed',consumed_at_ms=?1
             WHERE request_id=?2 AND session_id=?3 AND task_id=?4
               AND operation_fingerprint=?5 AND state='approved'
               AND created_at_ms <= ?1 AND expires_at_ms > ?1
               AND (operation NOT IN (?6,?7,?8) OR NOT EXISTS (
                   SELECT 1 FROM native_effects WHERE session_id=?3 AND task_id=?4
                     AND completed_at_ms IS NULL))",
            params![
                now_ms,
                request_id,
                session_id,
                task_id,
                operation_fingerprint.as_slice(),
                write,
                patch,
                delete,
            ],
        )?;
        Ok(changed == 1)
    }

    /// Persist the immutable checklist before any validation process can start.
    pub fn start_stop_hook_run(&mut self, run: &StopHookRunRecord) -> Result<()> {
        if self.schema_version < 6 {
            return Err(HistoryError::Version(6));
        }
        validate_stop_hook_run_start(run)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM stop_hook_runs WHERE run_id=?1)",
            params![run.run_id],
            |row| row.get(0),
        )?;
        if exists {
            return Err(HistoryError::StopHookRunIdentity);
        }
        tx.execute(
            "INSERT INTO stop_hook_runs
                 (run_id,session_id,task_id,turn_id,state,created_at_ms,completed_at_ms)
             VALUES (?1,?2,?3,?4,'running',?5,NULL)",
            params![
                run.run_id,
                run.session_id,
                run.task_id,
                run.turn_id,
                i64::try_from(run.created_at_ms)
                    .map_err(|_| HistoryError::Invalid("stop hook start time overflow"))?
            ],
        )?;
        execution::verifying(&tx, run)?;
        for check in &run.checks {
            let args_json = serde_json::to_string(&check.args)
                .map_err(|_| HistoryError::Invalid("stop hook arguments serialization failed"))?;
            tx.execute(
                "INSERT INTO stop_hook_checks
                     (run_id,ordinal,check_id,program,args_json,state,started_at_ms,completed_at_ms,exit_code,summary)
                 VALUES (?1,?2,?3,?4,?5,'pending',NULL,NULL,NULL,NULL)",
                params![
                    run.run_id,
                    i64::from(check.ordinal),
                    check.check_id,
                    check.program,
                    args_json
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Mark one frozen checklist item as running before spawning its process.
    pub fn start_stop_hook_check(
        &mut self,
        run_id: &str,
        check_id: &str,
        started_at_ms: u64,
    ) -> Result<bool> {
        if self.schema_version < 6 {
            return Err(HistoryError::Version(6));
        }
        validate_stop_hook_id(run_id, "stop hook run ID is invalid")?;
        validate_stop_hook_id(check_id, "stop hook check ID is invalid")?;
        let started_at_ms = i64::try_from(started_at_ms)
            .map_err(|_| HistoryError::Invalid("stop hook check time overflow"))?;
        let changed = self.db.execute(
            "UPDATE stop_hook_checks SET state='running',started_at_ms=?1
             WHERE run_id=?2 AND check_id=?3 AND state='pending'
               AND EXISTS (SELECT 1 FROM stop_hook_runs WHERE run_id=?2 AND state='running')",
            params![started_at_ms, run_id, check_id],
        )?;
        Ok(changed == 1)
    }

    /// Durably save one terminal check result; only a currently running item may finish.
    pub fn finish_stop_hook_check(
        &mut self,
        run_id: &str,
        check_id: &str,
        state: StopHookCheckState,
        exit_code: Option<i32>,
        summary: &str,
        completed_at_ms: u64,
    ) -> Result<bool> {
        if self.schema_version < 6 {
            return Err(HistoryError::Version(6));
        }
        validate_stop_hook_id(run_id, "stop hook run ID is invalid")?;
        validate_stop_hook_id(check_id, "stop hook check ID is invalid")?;
        validate_stop_hook_result(state, exit_code, summary)?;
        let state = stop_hook_check_state_name(state);
        let completed_at_ms = i64::try_from(completed_at_ms)
            .map_err(|_| HistoryError::Invalid("stop hook check time overflow"))?;
        let changed = self.db.execute(
            "UPDATE stop_hook_checks
             SET state=?1,completed_at_ms=?2,exit_code=?3,summary=?4
             WHERE run_id=?5 AND check_id=?6 AND state='running'
               AND EXISTS (SELECT 1 FROM stop_hook_runs WHERE run_id=?5 AND state='running')",
            params![state, completed_at_ms, exit_code, summary, run_id, check_id],
        )?;
        Ok(changed == 1)
    }

    /// Finish a run only after no checklist item remains in the running state.
    pub fn finish_stop_hook_run(
        &mut self,
        run_id: &str,
        state: StopHookRunState,
        completed_at_ms: u64,
    ) -> Result<bool> {
        if self.schema_version < 6 {
            return Err(HistoryError::Version(6));
        }
        if state == StopHookRunState::Running || state == StopHookRunState::Interrupted {
            return Err(HistoryError::Invalid("invalid stop hook terminal state"));
        }
        validate_stop_hook_id(run_id, "stop hook run ID is invalid")?;
        let completed_at_ms = i64::try_from(completed_at_ms)
            .map_err(|_| HistoryError::Invalid("stop hook completion time overflow"))?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row = tx
            .query_row(
                "SELECT state FROM stop_hook_runs WHERE run_id=?1",
                params![run_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        if row.as_deref() != Some("running") {
            return Ok(false);
        }
        let (total, running, pending, passed, failed): (i64, i64, i64, i64, i64) = tx.query_row(
            "SELECT COUNT(*),
                    SUM(CASE WHEN state='running' THEN 1 ELSE 0 END),
                    SUM(CASE WHEN state='pending' THEN 1 ELSE 0 END),
                    SUM(CASE WHEN state='passed' THEN 1 ELSE 0 END),
                    SUM(CASE WHEN state='failed' THEN 1 ELSE 0 END)
             FROM stop_hook_checks WHERE run_id=?1",
            params![run_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )?;
        if running != 0 {
            return Err(HistoryError::Invalid("stop hook has a running check"));
        }
        if state == StopHookRunState::Passed && (total == 0 || passed != total || pending != 0) {
            return Err(HistoryError::Invalid("stop hook checklist is incomplete"));
        }
        if state == StopHookRunState::Failed && failed == 0 {
            return Err(HistoryError::Invalid(
                "failed stop hook has no failed check",
            ));
        }
        let changed = tx.execute(
            "UPDATE stop_hook_runs SET state=?1,completed_at_ms=?2
             WHERE run_id=?3 AND state='running'",
            params![stop_hook_run_state_name(state), completed_at_ms, run_id],
        )?;
        if changed != 1 {
            return Ok(false);
        }
        execution::finish(&tx, run_id, state, completed_at_ms)?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Mark interrupted work under the exclusive execution lock, at startup or after
    /// the sole execution callback has unwound. No live task may still dispatch.
    pub fn recover_incomplete_stop_hook_runs(&mut self, now_ms: u64) -> Result<u64> {
        if self.schema_version < 6 {
            return Err(HistoryError::Version(6));
        }
        let now_ms = i64::try_from(now_ms)
            .map_err(|_| HistoryError::Invalid("stop hook recovery time overflow"))?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE stop_hook_checks
             SET state='interrupted',completed_at_ms=?1,summary='owner stopped before check completion'
             WHERE state='running' AND run_id IN
                 (SELECT run_id FROM stop_hook_runs WHERE state='running')",
            params![now_ms],
        )?;
        let changed = tx.execute(
            "UPDATE stop_hook_runs SET state='interrupted',completed_at_ms=?1 WHERE state='running'",
            params![now_ms],
        )?;
        // The frozen in-memory call and its approval client are no longer available.
        revocation::end_owner(&tx, now_ms, PermissionRevocation::Interrupted)?;
        if self.schema_version >= 12 {
            plan::interrupt(&tx)?;
        }
        // Do not infer successful completion even when every child had already exited.
        tx.execute(
            "UPDATE task_executions SET state='recovering',resolved_at_ms=?1
             WHERE state IN ('running','verifying')",
            [now_ms],
        )?;
        tx.commit()?;
        u64::try_from(changed).map_err(|_| HistoryError::Invalid("negative recovery count"))
    }

    pub fn stop_hook_run(&self, run_id: &str) -> Result<Option<StopHookRunRecord>> {
        if self.schema_version < 6 {
            return Ok(None);
        }
        validate_stop_hook_id(run_id, "stop hook run ID is invalid")?;
        stop_hook_run_query(&self.db, run_id)
    }
    fn usage_page_query<P: rusqlite::Params>(
        &self,
        sql: &str,
        parameters: P,
    ) -> Result<Vec<UsageRecord>> {
        // Headless and legacy stores have no desktop catalog. Limit the
        // snapshot selection before looking up one audit row per request.
        let has_prefixes: bool = self.db.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='desktop_prompt_prefixes')"
        )?.query_row([], |r| r.get(0))?;
        let sql = format!(
            "SELECT sequence,request_id,session_id,task_id,turn_no,snapshot_json FROM {} {sql}",
            self.usage_ledger()?
        );
        let query = if has_prefixes {
            format!(
                "SELECT u.*,p.changes FROM ({sql}) u
                     LEFT JOIN desktop_prompt_prefixes p
                       ON p.sequence=u.sequence AND p.session_id=u.session_id
                       AND p.role=json_extract(u.snapshot_json,'$.role')
                     ORDER BY u.sequence DESC"
            )
        } else {
            format!("SELECT u.*,NULL FROM ({sql}) u ORDER BY u.sequence DESC")
        };
        let mut statement = self.db.prepare_cached(&query)?;
        let rows = statement.query_map(parameters, |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
            ))
        })?;
        let mut records = Vec::new();
        for row in rows {
            let (sequence, request_id, session_id, task_id, turn_no, snapshot_json, prefix_changes) =
                row?;
            let sequence = u64::try_from(sequence)
                .map_err(|_| HistoryError::Invalid("negative usage sequence"))?;
            let turn_no =
                u32::try_from(turn_no).map_err(|_| HistoryError::Invalid("invalid usage turn"))?;
            let usage: Usage = serde_json::from_str(&snapshot_json)
                .map_err(|_| HistoryError::Invalid("invalid usage snapshot"))?;
            if usage.request_id != request_id {
                return Err(HistoryError::Invalid("usage request id mismatch"));
            }
            records.push(UsageRecord {
                sequence,
                session_id,
                task_id,
                turn_no,
                usage,
                prefix_changes,
            });
        }
        Ok(records)
    }

    fn usage_totals_query<P: rusqlite::Params>(
        &self,
        sql: &str,
        parameters: P,
        mut visit: impl FnMut(&Usage) -> Result<()>,
    ) -> Result<UsageTotals> {
        let mut statement = self.db.prepare_cached(&format!(
            "SELECT request_id,snapshot_json FROM {} {sql}",
            self.usage_ledger()?
        ))?;
        let mut rows = statement.query(parameters)?;
        let mut accumulator = UsageTotalsAccumulator::new();
        while let Some(row) = rows.next()? {
            let request_id: String = row.get(0)?;
            let usage: Usage = serde_json::from_str(&row.get::<_, String>(1)?)
                .map_err(|_| HistoryError::Invalid("invalid usage snapshot"))?;
            if usage.request_id != request_id {
                return Err(HistoryError::Invalid("usage request id mismatch"));
            }
            visit(&usage)?;
            accumulator.include(&usage);
        }
        Ok(accumulator.finish())
    }
}

pub(super) fn validate_stop_hook_id(value: &str, message: &'static str) -> Result<()> {
    if value.trim().is_empty() || value.len() > 256 {
        return Err(HistoryError::Invalid(message));
    }
    Ok(())
}
fn validate_stop_hook_run_start(run: &StopHookRunRecord) -> Result<()> {
    validate_stop_hook_id(&run.run_id, "stop hook run ID is invalid")?;
    validate_stop_hook_id(&run.session_id, "stop hook session ID is invalid")?;
    validate_stop_hook_id(&run.task_id, "stop hook task ID is invalid")?;
    validate_stop_hook_id(&run.turn_id, "stop hook turn ID is invalid")?;
    if run.state != StopHookRunState::Running
        || run.completed_at_ms.is_some()
        || run.checks.is_empty()
        || run.checks.len() > 256
    {
        return Err(HistoryError::Invalid("stop hook run is invalid"));
    }
    i64::try_from(run.created_at_ms)
        .map_err(|_| HistoryError::Invalid("stop hook start time overflow"))?;
    let mut ids = HashSet::with_capacity(run.checks.len());
    for (index, check) in run.checks.iter().enumerate() {
        validate_stop_hook_id(&check.check_id, "stop hook check ID is invalid")?;
        if check.program.trim().is_empty()
            || check.program.len() > 16_384
            || check.args.len() > 256
            || !ids.insert(check.check_id.as_str())
            || check.ordinal
                != u32::try_from(index)
                    .map_err(|_| HistoryError::Invalid("too many stop hook checks"))?
            || check.state != StopHookCheckState::Pending
            || check.started_at_ms.is_some()
            || check.completed_at_ms.is_some()
            || check.exit_code.is_some()
            || check.summary.is_some()
        {
            return Err(HistoryError::Invalid("stop hook checklist is invalid"));
        }
        let args_bytes = check
            .args
            .iter()
            .try_fold(0_usize, |total, arg| total.checked_add(arg.len()))
            .ok_or(HistoryError::Invalid("stop hook arguments are too large"))?;
        if args_bytes > 64 * 1024 || check.args.iter().any(|arg| arg.len() > 16_384) {
            return Err(HistoryError::Invalid("stop hook arguments are too large"));
        }
    }
    Ok(())
}
fn validate_stop_hook_result(
    state: StopHookCheckState,
    exit_code: Option<i32>,
    summary: &str,
) -> Result<()> {
    if summary.len() > 4096
        || matches!(
            state,
            StopHookCheckState::Pending
                | StopHookCheckState::Running
                | StopHookCheckState::Interrupted
        )
    {
        return Err(HistoryError::Invalid("stop hook check result is invalid"));
    }
    if (state == StopHookCheckState::Passed && exit_code != Some(0))
        || (matches!(
            state,
            StopHookCheckState::Cancelled | StopHookCheckState::TimedOut
        ) && exit_code.is_some())
    {
        return Err(HistoryError::Invalid(
            "stop hook check result is inconsistent",
        ));
    }
    Ok(())
}
fn stop_hook_run_state_name(state: StopHookRunState) -> &'static str {
    match state {
        StopHookRunState::Running => "running",
        StopHookRunState::Passed => "passed",
        StopHookRunState::Failed => "failed",
        StopHookRunState::Cancelled => "cancelled",
        StopHookRunState::TimedOut => "timed_out",
        StopHookRunState::BudgetExceeded => "budget_exceeded",
        StopHookRunState::Interrupted => "interrupted",
    }
}
fn stop_hook_check_state_name(state: StopHookCheckState) -> &'static str {
    match state {
        StopHookCheckState::Pending => "pending",
        StopHookCheckState::Running => "running",
        StopHookCheckState::Passed => "passed",
        StopHookCheckState::Failed => "failed",
        StopHookCheckState::Cancelled => "cancelled",
        StopHookCheckState::TimedOut => "timed_out",
        StopHookCheckState::Interrupted => "interrupted",
    }
}
fn parse_stop_hook_run_state(state: &str) -> Result<StopHookRunState> {
    match state {
        "running" => Ok(StopHookRunState::Running),
        "passed" => Ok(StopHookRunState::Passed),
        "failed" => Ok(StopHookRunState::Failed),
        "cancelled" => Ok(StopHookRunState::Cancelled),
        "timed_out" => Ok(StopHookRunState::TimedOut),
        "budget_exceeded" => Ok(StopHookRunState::BudgetExceeded),
        "interrupted" => Ok(StopHookRunState::Interrupted),
        _ => Err(HistoryError::Invalid("unknown stop hook run state")),
    }
}
fn parse_stop_hook_check_state(state: &str) -> Result<StopHookCheckState> {
    match state {
        "pending" => Ok(StopHookCheckState::Pending),
        "running" => Ok(StopHookCheckState::Running),
        "passed" => Ok(StopHookCheckState::Passed),
        "failed" => Ok(StopHookCheckState::Failed),
        "cancelled" => Ok(StopHookCheckState::Cancelled),
        "timed_out" => Ok(StopHookCheckState::TimedOut),
        "interrupted" => Ok(StopHookCheckState::Interrupted),
        _ => Err(HistoryError::Invalid("unknown stop hook check state")),
    }
}
fn stop_hook_run_query(db: &Connection, run_id: &str) -> Result<Option<StopHookRunRecord>> {
    let header = db
        .query_row(
            "SELECT session_id,task_id,turn_id,state,created_at_ms,completed_at_ms
             FROM stop_hook_runs WHERE run_id=?1",
            params![run_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                ))
            },
        )
        .optional()?;
    let Some((session_id, task_id, turn_id, state, created_at_ms, completed_at_ms)) = header else {
        return Ok(None);
    };
    let mut statement = db.prepare_cached(
        "SELECT ordinal,check_id,program,args_json,state,started_at_ms,completed_at_ms,exit_code,summary
         FROM stop_hook_checks WHERE run_id=?1 ORDER BY ordinal",
    )?;
    let rows = statement.query_map(params![run_id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, Option<i64>>(5)?,
            row.get::<_, Option<i64>>(6)?,
            row.get::<_, Option<i32>>(7)?,
            row.get::<_, Option<String>>(8)?,
        ))
    })?;
    let mut checks = Vec::new();
    for row in rows {
        let (
            ordinal,
            check_id,
            program,
            args_json,
            check_state,
            started_at_ms,
            check_completed_at_ms,
            exit_code,
            summary,
        ) = row?;
        if args_json.len() > 64 * 1024 {
            return Err(HistoryError::Invalid(
                "stored stop hook arguments are too large",
            ));
        }
        let args: Vec<String> = serde_json::from_str(&args_json)
            .map_err(|_| HistoryError::Invalid("invalid stored stop hook arguments"))?;
        if args.len() > 256 || args.iter().any(|arg| arg.len() > 16_384) {
            return Err(HistoryError::Invalid(
                "stored stop hook arguments are too large",
            ));
        }
        if summary.as_ref().is_some_and(|value| value.len() > 4096) {
            return Err(HistoryError::Invalid(
                "stored stop hook summary is too large",
            ));
        }
        checks.push(StopHookCheckRecord {
            ordinal: u32::try_from(ordinal)
                .map_err(|_| HistoryError::Invalid("negative stop hook ordinal"))?,
            check_id,
            program,
            args,
            state: parse_stop_hook_check_state(&check_state)?,
            started_at_ms: started_at_ms
                .map(u64::try_from)
                .transpose()
                .map_err(|_| HistoryError::Invalid("negative stop hook check time"))?,
            completed_at_ms: check_completed_at_ms
                .map(u64::try_from)
                .transpose()
                .map_err(|_| HistoryError::Invalid("negative stop hook check time"))?,
            exit_code,
            summary,
        });
    }
    Ok(Some(StopHookRunRecord {
        run_id: run_id.to_owned(),
        session_id,
        task_id,
        turn_id,
        state: parse_stop_hook_run_state(&state)?,
        created_at_ms: u64::try_from(created_at_ms)
            .map_err(|_| HistoryError::Invalid("negative stop hook run time"))?,
        completed_at_ms: completed_at_ms
            .map(u64::try_from)
            .transpose()
            .map_err(|_| HistoryError::Invalid("negative stop hook run time"))?,
        checks,
    }))
}
// Version 12 is opt-in. Check the complete projection before accepting a
// store, including read-only opens that will never run the migration.
fn checked_version(db: &Connection) -> Result<u32> {
    let current = version(db)?;
    if current == 12 {
        db.prepare(
            "SELECT c.repository,c.checkout,c.branch,c.base_commit,s.ordinal,s.call_id,s.target,
                    s.content_hash,s.started_sequence,s.completed_sequence,s.snapshot_id,
                    o.stream_task,o.stream_turn,e.sequence,e.timestamp_ms,e.payload_json
             FROM code_tasks c JOIN code_steps s USING(run_id)
             JOIN turn_owners o USING(session_id,turn_no)
             JOIN session_events e USING(session_id,turn_no) LIMIT 0",
        )
        .map_err(|_| HistoryError::Version(current))?;
    }
    Ok(current)
}

fn version(db: &Connection) -> rusqlite::Result<u32> {
    db.query_row("PRAGMA user_version", [], |row| row.get(0))
}

struct TokenTotal {
    value: u64,
    complete: bool,
}

impl TokenTotal {
    fn new() -> Self {
        Self {
            value: 0,
            complete: true,
        }
    }

    fn include(&mut self, value: Option<u32>) {
        if let Some(value) = value {
            self.value = self.value.saturating_add(u64::from(value));
        } else {
            self.complete = false;
        }
    }

    fn finish(&self) -> Option<u64> {
        self.complete.then_some(self.value)
    }
}

struct UsageTotalsAccumulator {
    request_count: u64,
    input_tokens: TokenTotal,
    output_tokens: TokenTotal,
    reasoning_tokens: TokenTotal,
    cache_read_tokens: TokenTotal,
    cache_write_tokens: TokenTotal,
    uncached_tokens: TokenTotal,
    context_used: TokenTotal,
}

#[test]
fn token_totals_saturate_and_missing_values_stay_unknown() {
    let mut total = TokenTotal::new();
    total.value = u64::MAX - 1;
    total.include(Some(u32::MAX));
    assert_eq!(total.finish(), Some(u64::MAX));
    total.include(None);
    total.include(Some(0));
    assert_eq!(total.finish(), None);
}

impl UsageTotalsAccumulator {
    fn new() -> Self {
        Self {
            request_count: 0,
            input_tokens: TokenTotal::new(),
            output_tokens: TokenTotal::new(),
            reasoning_tokens: TokenTotal::new(),
            cache_read_tokens: TokenTotal::new(),
            cache_write_tokens: TokenTotal::new(),
            uncached_tokens: TokenTotal::new(),
            context_used: TokenTotal::new(),
        }
    }

    fn include(&mut self, usage: &Usage) {
        self.request_count = self.request_count.saturating_add(1);
        self.input_tokens.include(usage.input_tokens);
        self.output_tokens.include(usage.output_tokens);
        self.reasoning_tokens.include(usage.reasoning_tokens);
        self.cache_read_tokens.include(usage.cache_read_tokens);
        self.cache_write_tokens.include(usage.cache_write_tokens);
        self.uncached_tokens.include(usage.uncached_tokens);
        self.context_used.include(usage.context_used);
    }

    fn finish(self) -> UsageTotals {
        UsageTotals {
            request_count: self.request_count,
            input_tokens: self.input_tokens.finish(),
            output_tokens: self.output_tokens.finish(),
            reasoning_tokens: self.reasoning_tokens.finish(),
            cache_read_tokens: self.cache_read_tokens.finish(),
            cache_write_tokens: self.cache_write_tokens.finish(),
            uncached_tokens: self.uncached_tokens.finish(),
            context_used: self.context_used.finish(),
        }
    }
}

const PAGE_ROW_OVERHEAD: usize = 256;

fn charge_page(remaining: &mut usize, row: &rusqlite::Row<'_>, columns: &[usize]) -> Result<()> {
    use rusqlite::types::ValueRef;
    *remaining = remaining
        .checked_sub(PAGE_ROW_OVERHEAD)
        .ok_or(HistoryError::PageBudget)?;
    for &column in columns {
        match row.get_ref(column)? {
            ValueRef::Text(bytes) => {
                *remaining = remaining
                    .checked_sub(bytes.len())
                    .ok_or(HistoryError::PageBudget)?
            }
            ValueRef::Null => (),
            _ => return Err(HistoryError::Invalid("invalid page text")),
        }
    }
    Ok(())
}

fn decode_body(row: &rusqlite::Row<'_>, start: usize) -> Result<StoredText> {
    let bytes = u64::try_from(row.get::<_, i64>(start)?)
        .map_err(|_| HistoryError::Invalid("negative length"))?;
    if bytes <= INLINE_LIMIT as u64 {
        let value: String = row.get(start + 1)?;
        if value.len() as u64 != bytes {
            return Err(HistoryError::Invalid("wrong inline byte length"));
        }
        return Ok(StoredText::Inline(
            InlineText::try_from(value).map_err(HistoryError::Invalid)?,
        ));
    }
    let hash = blake3::Hash::from_hex(row.get::<_, String>(start + 2)?)
        .map_err(|_| HistoryError::Invalid("invalid Blob ID"))?;
    let preview =
        InlineText::try_from(row.get::<_, String>(start + 3)?).map_err(HistoryError::Invalid)?;
    if preview.as_str().lines().count() > 20 {
        return Err(HistoryError::Invalid("preview exceeds 20 lines"));
    }
    Ok(StoredText::External {
        hash,
        bytes,
        preview,
    })
}

/// Dropping a batch rolls back all SQL changes. Pending markers are unlocked and
/// left for the next recovery pass, which consults only committed ownership refs.
pub struct WriteBatch<'a> {
    tx: Option<Transaction<'a>>,
    blobs: &'a BlobStore,
    // Preserve multiplicity so one batch can finish several identical puts.
    pending_hashes: RefCell<Vec<Hash>>,
}

impl<'a> WriteBatch<'a> {
    fn transaction(&self) -> Result<&Transaction<'a>> {
        self.tx
            .as_ref()
            .ok_or(HistoryError::Invalid("batch is already finished"))
    }

    pub fn add_turn(&self, session: &str, number: u32, user: &str, assistant: &str) -> Result<()> {
        let tx = self.transaction()?;
        tx.prepare_cached(
            "INSERT INTO turns (session_id,turn_no,user_text,assistant_text) VALUES (?1,?2,?3,?4)",
        )?
        .execute(params![session, number, user, assistant])?;
        if session.starts_with("chat-") && tx.table_exists(None, "desktop_sessions")? {
            sessions::touch_turn(tx, session, number, user)?;
        }
        Ok(())
    }

    pub fn add_artifact(&self, session: &str, number: u32, artifact: &Artifact) -> Result<()> {
        let tx = self.transaction()?;
        let kind = match artifact.kind {
            ArtifactKind::Tool => "tool",
            ArtifactKind::Diff => "diff",
        };
        let (size, inline, hash, preview) = match &artifact.body {
            StoredText::Inline(text) => {
                let size = i64::try_from(text.as_str().len())
                    .map_err(|_| HistoryError::Invalid("inline length overflow"))?;
                (size, Some(text.as_str()), None, None)
            }
            StoredText::External {
                hash,
                bytes,
                preview,
            } => {
                if preview.as_str().lines().count() > 20 {
                    return Err(HistoryError::Invalid("preview exceeds 20 lines"));
                }
                let actual = self.blobs.open_verified(*hash)?.metadata()?.len();
                if actual != *bytes {
                    return Err(HistoryError::Invalid("wrong Blob length"));
                }
                let size = i64::try_from(*bytes)
                    .map_err(|_| HistoryError::Invalid("Blob length overflow"))?;
                let hash_text = hash.to_hex().to_string();
                let known_len: Option<i64> = tx
                    .query_row(
                        "SELECT byte_len FROM blobs WHERE blob_hash=?1",
                        params![hash_text.as_str()],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(known_len) = known_len {
                    if known_len != size {
                        return Err(HistoryError::Invalid("Blob length conflicts with catalog"));
                    }
                } else {
                    tx.execute(
                        "INSERT INTO blobs (blob_hash,byte_len) VALUES (?1,?2)",
                        params![hash_text.as_str(), size],
                    )?;
                }
                tx.execute(
                    "INSERT INTO blob_refs (blob_hash,owner_kind,owner_key) VALUES (?1,'artifact',?2)",
                    params![hash_text.as_str(), artifact_owner_key(session, number, &artifact.call_id)],
                )?;
                self.pending_hashes.borrow_mut().push(*hash);
                (size, None, Some(hash_text), Some(preview.as_str()))
            }
        };
        tx.prepare_cached(
            "INSERT INTO artifacts (session_id,turn_no,call_id,kind,byte_len,inline_text,blob_hash,preview)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)")?
            .execute(params![session,number,artifact.call_id,kind,size,inline,hash,preview])?;
        Ok(())
    }

    /// Persist all original targets for one operation atomically inside this write batch.
    pub fn add_snapshot(&self, snapshot: &SnapshotRecord) -> Result<()> {
        let tx = self.transaction()?;
        if snapshot.snapshot_id.is_empty()
            || snapshot.snapshot_id.len() > 256
            || snapshot.session_id.trim().is_empty()
            || snapshot.task_id.trim().is_empty()
            || snapshot.turn_id.trim().is_empty()
            || snapshot.files.is_empty()
            || snapshot.files.len() > 1024
        {
            return Err(HistoryError::Invalid(
                "snapshot identity or target count is invalid",
            ));
        }
        let created_at_ms = i64::try_from(snapshot.created_at_ms)
            .map_err(|_| HistoryError::Invalid("snapshot time overflow"))?;
        effects::require_settled(tx, &snapshot.session_id, &snapshot.task_id)?;
        tx.execute_batch("SAVEPOINT add_snapshot")?;
        let result = (|| {
            tx.execute(
                "INSERT INTO snapshots
                     (snapshot_id,session_id,task_id,turn_id,operation_fingerprint,created_at_ms)
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![
                    snapshot.snapshot_id,
                    snapshot.session_id,
                    snapshot.task_id,
                    snapshot.turn_id,
                    snapshot.operation_fingerprint.as_slice(),
                    created_at_ms
                ],
            )?;

            let mut seen_paths = HashSet::with_capacity(snapshot.files.len());
            let mut pending_hashes = Vec::new();
            for (target_index, file) in snapshot.files.iter().enumerate() {
                if file.path.is_empty()
                    || file.path.len() > 32 * 1024
                    || !Path::new(&file.path).is_absolute()
                    || !seen_paths.insert(file.path.as_str())
                {
                    return Err(HistoryError::Invalid("snapshot target path is invalid"));
                }
                let (byte_len, inline_bytes, blob_hash) = match &file.content {
                    StoredBytes::Inline(bytes) => {
                        if bytes.len() > INLINE_LIMIT {
                            return Err(HistoryError::Invalid(
                                "inline snapshot exceeds byte limit",
                            ));
                        }
                        (bytes.len() as u64, Some(bytes.as_slice()), None)
                    }
                    StoredBytes::External { hash, bytes } => {
                        if *bytes <= INLINE_LIMIT as u64 {
                            return Err(HistoryError::Invalid("small snapshot must be inline"));
                        }
                        let actual = self.blobs.open_verified(*hash)?.metadata()?.len();
                        if actual != *bytes {
                            return Err(HistoryError::Invalid("wrong snapshot Blob length"));
                        }
                        let size = i64::try_from(*bytes)
                            .map_err(|_| HistoryError::Invalid("snapshot Blob length overflow"))?;
                        let hash_text = hash.to_hex().to_string();
                        let known_len: Option<i64> = tx
                            .query_row(
                                "SELECT byte_len FROM blobs WHERE blob_hash=?1",
                                params![hash_text.as_str()],
                                |row| row.get(0),
                            )
                            .optional()?;
                        if let Some(known_len) = known_len {
                            if known_len != size {
                                return Err(HistoryError::Invalid(
                                    "snapshot Blob length conflicts with catalog",
                                ));
                            }
                        } else {
                            tx.execute(
                                "INSERT INTO blobs (blob_hash,byte_len) VALUES (?1,?2)",
                                params![hash_text.as_str(), size],
                            )?;
                        }
                        tx.execute(
                            "INSERT INTO blob_refs (blob_hash,owner_kind,owner_key)
                             VALUES (?1,'snapshot',?2)",
                            params![
                                hash_text.as_str(),
                                snapshot_blob_owner_key(&snapshot.snapshot_id, target_index)
                            ],
                        )?;
                        pending_hashes.push(*hash);
                        (*bytes, None, Some(hash_text))
                    }
                };
                if !file.existed && (file.read_only || byte_len != 0 || blob_hash.is_some()) {
                    return Err(HistoryError::Invalid(
                        "absent target has original file data",
                    ));
                }
                tx.execute(
                    "INSERT INTO snapshot_files
                         (snapshot_id,target_index,path,existed,read_only,byte_len,inline_bytes,blob_hash)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                    params![
                        snapshot.snapshot_id,
                        i64::try_from(target_index)
                            .map_err(|_| HistoryError::Invalid("snapshot index overflow"))?,
                        file.path,
                        i64::from(file.existed),
                        i64::from(file.read_only),
                        i64::try_from(byte_len)
                            .map_err(|_| HistoryError::Invalid("snapshot length overflow"))?,
                        inline_bytes,
                        blob_hash
                    ],
                )?;
            }
            Ok(pending_hashes)
        })();

        match result {
            Ok(hashes) => {
                tx.execute_batch("RELEASE add_snapshot")?;
                self.pending_hashes.borrow_mut().extend(hashes);
                Ok(())
            }
            Err(error) => {
                tx.execute_batch("ROLLBACK TO add_snapshot; RELEASE add_snapshot")?;
                Err(error)
            }
        }
    }

    /// Upsert one cumulative request snapshot. Replays update one row and never add billing twice.
    pub fn upsert_usage(
        &self,
        session_id: &str,
        task_id: &str,
        turn_no: u32,
        usage: &Usage,
    ) -> Result<UsageWrite> {
        let tx = self.transaction()?;
        let owned: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM ask_requests WHERE request_id=?1)",
            [&usage.request_id],
            |r| r.get(0),
        )?;
        if owned {
            return Err(HistoryError::UsageIdentity);
        }
        Self::store_usage(tx, session_id, task_id, turn_no, usage, false)
    }

    fn store_usage(
        tx: &Transaction<'_>,
        session_id: &str,
        task_id: &str,
        turn_no: u32,
        usage: &Usage,
        hosted: bool,
    ) -> Result<UsageWrite> {
        if session_id.trim().is_empty()
            || task_id.trim().is_empty()
            || usage.request_id.trim().is_empty()
            || usage.provider.trim().is_empty()
            || usage.model.trim().is_empty()
            || turn_no == 0
        {
            return Err(HistoryError::Invalid("usage identity is incomplete"));
        }
        let existing: Option<(String, String, i64, String)> = tx
            .query_row(
                "SELECT session_id,task_id,turn_no,snapshot_json
                 FROM usage_snapshots WHERE request_id=?1",
                params![usage.request_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let encoded = serde_json::to_string(usage)
            .map_err(|_| HistoryError::Invalid("usage serialization failed"))?;

        if let Some((stored_session, stored_task, stored_turn, stored_json)) = existing {
            let previous: Usage = serde_json::from_str(&stored_json)
                .map_err(|_| HistoryError::Invalid("invalid stored usage snapshot"))?;
            if stored_session != session_id
                || stored_task != task_id
                || stored_turn != i64::from(turn_no)
                || previous.provider != usage.provider
                || previous.model != usage.model
                || previous.role != usage.role
                || (hosted && !ask::same_terms(&previous, usage))
            {
                return Err(HistoryError::UsageIdentity);
            }
            if previous == *usage {
                return Ok(UsageWrite::Duplicate);
            }
            ensure_usage_monotonic("input_tokens", previous.input_tokens, usage.input_tokens)?;
            ensure_usage_monotonic("output_tokens", previous.output_tokens, usage.output_tokens)?;
            ensure_usage_monotonic(
                "reasoning_tokens",
                previous.reasoning_tokens,
                usage.reasoning_tokens,
            )?;
            ensure_usage_monotonic(
                "cache_read_tokens",
                previous.cache_read_tokens,
                usage.cache_read_tokens,
            )?;
            ensure_usage_monotonic(
                "cache_write_tokens",
                previous.cache_write_tokens,
                usage.cache_write_tokens,
            )?;
            ensure_usage_monotonic("context_used", previous.context_used, usage.context_used)?;
            if tx.execute(
                "UPDATE usage_snapshots SET snapshot_json=?1 WHERE request_id=?2",
                params![encoded, usage.request_id],
            )? != 1
            {
                return Err(HistoryError::Invalid("usage update not recorded"));
            }
            return Ok(UsageWrite::Updated);
        }

        if tx.execute(
            "INSERT INTO usage_snapshots
                 (request_id,session_id,task_id,turn_no,snapshot_json,recorded_at_ms)
             VALUES (?1,?2,?3,?4,?5,CAST(unixepoch('subsec')*1000 AS INTEGER))",
            params![usage.request_id, session_id, task_id, turn_no, encoded],
        )? != 1
        {
            return Err(HistoryError::Invalid("usage not recorded"));
        }
        Ok(UsageWrite::Inserted)
    }

    pub fn commit(mut self) -> Result<()> {
        let tx = self
            .tx
            .take()
            .ok_or(HistoryError::Invalid("batch is already finished"))?;
        tx.commit()?;
        while let Some(hash) = self.pending_hashes.get_mut().pop() {
            self.blobs.release_pending(hash)?;
        }
        Ok(())
    }
}

impl Drop for WriteBatch<'_> {
    fn drop(&mut self) {
        // Explicitly drop the transaction first so recovery never observes its
        // uncommitted refs as ownership.
        drop(self.tx.take());
        for hash in self.pending_hashes.get_mut().drain(..) {
            let _ = self.blobs.unlock_pending(hash);
        }
    }
}

fn migrate_v1(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "CREATE TABLE blobs (
             blob_hash TEXT PRIMARY KEY CHECK (
                 length(blob_hash) = 64 AND blob_hash NOT GLOB '*[^0-9a-f]*'
             ),
             byte_len INTEGER NOT NULL CHECK (byte_len > 4096)
         ) STRICT, WITHOUT ROWID;
         CREATE TABLE blob_refs (
             blob_hash TEXT NOT NULL,
             owner_kind TEXT NOT NULL,
             owner_key TEXT NOT NULL,
             PRIMARY KEY (blob_hash, owner_kind, owner_key),
             FOREIGN KEY (blob_hash) REFERENCES blobs(blob_hash)
         ) STRICT, WITHOUT ROWID;
         CREATE INDEX blob_refs_by_hash ON blob_refs (blob_hash);
         INSERT INTO blobs(blob_hash,byte_len)
             SELECT blob_hash,MAX(byte_len) FROM artifacts
             WHERE blob_hash IS NOT NULL GROUP BY blob_hash;
         INSERT INTO blob_refs(blob_hash,owner_kind,owner_key)
             SELECT blob_hash,'artifact',
                    length(CAST(session_id AS BLOB)) || ':' || session_id || ':' ||
                    turn_no || ':' || length(CAST(call_id AS BLOB)) || ':' || call_id
             FROM artifacts WHERE blob_hash IS NOT NULL;
         PRAGMA user_version=2;",
    )
}

fn artifact_owner_key(session: &str, number: u32, call_id: &str) -> String {
    format!(
        "{}:{session}:{number}:{}:{call_id}",
        session.len(),
        call_id.len()
    )
}

fn snapshot_blob_owner_key(snapshot_id: &str, target_index: usize) -> String {
    format!("{}:{snapshot_id}:{target_index}", snapshot_id.len())
}

fn decode_bool(value: i64, message: &'static str) -> Result<bool> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(HistoryError::Invalid(message)),
    }
}

fn validate_permission_request(request: &PermissionRequestRecord) -> Result<()> {
    let displayed = [
        request.operation.as_str(),
        request.target.as_str(),
        request.impact.as_str(),
        request.risk.as_str(),
    ];
    let arguments_bytes = request
        .arguments
        .iter()
        .try_fold(0_usize, |total, argument| total.checked_add(argument.len()))
        .ok_or(HistoryError::Invalid("approval arguments are too large"))?;
    if request.request_id.is_empty()
        || request.request_id.len() > 256
        || request.session_id.trim().is_empty()
        || request.task_id.trim().is_empty()
        || request.turn_id.trim().is_empty()
        || displayed
            .iter()
            .any(|value| value.is_empty() || value.len() > 4096)
        || request.arguments.len() > 128
        || arguments_bytes > 64 * 1024
        || request.created_at_ms >= request.expires_at_ms
        || request.created_at_ms > i64::MAX as u64
        || request.expires_at_ms > i64::MAX as u64
        || request.state != PermissionRequestState::Pending
        || request.resolved_at_ms.is_some()
        || request.consumed_at_ms.is_some()
    {
        return Err(HistoryError::Invalid("approval request is invalid"));
    }
    Ok(())
}

fn same_permission_request_identity(
    stored: &PermissionRequestRecord,
    incoming: &PermissionRequestRecord,
) -> bool {
    stored.request_id == incoming.request_id
        && stored.session_id == incoming.session_id
        && stored.task_id == incoming.task_id
        && stored.turn_id == incoming.turn_id
        && stored.operation_fingerprint == incoming.operation_fingerprint
        && stored.operation == incoming.operation
        && stored.target == incoming.target
        && stored.arguments == incoming.arguments
        && stored.impact == incoming.impact
        && stored.risk == incoming.risk
        && stored.created_at_ms == incoming.created_at_ms
        && stored.expires_at_ms == incoming.expires_at_ms
}

fn permission_request_query(
    db: &Connection,
    request_id: &str,
) -> Result<Option<PermissionRequestRecord>> {
    let stored = db
        .query_row(
            "SELECT session_id,task_id,turn_id,operation_fingerprint,operation,target,
                    arguments_json,impact,risk,created_at_ms,expires_at_ms,state,
                    resolved_at_ms,consumed_at_ms
             FROM permission_requests WHERE request_id=?1",
            params![request_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Vec<u8>>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, i64>(9)?,
                    row.get::<_, i64>(10)?,
                    row.get::<_, String>(11)?,
                    row.get::<_, Option<i64>>(12)?,
                    row.get::<_, Option<i64>>(13)?,
                ))
            },
        )
        .optional()?;
    let Some((
        session_id,
        task_id,
        turn_id,
        fingerprint,
        operation,
        target,
        arguments_json,
        impact,
        risk,
        created_at_ms,
        expires_at_ms,
        state,
        resolved_at_ms,
        consumed_at_ms,
    )) = stored
    else {
        return Ok(None);
    };
    if arguments_json.len() > 64 * 1024 {
        return Err(HistoryError::Invalid(
            "stored approval arguments are too large",
        ));
    }
    let operation_fingerprint: [u8; 32] = fingerprint
        .try_into()
        .map_err(|_| HistoryError::Invalid("invalid approval fingerprint"))?;
    let state = match state.as_str() {
        "pending" => PermissionRequestState::Pending,
        "approved" => PermissionRequestState::Approved,
        "denied" => PermissionRequestState::Denied,
        "consumed" => PermissionRequestState::Consumed,
        _ => return Err(HistoryError::Invalid("unknown approval request state")),
    };
    Ok(Some(PermissionRequestRecord {
        request_id: request_id.to_owned(),
        session_id,
        task_id,
        turn_id,
        operation_fingerprint,
        operation,
        target,
        arguments: serde_json::from_str(&arguments_json)
            .map_err(|_| HistoryError::Invalid("invalid approval arguments"))?,
        impact,
        risk,
        created_at_ms: u64::try_from(created_at_ms)
            .map_err(|_| HistoryError::Invalid("negative approval request time"))?,
        expires_at_ms: u64::try_from(expires_at_ms)
            .map_err(|_| HistoryError::Invalid("negative approval expiry"))?,
        state,
        resolved_at_ms: resolved_at_ms
            .map(u64::try_from)
            .transpose()
            .map_err(|_| HistoryError::Invalid("negative approval resolution time"))?,
        consumed_at_ms: consumed_at_ms
            .map(u64::try_from)
            .transpose()
            .map_err(|_| HistoryError::Invalid("negative approval consumption time"))?,
    }))
}

fn ensure_usage_monotonic(
    field: &'static str,
    previous: Option<u32>,
    current: Option<u32>,
) -> Result<()> {
    match (previous, current) {
        (Some(previous), Some(current)) if current < previous => {
            Err(HistoryError::UsageRegressed(field))
        }
        (Some(_), None) => Err(HistoryError::UsageRegressed(field)),
        _ => Ok(()),
    }
}

fn migrate_v2(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "CREATE TABLE usage_snapshots (
             sequence INTEGER PRIMARY KEY AUTOINCREMENT,
             request_id TEXT NOT NULL UNIQUE CHECK (length(request_id) > 0),
             session_id TEXT NOT NULL,
             task_id TEXT NOT NULL CHECK (length(task_id) > 0),
             turn_no INTEGER NOT NULL CHECK (turn_no > 0),
             snapshot_json TEXT NOT NULL,
             FOREIGN KEY (session_id, turn_no) REFERENCES turns(session_id, turn_no)
         ) STRICT;
         CREATE INDEX usage_by_session_sequence ON usage_snapshots (session_id, sequence);
         CREATE INDEX usage_by_task_sequence ON usage_snapshots (task_id, sequence);
         CREATE INDEX usage_by_session_turn ON usage_snapshots (session_id, turn_no, sequence);
         PRAGMA user_version=3;",
    )
}

fn migrate_v3(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(include_str!("snapshot_schema.sql"))
}

fn migrate_v4(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(include_str!("approval_schema.sql"))
}

fn migrate_v5(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(include_str!("stop_hook_schema.sql"))
}
