//! Reopen SQLite read-only. Hash logical records, never SQLite page numbers or file paths.
use crate::{DB, MANIFEST, Result, SESSION, TOOL_BYTES, TURNS, VERSION};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::Read,
    path::Path,
};

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    version: String,
    seed: u64,
    turns: u32,
    code_blocks: u32,
    diff_files: usize,
    diff_bytes: u64,
    tool_bytes: u64,
    digest: String,
}

pub fn check(root: &Path) -> Result<Manifest> {
    let expected: Manifest = serde_json::from_reader(File::open(root.join(MANIFEST))?)?;
    let actual = inspect(root, expected.seed)?;
    if expected != actual {
        return Err("manifest does not match database contents".into());
    }
    Ok(actual)
}

fn feed(hash: &mut blake3::Hasher, field: &str) {
    hash.update(&(field.len() as u64).to_le_bytes());
    hash.update(field.as_bytes());
}

pub fn inspect(root: &Path, seed: u64) -> Result<Manifest> {
    let db = Connection::open_with_flags(root.join(DB), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let integrity: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    let mode: String = db.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
    let version: u32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if integrity != "ok"
        || mode != "wal"
        || !(1..=11).contains(&version)
        || db.prepare("PRAGMA foreign_key_check")?.exists([])?
    {
        return Err("unexpected schema, journal mode or SQLite integrity failure".into());
    }
    let mut digest = blake3::Hasher::new();
    feed(&mut digest, VERSION);
    digest.update(&seed.to_le_bytes());
    let mut turns = 0_u32;
    let mut code_blocks = 0;
    let mut query=db.prepare("SELECT session_id, turn_no, user_text, assistant_text FROM turns ORDER BY session_id, turn_no")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        turns += 1;
        let user: String = row.get(2)?;
        let reply: String = row.get(3)?;
        if row.get::<_, String>(0)? != SESSION
            || row.get::<_, u32>(1)? != turns
            || user.is_empty()
            || reply.is_empty()
        {
            return Err(format!("invalid turn {turns}").into());
        }
        let fences: Vec<_> = reply.lines().filter(|l| l.starts_with("```")).collect();
        match fences.as_slice() {
            ["```rust", "```"] if turns.is_multiple_of(4) => code_blocks += 1,
            [] if !turns.is_multiple_of(4) => (),
            _ => return Err(format!("unexpected code fences in turn {turns}").into()),
        }
        feed(&mut digest, &user);
        feed(&mut digest, &reply);
    }
    let mut diffs = BTreeSet::new();
    let mut diff_bytes = 0;
    let mut tool_bytes = 0;
    let mut query=db.prepare("SELECT turn_no,call_id,kind,byte_len,blob_hash,preview,inline_text FROM artifacts ORDER BY session_id,turn_no,call_id")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let turn: u32 = row.get(0)?;
        let call: String = row.get(1)?;
        let kind: String = row.get(2)?;
        let len = u64::try_from(row.get::<_, i64>(3)?)?;
        let hash: String = row.get(4)?;
        let preview: String = row.get(5)?;
        if !matches!(row.get_ref(6)?, rusqlite::types::ValueRef::Null)
            || call != format!("{kind}-{turn}")
        {
            return Err("unexpected artifact metadata or inline body".into());
        }
        let first = check_blob(&root.join("blobs"), &hash, len, &preview)?;
        match kind.as_str() {
            "tool" if tool_bytes == 0 && turn == TURNS - 1 && first.contains(" INFO ") => {
                tool_bytes = len
            }
            "diff"
                if turn.is_multiple_of(40)
                    && len >= 256_000
                    && first == format!("--- a/src/模块_{:02}.rs", turn / 40)
                    && diffs.insert(first) =>
            {
                diff_bytes += len
            }
            _ => return Err(format!("bad artifact {call}").into()),
        }
        feed(&mut digest, &call);
        feed(&mut digest, &hash);
    }
    let manifest = Manifest {
        version: VERSION.to_owned(),
        seed,
        turns,
        code_blocks,
        diff_files: diffs.len(),
        diff_bytes,
        tool_bytes,
        digest: digest.finalize().to_hex().to_string(),
    };
    if turns != TURNS || code_blocks != 500 || manifest.diff_files != 50 || tool_bytes != TOOL_BYTES
    {
        return Err(format!("incorrect HeavyDB-v1 counts: {manifest:?}").into());
    }
    Ok(manifest)
}

fn check_blob(dir: &Path, hash: &str, len: u64, preview: &str) -> Result<String> {
    let expected = blake3::Hash::from_hex(hash)?;
    let path = dir.join(hash);
    let metadata = fs::symlink_metadata(&path)?;
    if !metadata.is_file() || metadata.len() != len {
        return Err(format!("invalid Blob size: {hash}").into());
    }
    let mut file = File::open(path)?;
    let mut prefix = [0; 4096];
    file.read_exact(&mut prefix)?;
    let mut actual = blake3::Hasher::new();
    actual.update(&prefix);
    actual.update_reader(file)?;
    if actual.finalize() != expected {
        return Err(format!("Blob hash mismatch: {hash}").into());
    }
    let text = std::str::from_utf8(&prefix)?;
    if text.split_inclusive('\n').take(20).collect::<String>() != preview {
        return Err(format!("preview mismatch: {hash}").into());
    }
    Ok(text.lines().next().ok_or("empty artifact")?.to_owned())
}
