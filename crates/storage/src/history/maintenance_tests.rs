use crate::{
    Artifact, ArtifactKind, BlobPruneReport, DEFAULT_BLOB_GRACE_PERIOD, History, HistoryError,
    SnapshotFile, SnapshotRecord, StoredText,
};
use rusqlite::Connection;
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

type Test = Result<(), Box<dyn std::error::Error>>;

fn file_path(root: &Path, bytes: &[u8]) -> PathBuf {
    root.join("blobs")
        .join(blake3::hash(bytes).to_hex().as_str())
}

fn age(path: &Path) -> io::Result<()> {
    fs::File::options()
        .write(true)
        .open(path)?
        .set_modified(SystemTime::now() - DEFAULT_BLOB_GRACE_PERIOD - Duration::from_secs(60))
}

fn orphan(root: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let path = file_path(root, bytes);
    fs::write(&path, bytes)?;
    age(&path)?;
    Ok(path)
}

#[test]
fn dry_run_is_read_only_and_only_old_canonical_files_are_reclaimed() -> Test {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let history = History::open(root)?;
    let first = orphan(root, b"first")?;
    let second = orphan(root, b"two")?;
    let recent = file_path(root, b"recent");
    fs::write(&recent, b"recent")?;
    let future = orphan(root, b"future")?;
    fs::File::options()
        .write(true)
        .open(&future)?
        .set_modified(SystemTime::now() + Duration::from_secs(3600))?;
    let dir = root.join("blobs");
    let nested = file_path(root, b"directory");
    fs::create_dir(&nested)?;
    let nested_file = nested.join(blake3::hash(b"inside").to_hex().as_str());
    let upper = dir.join(blake3::hash(b"upper").to_hex().to_ascii_uppercase());
    let ignored = [
        nested_file,
        upper,
        dir.join("notes"),
        dir.join("x".repeat(64)),
    ];
    for path in &ignored {
        fs::write(path, b"ignored")?;
        age(path)?;
    }
    let reader = History::read_only(root)?;
    let before = reader.verify_integrity()?;
    assert_eq!(before.orphan_blobs, 4);
    assert_eq!(before.referenced_blobs, 0);
    assert_eq!(before.session_count, 0);
    assert_eq!(before.event_count, 0);
    assert_eq!(
        before.database_bytes,
        fs::metadata(root.join("history.sqlite3"))?.len()
    );
    assert_eq!(
        before.wal_bytes,
        fs::metadata(root.join("history.sqlite3-wal"))?.len()
    );
    let preview = reader.prune_orphan_blobs(true)?;
    assert_eq!(
        preview,
        BlobPruneReport {
            dry_run: true,
            eligible_files: 2,
            eligible_bytes: 8,
            removed_files: 0,
            bytes_freed: 0,
        }
    );
    assert!(reader.prune_orphan_blobs(false).is_err());
    assert!(reader.checkpoint_wal().is_err());
    assert_eq!(reader.verify_integrity()?, before);
    assert_eq!(fs::read(&first)?, b"first");
    assert_eq!(fs::read(&second)?, b"two");

    assert_eq!(
        history.prune_orphan_blobs(false)?,
        BlobPruneReport {
            dry_run: false,
            removed_files: 2,
            bytes_freed: 8,
            ..preview
        }
    );
    assert!(!first.exists() && !second.exists());
    assert_eq!(reader.verify_integrity()?.orphan_blobs, 2);
    assert_eq!(history.prune_orphan_blobs(false)?.removed_files, 0);
    assert!(recent.exists() && future.exists());
    for path in ignored {
        assert_eq!(fs::read(path)?, b"ignored");
    }
    Ok(())
}

#[test]
fn pending_reuse_of_old_content_is_protected_before_and_after_commit() -> Test {
    let root = tempfile::tempdir()?;
    let mut writer = History::open(root.path())?;
    let sweeper = History::open(root.path())?;
    let text = "p".repeat(5000);
    let path = orphan(root.path(), text.as_bytes())?;
    let body = writer.blobs().put_text([Ok(&text)])?;
    // A second publisher crashes after deduplication. Its abandoned lease
    // must not cause recovery to reclaim the first publisher's data.
    crate::BlobStore::open(root.path().join("blobs"))?.put_text([Ok(&text)])?;
    drop(History::open(root.path())?);
    let StoredText::External { hash, .. } = body else {
        panic!("expected Blob")
    };
    assert_eq!(
        sweeper
            .prune_orphan_blobs_with_grace(false, Duration::ZERO)?
            .removed_files,
        0
    );
    assert!(path.exists());
    let batch = writer.begin()?;
    batch.add_turn("fork", 1, "q", "a")?;
    batch.add_artifact(
        "fork",
        1,
        &Artifact {
            kind: ArtifactKind::Tool,
            call_id: "tool".into(),
            body,
        },
    )?;
    batch.commit()?;
    assert_eq!(sweeper.prune_orphan_blobs(false)?.removed_files, 0);
    assert_eq!(sweeper.verify_integrity()?.referenced_blobs, 1);
    sweeper.blobs().open_verified(hash)?;
    Ok(())
}

#[test]
fn rolling_back_one_publication_does_not_release_a_staged_fork() -> Test {
    let root = tempfile::tempdir()?;
    let mut writer = History::open(root.path())?;
    let text = "p".repeat(5000);
    let first = writer.blobs().put_text([Ok(&text)])?;
    let second = writer.blobs().put_text([Ok(&text)])?;
    let path = file_path(root.path(), text.as_bytes());
    age(&path)?;
    let stage = |batch: &crate::WriteBatch<'_>, body| -> Test {
        batch.add_turn("fork", 1, "q", "a")?;
        batch.add_artifact(
            "fork",
            1,
            &Artifact {
                kind: ArtifactKind::Tool,
                call_id: "tool".into(),
                body,
            },
        )?;
        Ok(())
    };
    let batch = writer.begin()?;
    stage(&batch, first)?;
    drop(batch);
    let sweeper = History::open(root.path())?;
    assert_eq!(sweeper.prune_orphan_blobs(false)?.removed_files, 0);
    assert!(path.exists());
    let batch = writer.begin()?;
    stage(&batch, second)?;
    batch.commit()?;
    assert_eq!(fs::read_dir(root.path().join("blobs"))?.count(), 1);
    sweeper
        .blobs()
        .open_verified(blake3::hash(text.as_bytes()))?;
    Ok(())
}

#[test]
fn quoted_and_extension_references_survive_every_deletion_path() -> Test {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let mut history = History::open(root)?;
    history.init_desktop()?;
    history.enable_code_tasks()?;
    history.add_workspace("workspace", "root")?;
    let data = [
        "user",
        "answer",
        "tool",
        "event",
        "memory",
        "fork",
        "attachment",
    ];
    for value in data {
        orphan(root, value.as_bytes())?;
    }
    let [user, answer, tool, event, memory, fork, attachment] =
        data.map(|s| blake3::hash(s.as_bytes()).to_hex().to_string());
    let batch = history.begin()?;
    batch.add_turn("fork", 1, &format!("blob:{user}"), &answer)?;
    batch.add_artifact(
        "fork",
        1,
        &Artifact {
            kind: ArtifactKind::Tool,
            call_id: "call".into(),
            body: StoredText::Inline(format!("output [{tool}]").try_into()?),
        },
    )?;
    batch.commit()?;
    let db = &history.db;
    // JSON escapes and nested fields must not hide an ID from the collector.
    let payload = format!(
        r#"{{"type":"ToolCompleted","output":"blob:\u00{:02x}{}"}}"#,
        event.as_bytes()[0],
        &event[1..]
    );
    db.execute(
        "INSERT INTO session_events VALUES ('fork',1,1,1,?1)",
        [payload],
    )?;
    db.execute(
        "INSERT INTO workspace_memories VALUES (1,1,'memo','workflow',?1,0,1,1)",
        [format!("see blob:{memory}")],
    )?;
    // Desktop extensions don't necessarily bump SQLite's user_version.
    db.execute_batch(
        "CREATE TABLE session_forks(parent_blob_hash TEXT);
         CREATE TABLE attachments(digest BLOB);",
    )?;
    db.execute("INSERT INTO session_forks VALUES (?1)", [fork])?;
    db.execute(
        "INSERT INTO attachments VALUES (?1)",
        [blake3::Hash::from_hex(&attachment)?.as_bytes()],
    )?;
    db.execute("INSERT INTO desktop_blob_gc VALUES (?1)", [memory])?;
    history.collect_session_blobs()?;
    History::open(root)?.blobs().put_image(b"tool")?;
    drop(History::open(root)?);
    let stale = orphan(root, b"obsolete")?;
    let report = History::report_reader(root)?.verify_integrity()?;
    assert_eq!(report.referenced_blobs, data.len() as u64);
    assert_eq!(report.orphan_blobs, 1);
    assert_eq!(history.prune_orphan_blobs(false)?.removed_files, 1);
    assert!(!stale.exists());
    for value in data {
        history
            .blobs()
            .open_verified(blake3::hash(value.as_bytes()))?;
    }
    Ok(())
}

#[test]
fn journal_summaries_images_and_shared_snapshots_keep_independent_references() -> Test {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let mut history = History::open(root)?;
    history.init_desktop()?;
    history.enable_code_tasks()?;
    history.create_chat()?;
    history.create_chat()?;
    let shared = "s".repeat(5000);
    let body = history.blobs().put_text([Ok(&shared)])?;
    let content = history.blobs().put_reader(shared.as_bytes())?;
    let batch = history.begin()?;
    batch.add_turn("chat-1", 1, "q", "a")?;
    batch.add_turn("fork", 1, "q", "a")?;
    batch.add_artifact(
        "chat-1",
        1,
        &Artifact {
            kind: ArtifactKind::Tool,
            call_id: "call".into(),
            body,
        },
    )?;
    batch.add_snapshot(&SnapshotRecord {
        snapshot_id: "snapshot".into(),
        session_id: "fork".into(),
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
    age(&file_path(root, shared.as_bytes()))?;
    let db = &history.db;
    let keep = [b"event", b"image", b"draft", b"final"];
    for bytes in keep {
        orphan(root, bytes)?;
    }
    let [event, image, draft, summary] = keep.map(|b| blake3::hash(b).to_hex().to_string());
    super::super::events::append(
        db,
        "fork",
        1,
        &flint_protocol::Payload::BlobRef {
            call_id: "tool".into(),
            blob: flint_protocol::BlobRef {
                hash: event,
                bytes: flint_protocol::WireU64(5),
                media_type: "text/plain".into(),
                preview: String::new().try_into()?,
            },
        },
    )?;
    db.execute(
        "INSERT INTO desktop_images VALUES ('fork',1,0,?1,5,'image/png')",
        [image],
    )?;
    db.execute_batch(
        "INSERT INTO usage_snapshots
        (request_id,session_id,task_id,turn_no,snapshot_json) VALUES ('request','fork','t',1,'{}')",
    )?;
    let missing = blake3::hash(b"missing summary reference").to_hex();
    db.execute(
        "INSERT INTO desktop_summaries VALUES ('fork',1,'request',?1)",
        [format!("blob:{summary} blob:{missing}")],
    )?;
    db.execute(
        "INSERT INTO desktop_summary_parts VALUES ('fork',1,1,'request',?1)",
        [draft],
    )?;
    let stale = orphan(root, b"stale")?;
    // A queued desktop deletion and crash recovery must also respect references
    // that live only in the event journal or in summary text.
    db.execute("INSERT INTO desktop_blob_gc VALUES (?1)", [summary])?;
    history.collect_session_blobs()?;
    History::open(root)?.blobs().put_image(b"event")?;
    drop(History::open(root)?);
    let report = History::report_reader(root)?.verify_integrity()?;
    assert_eq!(report.session_count, 3);
    assert_eq!(report.event_count, 1);
    assert_eq!(report.referenced_blobs, 6);
    assert_eq!(report.orphan_blobs, 1);
    assert_eq!(history.prune_orphan_blobs(false)?.removed_files, 1);
    assert!(!stale.exists());
    for bytes in keep {
        history.blobs().open_verified(blake3::hash(bytes))?;
    }
    history
        .blobs()
        .open_verified(blake3::hash(shared.as_bytes()))?;
    Ok(())
}

#[test]
fn finished_redo_releases_its_publication_without_reopening() -> Test {
    let root = tempfile::tempdir()?;
    let mut history = History::open(root.path())?;
    history.init_desktop()?;
    let batch = history.begin()?;
    batch.add_turn("fork", 1, "q", "a")?;
    batch.commit()?;
    let image = crate::RedoImage {
        path: "file".into(),
        existed: true,
        read_only: false,
        bytes: vec![21; 5000],
    };
    let path = file_path(root.path(), &image.bytes);
    history.record_undo("fork", 1, false)?;
    history.save_redo_images("fork", 1, &[image])?;
    history.complete_undo("fork", 1, &[])?;
    age(&path)?;
    assert_eq!(history.prune_orphan_blobs(false)?.removed_files, 0);
    assert!(path.exists());
    history.finish_redo("fork", 1, &[])?;
    assert_eq!(history.prune_orphan_blobs(false)?.removed_files, 1);
    assert!(!path.exists());
    Ok(())
}

#[test]
fn recovery_and_queued_deletion_ignore_noncanonical_names() -> Test {
    let root = tempfile::tempdir()?;
    let history = History::open(root.path())?;
    history.init_desktop()?;
    let dir = root.path().join("blobs");
    let hash = blake3::hash(b"protected").to_hex();
    let upper = dir.join(hash.to_ascii_uppercase());
    fs::write(&upper, b"protected")?;
    age(&upper)?;
    history
        .db
        .execute("INSERT INTO desktop_blob_gc VALUES (?1)", [hash.as_str()])?;
    history.collect_session_blobs()?;
    assert!(upper.exists());
    fs::write(
        dir.join(format!(".pending-{hash}-abandoned")),
        hash.as_bytes(),
    )?;
    drop(History::open(root.path())?);
    assert_eq!(fs::read(upper)?, b"protected");
    Ok(())
}

#[test]
fn length_metadata_outlives_the_last_redo_owner() -> Test {
    let root = tempfile::tempdir()?;
    let mut history = History::open(root.path())?;
    history.init_desktop()?;
    let data = vec![21; 5000];
    let path = orphan(root.path(), &data)?;
    let hash = blake3::hash(&data).to_hex().to_string();
    let batch = history.begin()?;
    batch.add_turn("fork", 1, "q", "a")?;
    batch.commit()?;
    let db = &history.db;
    db.execute("INSERT INTO blobs VALUES (?1,5000)", [&hash])?;
    db.execute(
        "INSERT INTO desktop_redo VALUES ('fork',1,'file',1,0,5000,NULL,?1,NULL)",
        [&hash],
    )?;
    db.execute("INSERT INTO desktop_undo VALUES ('fork',1,1)", [])?;
    assert_eq!(history.prune_orphan_blobs(false)?.removed_files, 0);
    assert!(path.exists());
    db.execute(
        "INSERT INTO blob_refs VALUES (?1,'redo','4:fork:1:4:file')",
        [&hash],
    )?;
    db.execute(
        "INSERT INTO blob_refs VALUES (?1,'other','shared')",
        [&hash],
    )?;
    history.finish_redo("fork", 1, &[])?;
    assert_eq!(history.prune_orphan_blobs(false)?.removed_files, 0);
    db.execute("DELETE FROM blob_refs WHERE owner_kind='other'", [])?;
    assert_eq!(history.verify_integrity()?.orphan_blobs, 1);
    assert_eq!(history.prune_orphan_blobs(false)?.bytes_freed, 5000);
    assert!(!path.exists());
    Ok(())
}

#[test]
fn sweep_cannot_race_an_uncommitted_owner() -> Test {
    let root = tempfile::tempdir()?;
    let history = History::open(root.path())?;
    history.db.busy_timeout(Duration::ZERO)?;
    let writer = History::open(root.path())?;
    let data = vec![42; 5000];
    let path = orphan(root.path(), &data)?;
    let hash = blake3::hash(&data).to_hex().to_string();
    let tx = writer.db.unchecked_transaction()?;
    tx.execute("INSERT INTO turns VALUES('fork',1,'q','a')", [])?;
    // An artifact can own a file even if the secondary catalog is incomplete.
    tx.execute(
        "INSERT INTO artifacts VALUES('fork',1,'call','tool',5000,NULL,?1,'')",
        [hash],
    )?;
    assert_eq!(history.prune_orphan_blobs(true)?.eligible_files, 1);
    assert!(history.prune_orphan_blobs(false).is_err());
    assert!(matches!(
        history.checkpoint_wal(),
        Err(HistoryError::Invalid("WAL checkpoint busy"))
    ));
    assert_eq!(history.verify_integrity()?.referenced_blobs, 0);
    assert!(path.exists());
    tx.commit()?;
    history.checkpoint_wal()?;
    assert_eq!(history.verify_integrity()?.referenced_blobs, 1);
    assert_eq!(history.prune_orphan_blobs(false)?.removed_files, 0);
    assert_eq!(fs::read(path)?, data);
    Ok(())
}

#[test]
fn foreign_key_violation_blocks_deletion() -> Test {
    let root = tempfile::tempdir()?;
    let history = History::open(root.path())?;
    let stale = orphan(root.path(), b"must survive")?;
    Connection::open(root.path().join("history.sqlite3"))?.execute_batch(
        "PRAGMA foreign_keys=OFF; INSERT INTO artifacts VALUES ('absent',1,'c','tool',1,'x',NULL,NULL)",
    )?;
    let reader = History::read_only(root.path())?;
    assert!(matches!(
        reader.verify_integrity(),
        Err(HistoryError::Invalid("SQLite foreign_key_check failed"))
    ));
    assert!(history.prune_orphan_blobs(false).is_err());
    assert!(stale.exists());
    Ok(())
}

#[test]
fn quick_check_detects_corruption_outside_the_catalog_queries() -> Test {
    use std::io::{Seek, SeekFrom, Write};
    let root = tempfile::tempdir()?;
    let history = History::open(root.path())?;
    let page: u32 = history.db.query_row(
        "SELECT rootpage FROM sqlite_schema WHERE name='usage_snapshots'",
        [],
        |r| r.get(0),
    )?;
    let size: u32 = history.db.query_row("PRAGMA page_size", [], |r| r.get(0))?;
    history.checkpoint_wal()?;
    drop(history);
    // Destroy one B-tree page type in the closed fixture, leaving its schema readable.
    let mut file = fs::File::options()
        .write(true)
        .open(root.path().join("history.sqlite3"))?;
    file.seek(SeekFrom::Start(u64::from(page - 1) * u64::from(size)))?;
    file.write_all(&[0])?;
    drop(file);
    let reader = History::read_only(root.path())?;
    assert!(matches!(
        reader.verify_integrity(),
        Err(HistoryError::Invalid("SQLite quick_check failed"))
    ));
    assert!(reader.prune_orphan_blobs(true).is_err());
    Ok(())
}

#[test]
fn checkpoint_busy_preserves_reader_snapshot_and_uncheckpointed_turns() -> Test {
    let root = tempfile::tempdir()?;
    let mut history = History::open(root.path())?;
    history.db.busy_timeout(Duration::ZERO)?;
    let reader = Connection::open(root.path().join("history.sqlite3"))?;
    reader.execute_batch("BEGIN; SELECT * FROM turns")?;
    let batch = history.begin()?;
    batch.add_turn("session", 1, "q", "a")?;
    batch.commit()?;
    assert!(matches!(
        history.checkpoint_wal(),
        Err(HistoryError::Invalid("WAL checkpoint busy"))
    ));
    assert!(history.verify_integrity()?.wal_bytes > 0);
    let count = || reader.query_row("SELECT count(*) FROM turns", [], |row| row.get::<_, i64>(0));
    assert_eq!(count()?, 0);
    assert_eq!(
        History::read_only(root.path())?
            .page("session", None, 1)?
            .len(),
        1
    );
    reader.execute_batch("ROLLBACK")?;
    history.checkpoint_wal()?;
    assert_eq!(history.verify_integrity()?.wal_bytes, 0);
    assert_eq!(count()?, 1);
    Ok(())
}

#[test]
fn closed_report_reader_does_not_create_a_wal_or_modify_blobs() -> Test {
    let root = tempfile::tempdir()?;
    let root = root.path();
    History::open(root)?.checkpoint_wal()?;
    let lock = root.join("history.sqlite3-blobs.lock");
    fs::remove_file(&lock)?;
    let path = orphan(root, b"old")?;
    let reader = History::report_reader(root)?;
    assert_eq!(reader.verify_integrity()?.wal_bytes, 0);
    assert_eq!(reader.prune_orphan_blobs(true)?.eligible_files, 1);
    assert!(!root.join("history.sqlite3-wal").exists());
    assert!(!root.join("history.sqlite3-shm").exists());
    assert!(!lock.exists());
    assert!(path.exists());
    Ok(())
}

#[test]
fn incomplete_reference_or_unknown_schema_blocks_sweeping() -> Test {
    let root = tempfile::tempdir()?;
    let mut history = History::open(root.path())?;
    history.enable_code_tasks()?;
    let stale = orphan(root.path(), b"unclaimed")?;
    history.db.execute_batch(
        r#"INSERT INTO turns VALUES ('fork',1,'q','a');
           INSERT INTO session_events VALUES ('fork',1,1,1,'{"type":"BlobRef","blob":{}}');"#,
    )?;
    assert!(history.verify_integrity().is_err());
    assert!(history.prune_orphan_blobs(false).is_err());
    history
        .db
        .execute_batch("DELETE FROM session_events; PRAGMA user_version=13;")?;
    assert!(matches!(
        history.prune_orphan_blobs(false),
        Err(HistoryError::Version(13))
    ));
    assert!(stale.exists());
    Ok(())
}

#[cfg(windows)]
#[test]
fn junctions_cannot_redirect_a_sweep() -> Test {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let history = History::open(root)?;
    let dir = root.join("blobs");
    let outside = root.join("other");
    fs::create_dir_all(outside.join("blobs"))?;
    let file = orphan(&outside, b"unrelated")?;
    let junction = |link: &Path| -> Test {
        let out = std::process::Command::new("cmd")
            .current_dir(root)
            .args(["/D", "/C", "mklink", "/J"])
            .arg(link.strip_prefix(root)?)
            .arg(r"other\blobs")
            .output()?;
        assert!(out.status.success());
        Ok(())
    };
    let nested = file_path(root, b"junction");
    junction(&nested)?;
    assert_eq!(history.prune_orphan_blobs(false)?.removed_files, 0);
    fs::remove_dir(nested)?;
    let guard = history.blobs().lock_publications()?;
    assert!(fs::rename(&dir, root.join("moved")).is_err());
    drop(guard);
    fs::remove_dir(&dir)?;
    junction(&dir)?;
    assert!(history.verify_integrity().is_err());
    assert!(history.prune_orphan_blobs(true).is_err());
    assert!(history.prune_orphan_blobs(false).is_err());
    assert_eq!(fs::read(file)?, b"unrelated");
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn canonical_symlink_is_neither_followed_nor_removed() -> Test {
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_file as symlink;

    let root = tempfile::tempdir()?;
    let history = History::open(root.path())?;
    let outside = root.path().join("outside");
    fs::write(&outside, b"outside")?;
    age(&outside)?;
    let link = file_path(root.path(), b"outside");
    if let Err(error) = symlink(&outside, &link) {
        // Windows without Developer Mode may deny symlink creation.
        #[cfg(windows)]
        if error.raw_os_error() == Some(1314) {
            eprintln!("symlink creation not permitted");
            return Ok(());
        }
        return Err(error.into());
    }
    assert_eq!(history.verify_integrity()?.orphan_blobs, 0);
    assert_eq!(
        history
            .prune_orphan_blobs_with_grace(false, Duration::ZERO)?
            .removed_files,
        0
    );
    assert!(link.symlink_metadata()?.is_symlink());
    assert_eq!(fs::read(outside)?, b"outside");

    #[cfg(unix)]
    use std::os::unix::fs::symlink as symlink_dir;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_dir;
    let other = tempfile::tempdir()?;
    fs::create_dir(other.path().join("blobs"))?;
    let other_file = orphan(other.path(), b"unrelated")?;
    fs::remove_file(link)?;
    let dir = root.path().join("blobs");
    fs::remove_dir(&dir)?;
    symlink_dir(other.path().join("blobs"), &dir)?;
    assert!(history.prune_orphan_blobs(false).is_err());
    assert!(dir.symlink_metadata()?.is_symlink());
    assert_eq!(fs::read(other_file)?, b"unrelated");
    Ok(())
}
