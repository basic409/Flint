//! Exercise the binary against an isolated store without starting a daemon.
use flint_protocol::{Confidence, ModelRole, Usage};
use flint_storage::{Artifact, ArtifactKind, AskOutcome, History};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime},
};

type Test = Result<(), Box<dyn std::error::Error>>;

fn store(home: &Path) -> PathBuf {
    home.join(if cfg!(windows) { "Flint" } else { ".flint" })
}

fn storage(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_flint"));
    command
        .env("LOCALAPPDATA", home)
        .env("HOME", home)
        .current_dir(home)
        .arg("storage");
    command
}

fn run(home: &Path, args: &[&str], code: i32) -> String {
    let output = storage(home).args(args).output().expect("storage process");
    let stdout = String::from_utf8(output.stdout).expect("stdout");
    let stderr = String::from_utf8(output.stderr).expect("stderr");
    assert_eq!(
        output.status.code(),
        Some(code),
        "{args:?} {stdout} {stderr}"
    );
    if code == 0 {
        assert!(stderr.is_empty(), "{stderr}");
        stdout
    } else {
        assert!(stdout.is_empty() && !stderr.is_empty(), "{args:?} {stdout}");
        stderr
    }
}

fn report(home: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&run(home, args, 0)).expect("one JSON report")
}

fn blob(root: &Path, bytes: &[u8]) -> PathBuf {
    root.join("blobs")
        .join(blake3::hash(bytes).to_hex().as_str())
}

fn age(path: &Path, minutes: u64) -> io::Result<()> {
    fs::File::options()
        .write(true)
        .open(path)?
        .set_modified(SystemTime::now() - Duration::from_secs(minutes * 60))
}

#[test]
fn closed_store_stays_closed_during_check_and_preview() -> Test {
    let home = tempfile::tempdir()?;
    let home = home.path();
    let root = store(home);
    History::open(&root)?.checkpoint_wal()?;
    let database = root.join("history.sqlite3");
    let before = fs::read(&database)?;
    let lock = root.join("history.sqlite3-blobs.lock");
    fs::remove_file(&lock)?;
    let file = blob(&root, b"orphan");
    fs::write(&file, b"orphan")?;
    age(&file, 15)?;
    let text = run(home, &["check"], 0);
    assert!(text.contains("quick_check") && text.contains("foreign_key_check"));
    assert!(text.contains("WAL 0") && text.contains("孤儿 Blob 1"));
    assert!(run(home, &["gc"], 0).contains("预计释放 6 字节"));
    let preview = report(home, &["gc", "--json", "--grace-minutes", "30"]);
    assert_eq!(preview["eligible_files"], 0);
    assert_eq!(preview["grace_minutes"], 30);
    assert_eq!(fs::read(database)?, before);
    assert_eq!(fs::read(file)?, b"orphan");
    assert!(!root.join("history.sqlite3-wal").exists());
    assert!(!root.join("history.sqlite3-shm").exists());
    assert!(!lock.exists());
    Ok(())
}

fn with_turn(root: &Path) -> Result<History, flint_storage::HistoryError> {
    let mut db = History::open(root)?;
    let usage = Usage {
        request_id: "request".into(),
        provider: "fixture".into(),
        model: "model".into(),
        role: ModelRole::Planner,
        confidence: Confidence::Unknown,
        input_tokens: None,
        output_tokens: None,
        reasoning_tokens: None,
        cache_read_tokens: None,
        cache_write_tokens: None,
        uncached_tokens: None,
        context_used: None,
        context_limit: None,
        cost: None,
    };
    db.start_streamed_ask("s", "task", "turn", "question", &usage, 1)?
        .finish(AskOutcome::Answered("answer"), 2)?;
    Ok(db)
}

#[test]
fn live_wal_is_read_only_until_apply_and_protected_blobs_survive() -> Test {
    let home = tempfile::tempdir()?;
    let home = home.path();
    let root = store(home);
    let mut db = with_turn(&root)?;
    let content = "a".repeat(5000);
    let body = db.blobs().put_text([Ok(&content)])?;
    let batch = db.begin()?;
    batch.add_artifact(
        "s",
        1,
        &Artifact {
            kind: ArtifactKind::Tool,
            call_id: "tool".into(),
            body,
        },
    )?;
    batch.commit()?;
    let referenced = blob(&root, content.as_bytes());
    age(&referenced, 60)?;
    let pending = "b".repeat(5000);
    db.blobs().put_text([Ok(&pending)])?;
    let staged = blob(&root, pending.as_bytes());
    age(&staged, 60)?;
    let old = blob(&root, b"old");
    let recent = blob(&root, b"recent");
    fs::write(&old, b"old")?;
    age(&old, 15)?;
    fs::write(&recent, b"recent")?;
    age(&recent, 5)?;
    let wal = root.join("history.sqlite3-wal");
    let before = fs::read(&wal)?;
    assert!(!before.is_empty());
    let check = report(home, &["check", "--json"]);
    assert_eq!(
        check,
        json!({
            "ok": true, "quick_check": "ok", "foreign_key_check": "ok",
            "database_bytes": fs::metadata(root.join("history.sqlite3"))?.len(),
            "wal_bytes": before.len(), "session_count": 1, "event_count": db.event_head("s")?,
            "referenced_blobs": 1, "orphan_blobs": 2,
        })
    );
    assert_eq!(
        report(home, &["gc", "--json"]),
        json!({
            "ok": true, "dry_run": true, "grace_minutes": 10,
            "eligible_files": 1, "eligible_bytes": 3, "removed_files": 0, "bytes_freed": 0,
            "wal_checkpoint": "skipped",
        })
    );
    assert_eq!(fs::read(&wal)?, before);
    assert_eq!(fs::read(&old)?, b"old");
    let applied = report(home, &["gc", "--apply", "--json"]);
    assert_eq!(applied["dry_run"], false);
    assert_eq!(applied["removed_files"], 1);
    assert_eq!(applied["bytes_freed"], 3);
    assert_eq!(applied["wal_checkpoint"], "ok");
    assert_eq!(fs::metadata(wal)?.len(), 0);
    assert!(!old.exists());
    assert_eq!(fs::read(&recent)?, b"recent");
    let text = run(home, &["gc", "--grace-minutes", "2", "--apply"], 0);
    assert!(text.contains("释放 6 字节"));
    assert!(!recent.exists());
    assert_eq!(fs::read_to_string(referenced)?, content);
    assert_eq!(fs::read_to_string(staged)?, pending);
    Ok(())
}

#[test]
fn busy_checkpoint_reports_completed_deletions_and_fails() -> Test {
    let home = tempfile::tempdir()?;
    let root = store(home.path());
    let db = with_turn(&root)?;
    let old = blob(&root, b"old");
    fs::write(&old, b"old")?;
    age(&old, 15)?;
    // Keep a read snapshot pinned until the subprocess returns.
    let mut result = None;
    db.usage_statistics_with(None, |_| {
        result = Some(
            storage(home.path())
                .args(["gc", "--apply", "--json"])
                .output()?,
        );
        Ok(())
    })?;
    let result = result.expect("one usage snapshot");
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8(result.stderr)?.contains("WAL"));
    let gc: Value = serde_json::from_slice(&result.stdout)?;
    assert_eq!(gc["ok"], false);
    assert_eq!(gc["wal_checkpoint"], "failed");
    assert_eq!(gc["removed_files"], 1);
    assert_eq!(gc["bytes_freed"], 3);
    assert!(!old.exists());
    Ok(())
}

#[test]
fn refuses_missing_incomplete_and_corrupt_stores_without_deleting_blobs() -> Test {
    let home = tempfile::tempdir()?;
    let home = home.path();
    let root = store(home);
    let rejected = || {
        run(home, &["check", "--json"], 1);
        run(home, &["gc"], 1);
        run(home, &["gc", "--apply"], 1);
    };
    rejected();
    assert!(!root.exists());
    History::open(&root)?.checkpoint_wal()?;
    let old = blob(&root, b"keep");
    fs::write(&old, b"keep")?;
    age(&old, 30)?;
    let wal = root.join("history.sqlite3-wal");
    fs::write(&wal, b"incomplete")?;
    rejected();
    assert_eq!(fs::read(&wal)?, b"incomplete");
    fs::remove_file(wal)?;
    let database = root.join("history.sqlite3");
    fs::write(&database, b"damaged database")?;
    rejected();
    assert_eq!(fs::read(database)?, b"damaged database");
    assert_eq!(fs::read(old)?, b"keep");
    Ok(())
}

#[test]
fn rejects_invalid_or_repeated_flags_before_opening_storage() -> Test {
    let home = tempfile::tempdir()?;
    for args in [
        &[][..],
        &["check", "--apply"],
        &["check", "--json", "--json"],
        &["gc", "--apply", "--apply"],
        &["gc", "--json", "--json"],
        &["gc", "--grace-minutes"],
        &["gc", "--grace-minutes", "1", "--grace-minutes", "2"],
        &["gc", "--apply", "--grace-minutes", "0"],
        &["gc", "--grace-minutes", "-1"],
        &["gc", "--grace-minutes", "1.5"],
        &["gc", "--grace-minutes", "4294967296"],
        &["gc", "--apply", "--unknown"],
    ] {
        assert!(run(home.path(), args, 2).contains("storage"));
    }
    assert!(!store(home.path()).exists());
    Ok(())
}
