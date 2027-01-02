//! Exercise the binary against an isolated store without starting a daemon.
use flint_daemon::storage::{
    Artifact, ArtifactKind, AskOutcome, History, HistoryError, SnapshotFile, SnapshotRecord,
    StoredBytes, StoredText,
};
use flint_protocol::{Confidence, ModelRole, Usage};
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

fn published(root: &Path, text: &StoredText) -> PathBuf {
    let StoredText::External { hash, .. } = text else {
        panic!("expected external text")
    };
    root.join("blobs").join(hash.to_hex().as_str())
}

fn age(path: &Path, minutes: u64) -> io::Result<()> {
    fs::File::options()
        .write(true)
        .open(path)?
        .set_modified(SystemTime::now() - Duration::from_secs(minutes * 60))
}

#[test]
fn offline_store_does_not_need_a_short_socket_path() -> Test {
    let parent = tempfile::tempdir()?;
    let home = parent.path().join("subdirectory".repeat(9));
    let root = store(&home);
    History::open(&root)?;
    assert_eq!(report(&home, &["check", "--json"])["ok"], true);
    assert_eq!(report(&home, &["gc", "--json"])["dry_run"], true);
    Ok(())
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
    let file = root.join("blobs").join("a".repeat(64));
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

fn with_turn(root: &Path) -> Result<History, HistoryError> {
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
    let referenced = published(&root, &body);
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
    age(&referenced, 60)?;
    let pending = "b".repeat(5000);
    let staged = published(&root, &db.blobs().put_text([Ok(&pending)])?);
    age(&staged, 60)?;
    let old = root.join("blobs").join("c".repeat(64));
    let recent = root.join("blobs").join("d".repeat(64));
    fs::write(&old, b"old")?;
    age(&old, 15)?;
    fs::write(&recent, b"recent")?;
    age(&recent, 5)?;
    let wal = root.join("history.sqlite3-wal");
    let database = root.join("history.sqlite3");
    let db_before = fs::read(&database)?;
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
    assert_eq!(fs::read(database)?, db_before);
    assert_eq!(fs::read(&old)?, b"old");
    let applied = report(home, &["gc", "--apply", "--json"]);
    assert_eq!(
        applied,
        json!({
            "ok": true, "dry_run": false, "grace_minutes": 10,
            "eligible_files": 1, "eligible_bytes": 3, "removed_files": 1, "bytes_freed": 3,
            "wal_checkpoint": "ok",
        })
    );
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
fn old_message_and_snapshot_references_survive_apply() -> Test {
    let home = tempfile::tempdir()?;
    let root = store(home.path());
    let mut db = History::open(&root)?;
    let data = vec![42; 5000];
    let content = db.blobs().put_reader(data.as_slice())?;
    let StoredBytes::External { hash, .. } = &content else {
        panic!("expected external snapshot")
    };
    let snapshot = root.join("blobs").join(hash.to_hex().as_str());
    let id = "a".repeat(64);
    let message = root.join("blobs").join(&id);
    fs::write(&message, b"message")?;
    let batch = db.begin()?;
    batch.add_turn("s", 1, "question", &format!("blob:{id}"))?;
    batch.add_snapshot(&SnapshotRecord {
        snapshot_id: "snap".into(),
        session_id: "s".into(),
        task_id: "task".into(),
        turn_id: "turn".into(),
        operation_fingerprint: [1; 32],
        created_at_ms: 1,
        files: vec![SnapshotFile {
            path: root.join("file").to_string_lossy().into_owned(),
            existed: true,
            read_only: false,
            content,
        }],
    })?;
    batch.commit()?;
    let orphan = root.join("blobs").join("b".repeat(64));
    fs::write(&orphan, b"orphan")?;
    for file in [&message, &snapshot, &orphan] {
        age(file, 60)?;
    }
    assert_eq!(
        report(home.path(), &["check", "--json"])["referenced_blobs"],
        2
    );
    assert_eq!(
        report(home.path(), &["gc", "--apply", "--json"])["removed_files"],
        1
    );
    assert!(!orphan.exists());
    assert_eq!(fs::read(snapshot)?, data);
    assert_eq!(fs::read(message)?, b"message");
    Ok(())
}

#[test]
fn apply_does_not_run_startup_recovery_before_the_grace_check() -> Test {
    let home = tempfile::tempdir()?;
    let root = store(home.path());
    let db = History::open(&root)?;
    let text = "pending".repeat(1024);
    let pending = published(&root, &db.blobs().put_text([Ok(&text)])?);
    drop(db); // The marker survives, but no writer holds its lease.
    for args in [
        &["gc", "--json"][..],
        &["gc", "--apply", "--json", "--grace-minutes", "30"],
    ] {
        let gc = report(home.path(), args);
        assert_eq!(gc["eligible_files"], 0);
        assert_eq!(gc["removed_files"], 0);
        assert_eq!(fs::read_to_string(&pending)?, text);
        assert_eq!(fs::read_dir(root.join("blobs"))?.count(), 2);
    }
    Ok(())
}

#[test]
fn locked_writer_allows_reports_but_blocks_deletion() -> Test {
    let home = tempfile::tempdir()?;
    let root = store(home.path());
    let mut db = with_turn(&root)?;
    let old = root.join("blobs").join("e".repeat(64));
    fs::write(&old, b"keep")?;
    age(&old, 30)?;
    let _writer = db.begin()?;
    assert_eq!(
        report(home.path(), &["check", "--json"])["session_count"],
        1
    );
    assert_eq!(report(home.path(), &["gc", "--json"])["eligible_files"], 1);
    let error = run(home.path(), &["gc", "--apply"], 1);
    assert!(error.contains("占用") && error.contains("重试"), "{error}");
    assert_eq!(fs::read(old)?, b"keep");
    Ok(())
}

#[test]
fn busy_publication_lock_stops_apply_without_blocking_reports() -> Test {
    let home = tempfile::tempdir()?;
    let root = store(home.path());
    let _db = History::open(&root)?;
    let file = root.join("blobs").join("f".repeat(64));
    fs::write(&file, b"keep")?;
    age(&file, 30)?;
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(root.join("history.sqlite3-blobs.lock"))?;
    lock.lock()?;
    assert_eq!(report(home.path(), &["check", "--json"])["orphan_blobs"], 1);
    assert_eq!(report(home.path(), &["gc", "--json"])["eligible_files"], 1);
    let error = run(home.path(), &["gc", "--apply"], 1);
    assert!(error.contains("占用") && error.contains("重试"), "{error}");
    assert_eq!(fs::read(file)?, b"keep");
    Ok(())
}

#[test]
fn minimum_grace_preserves_new_and_future_files() -> Test {
    let home = tempfile::tempdir()?;
    let root = store(home.path());
    History::open(&root)?;
    let recent = root.join("blobs").join("1".repeat(64));
    let future = root.join("blobs").join("2".repeat(64));
    fs::write(&recent, b"recent")?;
    fs::write(&future, b"future")?;
    fs::File::options()
        .write(true)
        .open(&future)?
        .set_modified(SystemTime::now() + Duration::from_secs(60))?;
    let gc = report(
        home.path(),
        &["gc", "--apply", "--grace-minutes", "1", "--json"],
    );
    assert_eq!(gc["grace_minutes"], 1);
    assert_eq!(gc["removed_files"], 0);
    assert_eq!(fs::read(recent)?, b"recent");
    assert_eq!(fs::read(future)?, b"future");
    Ok(())
}

#[cfg(any(unix, windows))]
fn link_dir(target: &Path, link: &Path) -> Test {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link)?;
    #[cfg(windows)]
    {
        let result = Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()?;
        assert!(result.status.success());
    }
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn refuses_redirected_ancestors_and_blob_directories() -> Test {
    let home = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let root = store(home.path());
    let other = store(outside.path());
    History::open(&root)?;
    History::open(&other)?;
    let old = other.join("blobs").join("d".repeat(64));
    fs::write(&old, b"untouched")?;
    age(&old, 30)?;
    let linked_home = home.path().join("redirect");
    link_dir(outside.path(), &linked_home)?;
    let blobs = root.join("blobs");
    fs::remove_dir(&blobs)?;
    link_dir(&other.join("blobs"), &blobs)?;
    for path in [linked_home.as_path(), home.path()] {
        run(path, &["check"], 1);
        run(path, &["gc", "--json"], 1);
        run(path, &["gc", "--apply"], 1);
        assert_eq!(fs::read(&old)?, b"untouched");
    }
    Ok(())
}

#[test]
fn busy_checkpoint_reports_completed_deletions_and_fails() -> Test {
    let home = tempfile::tempdir()?;
    let root = store(home.path());
    let db = with_turn(&root)?;
    let old = root.join("blobs").join("a".repeat(64));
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
    let old = root.join("blobs").join("b".repeat(64));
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
        &["gc", "--apply", "--grace-minutes", "NaN"],
        &["gc", "--apply", "--grace-minutes", "+1"],
        &["gc", "--apply", "--grace-minutes", "01"],
        &["gc", "--apply", "--grace-minutes", "1e2"],
        &["gc", "--grace-minutes", "1.5"],
        &["gc", "--grace-minutes", "4294967296"],
        &["gc", "--apply", "--unknown"],
    ] {
        assert!(run(home.path(), args, 2).contains("storage"));
    }
    assert!(!store(home.path()).exists());
    Ok(())
}
