//! Explicit maintenance only. Opening a report reader never schedules a sweep.
use super::{History, HistoryError, Result, checked_version};
use crate::blob::{marker_hash_from_name, regular_file};
use blake3::Hash;
use rusqlite::{Connection, Transaction, TransactionBehavior};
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
    /// Distinct hashes, including references shared by multiple sessions.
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
        let references = referenced_hashes(&tx, version)?;
        let dir = self.blobs.directory()?;
        let mut orphan_blobs = 0;
        visit_orphans(dir, &references, |_, _| {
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
            referenced_blobs: references.len() as u64,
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
        let tx = if dry_run {
            self.db.unchecked_transaction()?
        } else {
            self.require_writable()?;
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?
        };
        let version = check_database(&tx)?;
        let references = referenced_hashes(&tx, version)?;
        let _lock = if dry_run {
            None
        } else {
            Some(self.blobs.lock_publications()?)
        };
        let now = SystemTime::now();
        let mut report = BlobPruneReport {
            dry_run,
            ..BlobPruneReport::default()
        };
        visit_orphans(self.blobs.directory()?, &references, |path, meta| {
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
                fs::remove_file(path)?;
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
// publication or queued deletion actually needs an ownership decision.
pub(super) fn owner_lookup(tx: &Transaction<'_>) -> impl FnMut(Hash) -> Result<bool> {
    let mut cache = None;
    move |hash| {
        let owners = match &cache {
            Some(owners) => owners,
            None => cache.insert(referenced_hashes(tx, check_database(tx)?)?),
        };
        Ok(owners.contains(&hash))
    }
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
    // Summary text and in-progress drafts can quote a Blob ID inline.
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

fn file_size(path: &Path) -> io::Result<u64> {
    let meta = path.symlink_metadata()?;
    if !regular_file(&meta) {
        return Err(io::Error::other("expected a regular database file"));
    }
    Ok(meta.len())
}

fn visit_orphans(
    dir: &Path,
    references: &HashSet<Hash>,
    mut visit: impl FnMut(&Path, &fs::Metadata) -> Result<()>,
) -> Result<()> {
    // A marker can sort after its Blob. Never rely on directory iteration order.
    let mut pending = HashSet::new();
    for entry in fs::read_dir(dir)? {
        if let Some(hash) = entry?.file_name().to_str().and_then(marker_hash_from_name) {
            pending.insert(hash);
        }
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Ok(hash) = Hash::from_hex(name) else {
            continue;
        };
        if name != hash.to_hex().as_str() || references.contains(&hash) || pending.contains(&hash) {
            continue;
        }
        let path = entry.path();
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
