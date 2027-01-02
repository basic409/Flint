//! Explicit maintenance only. Opening a report reader never schedules a sweep.
use super::{History, HistoryError, Result, checked_version};
use crate::blob::{BlobStore, marker_hash_from_name, regular_file};
use blake3::Hash;
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior, types::ValueRef};
use std::{
    collections::HashSet,
    fs, io,
    path::Path,
    time::{Duration, SystemTime},
};

#[cfg(test)]
#[path = "maintenance_tests.rs"]
mod tests;

pub const DEFAULT_BLOB_GRACE_PERIOD: Duration = Duration::from_secs(10 * 60);

/// Returned only if both SQLite integrity checks pass. File sizes are logical
/// lengths observed on disk, and can change independently of the WAL snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntegrityReport {
    pub database_bytes: u64,
    pub wal_bytes: u64,
    pub session_count: u64,
    pub event_count: u64,
    /// Distinct catalog, event and summary references, plus on-disk IDs
    /// conservatively retained because they also occur in other records.
    pub referenced_blobs: u64,
    /// Unowned files without publication markers, irrespective of age.
    pub orphan_blobs: u64,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BlobPruneReport {
    pub dry_run: bool,
    pub eligible_files: u64,
    pub eligible_bytes: u64,
    /// Successful unlinks only. Both actual totals are zero for a dry run.
    pub removed_files: u64,
    /// Sum of unlinked file lengths, not filesystem block allocation.
    pub bytes_freed: u64,
}

impl History {
    /// Read-only, including on a report reader. Checks database consistency,
    /// without opening or re-hashing the contents of any Blob file.
    pub fn verify_integrity(&self) -> Result<IntegrityReport> {
        let tx = self.db.unchecked_transaction()?;
        let version = check_database(&tx)?;
        let dir = self.blobs.directory()?;
        let scan = scan_blobs(&tx, version, dir)?;
        let mut orphan_blobs = 0;
        scan.visit_orphans(dir, |_, _| {
            orphan_blobs += 1;
            Ok(())
        })?;
        let wal_bytes = match file_size(&dir.with_file_name("history.sqlite3-wal")) {
            Ok(size) => size,
            Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
            Err(e) => return Err(e.into()),
        };
        Ok(IntegrityReport {
            database_bytes: file_size(&dir.with_file_name("history.sqlite3"))?,
            wal_bytes,
            session_count: session_count(&tx)?,
            event_count: if version >= 11 {
                row_count(&tx, "SELECT count(*) FROM session_events")?
            } else {
                0
            },
            referenced_blobs: scan.references.len() as u64,
            orphan_blobs,
        })
    }

    /// Skip files modified within the last ten minutes and all pending publications.
    pub fn prune_orphan_blobs(&self, dry_run: bool) -> Result<BlobPruneReport> {
        self.prune_orphan_blobs_with_grace(dry_run, DEFAULT_BLOB_GRACE_PERIOD)
    }

    /// A dry run takes only a read snapshot. For deletion, reserve the SQLite
    /// writer slot before the first read and hold it through the last unlink.
    /// A deferred WAL reader alone cannot prevent a new committed owner.
    pub fn prune_orphan_blobs_with_grace(
        &self,
        dry_run: bool,
        min_age: Duration,
    ) -> Result<BlobPruneReport> {
        self.prune_with(dry_run, min_age, |path, _| fs::remove_file(path))
    }

    /// Explicit GC must not run History::open's migrations or crash recovery:
    /// recovery can unlink a new publication before its grace period expires.
    /// The caller pins the store and unlinks relative to that directory.
    /// A checkpoint error leaves the completed deletion report intact.
    pub fn apply_blob_gc(
        root: &Path,
        min_age: Duration,
        unlink: impl FnMut(&Path, &fs::Metadata) -> io::Result<()>,
    ) -> Result<(BlobPruneReport, Result<()>)> {
        // Refuse a missing store, unsafe sidecars or an unknown schema before
        // opening for writes. Recheck the schema on the actual connection.
        Self::report_reader(root)?;
        let db = Connection::open_with_flags(
            root.join("history.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;")?;
        let history = Self::from_existing(root, db, true)?;
        let report = history.prune_with(false, min_age, unlink)?;
        Ok((report, history.checkpoint_wal()))
    }

    fn prune_with(
        &self,
        dry_run: bool,
        min_age: Duration,
        mut unlink: impl FnMut(&Path, &fs::Metadata) -> io::Result<()>,
    ) -> Result<BlobPruneReport> {
        let tx = if dry_run {
            self.db.unchecked_transaction()?
        } else {
            self.require_writable()?;
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?
        };
        let version = check_database(&tx)?;
        let _lock = if dry_run {
            None
        } else {
            Some(self.blobs.try_lock_publications()?)
        };
        let now = SystemTime::now();
        let dir = self.blobs.directory()?;
        let scan = scan_blobs(&tx, version, dir)?;
        let mut report = BlobPruneReport {
            dry_run,
            ..BlobPruneReport::default()
        };
        scan.visit_orphans(dir, |path, meta| {
            if !now
                .duration_since(meta.modified()?)
                .is_ok_and(|age| age >= min_age)
            {
                return Ok(());
            }
            let total = report
                .eligible_bytes
                .checked_add(meta.len())
                .ok_or(HistoryError::Invalid("Blob size overflow"))?;
            if !dry_run {
                // Revalidate after the potentially long database scan.
                self.blobs.directory()?;
                unlink(path, meta)?;
                report.removed_files += 1;
                report.bytes_freed = total;
            }
            report.eligible_files += 1;
            report.eligible_bytes = total;
            Ok(())
        })?;
        Ok(report)
    }
}

fn check_database(db: &Connection) -> Result<u32> {
    let status: String = db.query_row("PRAGMA main.quick_check", [], |row| row.get(0))?;
    if status != "ok" {
        return Err(HistoryError::Invalid("SQLite quick_check failed"));
    }
    if db.prepare("PRAGMA main.foreign_key_check")?.exists([])? {
        return Err(HistoryError::Invalid("SQLite foreign_key_check failed"));
    }
    match checked_version(db)? {
        version @ 1..=12 => Ok(version),
        version => Err(HistoryError::Version(version)),
    }
}

fn session_count(db: &Connection) -> Result<u64> {
    // Count empty desktop chats as well as non-desktop and snapshot-only sessions.
    let mut query =
        String::from("SELECT count(*) FROM (SELECT session_id FROM turns GROUP BY session_id");
    for table in [
        "snapshots",
        "permission_requests",
        "stop_hook_runs",
        "task_executions",
    ] {
        if db.table_exists(None, table)? {
            query.push_str(&format!(" UNION SELECT session_id FROM {table}"));
        }
    }
    if db.table_exists(None, "desktop_sessions")? {
        query.push_str(" UNION SELECT 'chat-'||id FROM desktop_sessions");
    }
    query.push(')');
    row_count(db, &query)
}

fn row_count(db: &Connection, sql: &str) -> Result<u64> {
    let count: i64 = db.query_row(sql, [], |row| row.get(0))?;
    u64::try_from(count).map_err(|_| HistoryError::Invalid("negative row count"))
}

// Recovery runs before writes. Only pay for the snapshot if an abandoned
// publication or queued deletion actually needs an ownership decision. Require
// the exact on-disk spelling even on case-insensitive filesystems. Both callers
// check for live publication markers separately under the publication lock.
pub(super) fn removal_lookup(
    tx: &Transaction<'_>,
    blobs: &BlobStore,
) -> impl FnMut(Hash) -> Result<bool> {
    let mut cache = None;
    move |hash| {
        let candidates = match &cache {
            Some(candidates) => candidates,
            None => {
                cache.insert(scan_blobs(tx, check_database(tx)?, blobs.directory()?)?.candidates)
            }
        };
        Ok(candidates.contains(&hash))
    }
}

struct BlobScan {
    references: HashSet<Hash>,
    candidates: HashSet<Hash>,
    pending: HashSet<Hash>,
}

fn scan_blobs(db: &Connection, version: u32, dir: &Path) -> Result<BlobScan> {
    // Take a single inventory. Never unlink a name first seen after the owner
    // scan, and never depend on markers sorting before their publications.
    let mut candidates = HashSet::new();
    let mut pending = HashSet::new();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        let Some(name) = name.to_str() else { continue };
        if let Some(hash) = marker_hash_from_name(name) {
            pending.insert(hash);
        } else if let Ok(hash) = Hash::from_hex(name)
            && name == hash.to_hex().as_str()
        {
            candidates.insert(hash);
        }
    }
    let mut references = referenced_hashes(db, version)?;
    collect_embedded(db, &candidates, &mut references)?;
    candidates.retain(|hash| !references.contains(hash));
    Ok(BlobScan {
        references,
        candidates,
        pending,
    })
}

fn referenced_hashes(db: &Connection, version: u32) -> Result<HashSet<Hash>> {
    // Scan all sessions, including archived chats and forks. The blobs table
    // records lengths, not ownership: finish_redo can leave that metadata
    // behind after the final owner has gone. The GC queue is not an owner either.
    let mut hashes = HashSet::new();
    let mut collect = |sql: &str| -> Result<()> {
        let mut stmt = db.prepare(sql)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let value = row
                .get_ref(0)?
                .as_str()
                .map_err(|_| HistoryError::Invalid("invalid Blob reference"))?;
            hashes.insert(
                Hash::from_hex(value).map_err(|_| HistoryError::Invalid("invalid Blob hash"))?,
            );
        }
        Ok(())
    };
    collect("SELECT blob_hash FROM artifacts WHERE blob_hash IS NOT NULL")?;
    if version >= 2 {
        collect("SELECT blob_hash FROM blob_refs")?;
    }
    if version >= 4 {
        collect("SELECT blob_hash FROM snapshot_files WHERE blob_hash IS NOT NULL")?;
    }
    for table in ["desktop_images", "desktop_redo"] {
        if db.table_exists(None, table)? {
            collect(&format!(
                "SELECT blob_hash FROM {table} WHERE blob_hash IS NOT NULL"
            ))?;
        }
    }
    if version >= 11 {
        // BlobRef events retain their own copy of the reference in the journal.
        collect(
            "SELECT json_extract(payload_json,'$.blob.hash') FROM session_events
                 WHERE json_extract(payload_json,'$.type')='BlobRef'
                    OR json_type(payload_json,'$.blob.hash') IS NOT NULL",
        )?;
    }
    // Count IDs in summaries and drafts even when the file itself is missing.
    for table in ["desktop_summaries", "desktop_summary_parts"] {
        if db.table_exists(None, table)? {
            let mut stmt = db.prepare(&format!("SELECT body FROM {table}"))?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let body = row
                    .get_ref(0)?
                    .as_str()
                    .map_err(|_| HistoryError::Invalid("invalid summary text"))?;
                for token in body.split(|c: char| !c.is_ascii_hexdigit()) {
                    if let Ok(hash) = Hash::from_hex(token) {
                        hashes.insert(hash);
                    }
                }
            }
        }
    }
    Ok(hashes)
}

// Text in turns, tool output, events, summaries, memories and extensions can
// quote an ID without a blob_refs row. Desktop tables can be added without a
// user_version bump. Inspect ordinary main tables, excluding derived indexes,
// encrypted secrets, length metadata and the deletion queue. Only retain
// ambiguous matches that name actual files, bounding memory even for hex dumps.
fn collect_embedded(
    db: &Connection,
    candidates: &HashSet<Hash>,
    hashes: &mut HashSet<Hash>,
) -> Result<()> {
    if candidates.is_subset(hashes) {
        return Ok(());
    }
    let mut tables = db.prepare("PRAGMA main.table_list")?;
    let mut tables = tables.query([])?;
    let mut decoded =
        db.prepare("SELECT key, atom FROM json_tree(CASE WHEN json_valid(?1) THEN ?1 END)")?;
    while let Some(table) = tables.next()? {
        let name: String = table.get(1)?;
        if table.get_ref(2)? != ValueRef::Text(b"table")
            || name.starts_with("sqlite_")
            || matches!(
                name.as_str(),
                "blobs" | "desktop_blob_gc" | "desktop_secrets"
            )
        {
            continue;
        }
        let quoted = name.replace('"', "\"\"");
        let mut stmt = db.prepare(&format!("SELECT * FROM main.\"{quoted}\" NOT INDEXED"))?;
        let count = stmt.column_count();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            for i in 0..count {
                let bytes = match row.get_ref(i)? {
                    ValueRef::Blob(b) => {
                        if let Ok(raw) = <[u8; 32]>::try_from(b) {
                            let hash = Hash::from_bytes(raw);
                            if candidates.contains(&hash) {
                                hashes.insert(hash);
                            }
                            continue;
                        }
                        b
                    }
                    ValueRef::Text(b) if b.len() >= 64 => b,
                    _ => continue,
                };
                collect_hex(bytes, candidates, hashes);
                // An escaped character can split a hash inside JSON, including
                // nested attachment records and inline tool results.
                if bytes.contains(&b'\\') && bytes.windows(2).any(|w| w == br"\u") {
                    let mut fields = decoded.query([ValueRef::Text(bytes)])?;
                    while let Some(field) = fields.next()? {
                        for col in 0..2 {
                            if let ValueRef::Text(text) = field.get_ref(col)? {
                                collect_hex(text, candidates, hashes);
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn collect_hex(bytes: &[u8], candidates: &HashSet<Hash>, hashes: &mut HashSet<Hash>) {
    if bytes.len() < 64 {
        return;
    }
    for run in bytes.split(|byte| !byte.is_ascii_hexdigit()) {
        for token in run.windows(64) {
            if let Ok(hash) = Hash::from_hex(token)
                && candidates.contains(&hash)
            {
                hashes.insert(hash);
            }
        }
    }
}

fn file_size(path: &Path) -> io::Result<u64> {
    let meta = path.symlink_metadata()?;
    if !regular_file(&meta) {
        return Err(io::Error::other("expected a regular database file"));
    }
    Ok(meta.len())
}

impl BlobScan {
    fn visit_orphans(
        &self,
        dir: &Path,
        mut visit: impl FnMut(&Path, &fs::Metadata) -> Result<()>,
    ) -> Result<()> {
        for hash in self.candidates.difference(&self.pending) {
            let path = dir.join(hash.to_hex().as_str());
            let meta = match path.symlink_metadata() {
                Ok(meta) => meta,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            if regular_file(&meta) {
                visit(&path, &meta)?;
            }
        }
        Ok(())
    }
}
