use super::*;
use flint_protocol::{SnapshotDiffPreview, SnapshotEntry};
use flint_storage::{History, SnapshotFile, SnapshotRecord};
use std::path::PathBuf;

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

struct Fixture {
    client: LocalHistoryClient,
    server: LocalHistoryServer,
    root: PathBuf,
    store: PathBuf,
    session: String,
    workspace_id: u32,
    _temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Fallible<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("项目");
        let store = temp.path().join("store");
        fs::create_dir(&root)?;
        let root = fs::canonicalize(root)?;
        let server = LocalHistoryServer::desktop(&store)?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let Reply::WorkspaceAdded { workspace } = client.command(&Command::AddWorkspace {
            root_path: root.display().to_string(),
        })?
        else {
            panic!("missing workspace")
        };
        let workspace_id = workspace.workspace_id;
        let Reply::Created { session } = client.command(&Command::Create {
            workspace_id: Some(workspace_id),
        })?
        else {
            panic!("missing chat")
        };
        Ok(Self {
            client,
            server,
            root,
            store,
            session: session.session_id,
            workspace_id,
            _temp: temp,
        })
    }

    fn save(&self, id: &str, path: &str, before: Option<&[u8]>, time: u64) -> Test {
        let mut db = History::open(&self.store)?;
        let content = db.blobs().put_reader(before.unwrap_or_default())?;
        let batch = db.begin()?;
        batch.add_snapshot(&SnapshotRecord {
            snapshot_id: id.into(),
            session_id: self.session.clone(),
            task_id: "edit".into(),
            turn_id: "turn".into(),
            created_at_ms: time,
            operation_fingerprint: [3; 32],
            files: vec![SnapshotFile {
                path: self.root.join(path).display().to_string(),
                existed: before.is_some(),
                read_only: false,
                content,
            }],
        })?;
        batch.commit()?;
        Ok(())
    }

    fn list(&mut self) -> Fallible<Vec<SnapshotEntry>> {
        list(&mut self.client, &self.session)
    }

    fn restore(&mut self, id: &str) -> Fallible<Option<String>> {
        restore(&mut self.client, &self.session, id)
    }

    fn preview(&mut self, id: &str) -> Fallible<SnapshotDiffPreview> {
        let Reply::SnapshotDiff { preview } =
            self.client.command(&Command::PreviewSnapshotDiff {
                session_id: self.session.clone(),
                snapshot_id: id.into(),
            })?
        else {
            panic!("missing preview")
        };
        Ok(preview)
    }
}

fn list(client: &mut LocalHistoryClient, session: &str) -> Fallible<Vec<SnapshotEntry>> {
    let Reply::SessionSnapshots {
        snapshots,
        truncated,
    } = client.command(&Command::ListSessionSnapshots {
        session_id: session.into(),
    })?
    else {
        panic!("missing list")
    };
    assert!(!truncated);
    Ok(snapshots)
}

fn restore(client: &mut LocalHistoryClient, session: &str, id: &str) -> Fallible<Option<String>> {
    let Reply::SnapshotRestored { backup_snapshot_id } =
        client.command(&Command::RestoreSnapshot {
            session_id: session.into(),
            snapshot_id: id.into(),
        })?
    else {
        panic!("missing restore result")
    };
    Ok(backup_snapshot_id)
}

#[test]
fn empty_chat_and_unknown_ids() -> Test {
    let mut f = Fixture::new()?;
    assert!(f.list()?.is_empty());
    assert!(list(&mut f.client, "chat-999").is_err());
    assert!(f.preview("missing").is_err());
    assert!(f.restore("missing").is_err());
    Ok(())
}

#[test]
fn newest_first_relative_metadata_and_session_isolation() -> Test {
    let mut f = Fixture::new()?;
    f.save("a", "子目录/文件", Some("汉字".as_bytes()), 12)?;
    f.save("b", "empty", Some(b""), 2)?;
    f.save("c", "new", None, 8)?;
    let rows = f.list()?;
    assert_eq!(
        rows.iter()
            .map(|r| r.snapshot_id.as_str())
            .collect::<Vec<_>>(),
        ["a", "c", "b"]
    );
    assert_eq!(rows[0].relative_path, "子目录/文件");
    assert_eq!(rows[0].session_id, f.session);
    assert_eq!(rows[0].turn_id, "turn");
    assert_eq!(rows[0].created_at_ms.0, 12);
    assert_eq!(rows[0].size_bytes.0, 6);
    assert!(!rows[1].existed_before && rows[2].existed_before);
    let Reply::Created { session } = f.client.command(&Command::Create {
        workspace_id: Some(f.workspace_id),
    })?
    else {
        panic!("missing other chat")
    };
    assert!(list(&mut f.client, &session.session_id)?.is_empty());
    Ok(())
}

#[test]
fn snapshot_commands_require_the_requesting_chat_and_workspace() -> Test {
    let mut f = Fixture::new()?;
    let path = f.root.join("x");
    fs::write(&path, b"current")?;
    f.save("saved", "x", Some(b"earlier"), 1)?;
    let other = f._temp.path().join("other");
    fs::create_dir(&other)?;
    let Reply::WorkspaceAdded { workspace } = f.client.command(&Command::AddWorkspace {
        root_path: other.display().to_string(),
    })?
    else {
        panic!("missing workspace")
    };
    for workspace_id in [f.workspace_id, workspace.workspace_id] {
        let Reply::Created { session } = f.client.command(&Command::Create {
            workspace_id: Some(workspace_id),
        })?
        else {
            panic!("missing chat")
        };
        assert!(list(&mut f.client, &session.session_id)?.is_empty());
        assert!(
            f.client
                .command(&Command::PreviewSnapshotDiff {
                    session_id: session.session_id.clone(),
                    snapshot_id: "saved".into(),
                })
                .is_err()
        );
        assert!(restore(&mut f.client, &session.session_id, "saved").is_err());
    }
    assert_eq!(fs::read(path)?, b"current");
    assert_eq!(f.list()?.len(), 1);
    Ok(())
}

#[test]
fn preview_shows_restore_direction_without_writes() -> Test {
    let mut f = Fixture::new()?;
    f.save("a", "x", Some(b"same\r\nbefore\r\n"), 1)?;
    fs::write(f.root.join("x"), b"same\r\nafter\r\n")?;
    let d = f.preview("a")?;
    assert_eq!(d.snapshot_id, "a");
    assert_eq!(d.relative_path, "x");
    assert!(d.current_exists && d.has_conflicts_or_drifted);
    assert_eq!(
        d.unified_diff,
        "--- a/x\n+++ b/x\n@@ -2,1 +2,1 @@\n-after\r\n+before\r\n"
    );
    assert_eq!(fs::read(f.root.join("x"))?, b"same\r\nafter\r\n");
    assert_eq!(f.list()?.len(), 1);
    Ok(())
}

#[test]
fn equal_bytes_are_idempotent() -> Test {
    let mut f = Fixture::new()?;
    f.save("a", "x", Some(b"same"), 1)?;
    fs::write(f.root.join("x"), b"same")?;
    let d = f.preview("a")?;
    assert!(!d.has_conflicts_or_drifted && d.unified_diff.is_empty());
    assert_eq!(f.restore("a")?, None);
    assert_eq!(f.list()?.len(), 1);
    Ok(())
}

#[test]
fn restore_backs_up_latest_disk_version_even_after_preview() -> Test {
    let mut f = Fixture::new()?;
    f.save("a", "x", Some(b"old"), 1)?;
    let file = f.root.join("x");
    fs::write(&file, b"seen")?;
    f.preview("a")?;
    fs::write(&file, "更新")?;
    let backup = f.restore("a")?.ok_or("missing safety copy")?;
    assert_eq!(fs::read(&file)?, b"old");
    let rows = f.list()?;
    assert_eq!(rows[0].snapshot_id, backup);
    assert_eq!(rows.len(), 2);
    assert!(rows[0].snapshot_id.starts_with("rollback-"));
    assert_eq!(rows[0].size_bytes.0, 6);
    f.restore(&rows[0].snapshot_id)?;
    assert_eq!(fs::read_to_string(&file)?, "更新");
    let next = f.list()?;
    assert_eq!(next.len(), 3);
    assert!(next[0].created_at_ms.0 > next[1].created_at_ms.0);
    f.restore(&next[0].snapshot_id)?;
    assert_eq!(fs::read(file)?, b"old");
    Ok(())
}

#[test]
fn creation_archived_removed_and_recovered_across_restart() -> Test {
    let mut f = Fixture::new()?;
    f.save("a", "new", None, 1)?;
    let body = vec![35; 9000];
    let path = f.root.join("new");
    fs::write(&path, &body)?;
    assert!(f.preview("a")?.unified_diff.contains("+++ /dev/null"));
    f.restore("a")?;
    assert!(!path.exists());
    drop(f.client);
    f.server.shutdown()?;
    let server = LocalHistoryServer::desktop(&f.store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let rows = list(&mut client, &f.session)?;
    assert_eq!(rows[0].size_bytes.0, 9000);
    restore(&mut client, &f.session, &rows[0].snapshot_id)?;
    assert_eq!(fs::read(path)?, body);
    Ok(())
}

#[test]
fn repeated_undo_preserves_absence_empty_files_and_binary_bytes() -> Test {
    let mut f = Fixture::new()?;
    let bytes = (0..16384).map(|i| (i % 256) as u8).collect::<Vec<_>>();
    let mut seen = std::collections::HashSet::new();
    for (name, original) in [
        ("empty", Some(b"".as_slice())),
        ("new", None),
        ("large", Some(&bytes[..8192])),
    ] {
        f.save(name, name, original, 1)?;
        let path = f.root.join(name);
        fs::write(&path, &bytes)?;
        let mut id = name.to_owned();
        for step in 0..6 {
            id = f.restore(&id)?.ok_or("missing backup")?;
            assert!(seen.insert(id.clone()));
            assert_eq!(f.list()?[0].snapshot_id, id);
            match if step % 2 == 0 {
                original
            } else {
                Some(bytes.as_slice())
            } {
                None => assert!(!path.try_exists()?),
                Some(expected) => assert_eq!(fs::read(&path)?, expected),
            }
        }
    }
    Ok(())
}

#[test]
fn missing_file_with_missing_parents_can_be_recreated_then_removed() -> Test {
    let mut f = Fixture::new()?;
    f.save("a", "nested/deep/x", Some(b"old"), 1)?;
    let d = f.preview("a")?;
    assert!(!d.current_exists && d.has_conflicts_or_drifted);
    assert!(d.unified_diff.starts_with("--- /dev/null"));
    assert!(!f.root.join("nested").exists());
    f.restore("a")?;
    let path = f.root.join("nested/deep/x");
    assert_eq!(fs::read(&path)?, b"old");
    let rows = f.list()?;
    assert!(!rows[0].existed_before);
    f.restore(&rows[0].snapshot_id)?;
    assert!(!path.exists());
    Ok(())
}

#[test]
fn absent_to_absent_does_not_create_directories() -> Test {
    let mut f = Fixture::new()?;
    f.save("a", "missing/file", None, 1)?;
    assert!(!f.preview("a")?.has_conflicts_or_drifted);
    f.restore("a")?;
    assert!(!f.root.join("missing").exists());
    assert_eq!(f.list()?.len(), 1);
    Ok(())
}

#[test]
fn empty_file_is_distinct_from_absence() -> Test {
    let mut f = Fixture::new()?;
    f.save("a", "x", Some(b""), 1)?;
    assert!(f.preview("a")?.has_conflicts_or_drifted);
    f.restore("a")?;
    assert!(f.root.join("x").is_file());
    assert!(fs::read(f.root.join("x"))?.is_empty());
    Ok(())
}

#[test]
fn binary_preview_and_verified_blob_restore() -> Test {
    let mut f = Fixture::new()?;
    let data = vec![0xff; 8500];
    f.save("a", "x", Some(&data), 1)?;
    fs::write(f.root.join("x"), b"new\0")?;
    assert!(f.preview("a")?.unified_diff.contains("Binary files differ"));
    f.restore("a")?;
    assert_eq!(fs::read(f.root.join("x"))?, data);
    Ok(())
}

#[test]
fn truncated_utf8_preview_does_not_truncate_restoration() -> Test {
    let mut f = Fixture::new()?;
    let data = "档案".repeat(70000);
    f.save("a", "x", Some(data.as_bytes()), 1)?;
    let d = f.preview("a")?;
    assert!(d.unified_diff.contains("已截断") && d.unified_diff.len() < 270000);
    f.restore("a")?;
    assert_eq!(fs::read_to_string(f.root.join("x"))?, data);
    Ok(())
}

#[test]
fn stored_blob_must_pass_verification_before_backup_or_mutation() -> Test {
    let mut f = Fixture::new()?;
    let original = vec![1; 8500];
    f.save("a", "x", Some(&original), 1)?;
    let file = f.root.join("x");
    fs::write(&file, b"keep")?;
    let hash = blake3::hash(&original).to_hex();
    let blob = f.store.join("blobs").join(hash.as_str());
    fs::write(blob, vec![2; original.len()])?;
    assert!(f.preview("a").is_err());
    assert!(f.restore("a").is_err());
    assert_eq!(f.list()?.len(), 1);
    assert_eq!(fs::read(file)?, b"keep");
    Ok(())
}

#[test]
fn backup_failure_leaves_current_bytes_in_place() -> Test {
    let mut f = Fixture::new()?;
    f.save("a", "x", None, 1)?;
    fs::write(f.root.join("x"), b"keep")?;
    let db = rusqlite::Connection::open(f.store.join("history.sqlite3"))?;
    db.execute_batch(
        "CREATE TRIGGER fail BEFORE INSERT ON snapshots BEGIN SELECT RAISE(ABORT,'fail'); END;",
    )?;
    assert!(f.restore("a").is_err());
    assert_eq!(fs::read(f.root.join("x"))?, b"keep");
    assert_eq!(f.list()?.len(), 1);
    Ok(())
}

#[test]
fn failed_or_incomplete_backup_blocks_overwrite_and_parent_creation() -> Test {
    let mut f = Fixture::new()?;
    let path = f.root.join("x");
    fs::write(&path, b"keep")?;
    f.save("write", "x", Some(b"old"), 1)?;
    f.save("create", "nested/x", Some(b"old"), 2)?;
    let db = rusqlite::Connection::open(f.store.join("history.sqlite3"))?;
    db.execute_batch(
        "CREATE TRIGGER fail BEFORE INSERT ON snapshot_files BEGIN SELECT RAISE(ABORT,'fail'); END;",
    )?;
    for id in ["write", "create"] {
        assert!(f.restore(id).is_err());
    }
    assert_eq!(f.list()?.len(), 2);
    assert!(!f.root.join("nested").try_exists()?);
    assert_eq!(fs::read(&path)?, b"keep");
    db.execute_batch(
        "DROP TRIGGER fail;
         CREATE TRIGGER incomplete BEFORE INSERT ON snapshot_files BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    assert!(f.restore("write").is_err());
    assert_eq!(fs::read(path)?, b"keep");
    Ok(())
}

#[test]
fn a_deferred_commit_error_cannot_publish_a_restore() -> Test {
    let mut f = Fixture::new()?;
    let path = f.root.join("x");
    fs::write(&path, b"current")?;
    f.save("saved", "x", Some(b"previous"), 1)?;
    let db = rusqlite::Connection::open(f.store.join("history.sqlite3"))?;
    // This constraint is checked at COMMIT, after both snapshot inserts.
    db.execute_batch(
        "CREATE TABLE commit_check(id TEXT REFERENCES snapshots(snapshot_id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER check_commit AFTER INSERT ON snapshot_files BEGIN
            INSERT INTO commit_check VALUES('missing');
         END;",
    )?;
    assert!(f.restore("saved").is_err());
    assert_eq!(fs::read(&path)?, b"current");
    assert_eq!(f.list()?.len(), 1);
    Ok(())
}

#[test]
fn new_approval_at_backup_commit_stops_publication() -> Test {
    let mut f = Fixture::new()?;
    let path = f.root.join("x");
    fs::write(&path, b"current")?;
    f.save("saved", "x", None, 1)?;
    let db = rusqlite::Connection::open(f.store.join("history.sqlite3"))?;
    db.execute_batch(
        "CREATE TRIGGER late_approval AFTER INSERT ON snapshots BEGIN
            INSERT INTO permission_requests(request_id,session_id,task_id,turn_id,operation_fingerprint,operation,target,arguments_json,impact,risk,created_at_ms,expires_at_ms,state)
            VALUES('late',NEW.session_id,'task','turn',zeroblob(32),'op','target','[]','impact','risk',1,9223372036854775807,'pending');
         END;",
    )?;
    assert!(f.restore("saved").is_err());
    assert_eq!(fs::read(&path)?, b"current");
    assert_eq!(f.list()?.len(), 2);
    Ok(())
}

#[test]
fn backup_blob_failure_preserves_the_current_file() -> Test {
    let mut f = Fixture::new()?;
    f.save("write", "x", Some(b"old"), 1)?;
    let bytes = vec![9; 9000];
    let path = f.root.join("x");
    fs::write(&path, &bytes)?;
    let hash = blake3::hash(&bytes).to_hex();
    fs::write(
        f.store.join("blobs").join(hash.as_str()),
        vec![0; bytes.len()],
    )?;
    assert!(f.restore("write").is_err());
    assert_eq!(fs::read(path)?, bytes);
    assert_eq!(f.list()?.len(), 1);
    Ok(())
}

#[test]
fn approvals_block_restore_until_resolved_across_workspace() -> Test {
    let mut f = Fixture::new()?;
    f.save("a", "x", Some(b"old"), 1)?;
    let path = f.root.join("x");
    fs::write(&path, b"keep")?;
    let Reply::Created { session } = f.client.command(&Command::Create {
        workspace_id: Some(f.workspace_id),
    })?
    else {
        panic!("missing sibling chat")
    };
    let db = rusqlite::Connection::open(f.store.join("history.sqlite3"))?;
    for owner in [
        f.session.clone(),
        session.session_id,
        format!("workspace-{}", f.workspace_id),
    ] {
        db.execute(
            "INSERT INTO permission_requests(request_id,session_id,task_id,turn_id,operation_fingerprint,operation,target,arguments_json,impact,risk,created_at_ms,expires_at_ms,state)
             VALUES(?1,?1,'task','turn',zeroblob(32),'op','target','[]','impact','risk',1,9223372036854775807,'pending')",
            [&owner])?;
        assert!(f.preview("a")?.has_conflicts_or_drifted);
        assert!(f.restore("a").is_err());
        db.execute(
            "UPDATE permission_requests SET state='approved',resolved_at_ms=2 WHERE request_id=?1",
            [&owner],
        )?;
        assert!(f.restore("a").is_err());
        assert_eq!(f.list()?.len(), 1);
        assert_eq!(fs::read(&path)?, b"keep");
        db.execute(
            "UPDATE permission_requests SET state='consumed',consumed_at_ms=3 WHERE request_id=?1",
            [&owner],
        )?;
    }
    f.restore("a")?;
    assert_eq!(fs::read(path)?, b"old");
    Ok(())
}

#[test]
fn interrupted_native_effect_blocks_restore() -> Test {
    let mut f = Fixture::new()?;
    f.save("a", "x", Some(b"old"), 1)?;
    fs::write(f.root.join("x"), b"keep")?;
    let db = History::open(&f.store)?;
    let _intent = db.begin_native_effect("a", "call", "write_file", None)?;
    assert!(f.restore("a").is_err());
    assert_eq!(fs::read(f.root.join("x"))?, b"keep");
    Ok(())
}

#[test]
fn traversal_and_absolute_outside_targets_are_rejected() -> Test {
    let mut f = Fixture::new()?;
    let outside = f._temp.path().join("outside");
    fs::write(&outside, b"keep")?;
    f.save("a", outside.to_str().ok_or("path")?, Some(b"bad"), 1)?;
    // Build a literal parent component even for Windows verbatim paths.
    let db = rusqlite::Connection::open(f.store.join("history.sqlite3"))?;
    f.save("b", "safe", None, 2)?;
    let sep = std::path::MAIN_SEPARATOR;
    db.execute(
        "UPDATE snapshot_files SET path=?1 WHERE snapshot_id='b'",
        [format!("{}{sep}..{sep}outside", f.root.display())],
    )?;
    assert!(f.list()?.is_empty());
    for id in ["a", "b"] {
        assert!(f.preview(id).is_err() && f.restore(id).is_err());
    }
    assert_eq!(fs::read(outside)?, b"keep");
    Ok(())
}

#[test]
fn ordinary_entry_is_not_hidden_by_a_reserved_path() -> Test {
    let mut f = Fixture::new()?;
    f.save("ordinary", "ok", Some(b"x"), 1)?;
    f.save("reserved", ".git/config", Some(b"bad"), 2)?;
    let rows = f.list()?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].snapshot_id, "ordinary");
    Ok(())
}

#[test]
fn directory_and_git_metadata_are_never_overwritten() -> Test {
    let mut f = Fixture::new()?;
    fs::create_dir(f.root.join(".git"))?;
    fs::write(f.root.join(".git/config"), b"keep")?;
    fs::create_dir(f.root.join("dir"))?;
    for path in [".git/config", "dir"] {
        f.save(path, path, Some(b"bad"), 1)?;
        assert!(f.preview(path).is_err() && f.restore(path).is_err());
    }
    assert_eq!(fs::read(f.root.join(".git/config"))?, b"keep");
    Ok(())
}

#[test]
fn hard_link_substituted_after_preview_is_rejected() -> Test {
    let mut f = Fixture::new()?;
    f.save("a", "x", Some(b"bad"), 1)?;
    f.preview("a")?;
    let outside = f._temp.path().join("outside");
    fs::write(&outside, b"keep")?;
    fs::hard_link(&outside, f.root.join("x"))?;
    assert!(f.preview("a").is_err() && f.restore("a").is_err());
    assert_eq!(fs::read(outside)?, b"keep");
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn redirected_parent_substituted_after_preview_is_rejected() -> Test {
    let mut f = Fixture::new()?;
    f.save("a", "link/x", None, 1)?;
    f.preview("a")?;
    let outside = f._temp.path().join("outside");
    fs::create_dir(&outside)?;
    fs::write(outside.join("x"), b"keep")?;
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .current_dir(&f.root)
            .args(["/D", "/C", "mklink", "/J", "link", r"..\outside"])
            .output()?
            .status
            .success()
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, f.root.join("link"))?;
    assert!(f.preview("a").is_err() && f.restore("a").is_err());
    assert_eq!(fs::read(outside.join("x"))?, b"keep");
    Ok(())
}

#[test]
fn busy_session_and_overlapping_chat_block_restore_until_completion() -> Test {
    let mut f = Fixture::new()?;
    f.save("a", "x", Some(b"old"), 1)?;
    fs::write(f.root.join("x"), b"keep")?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let sibling = workspace(&mut f.client, &f.root, &listener)?;
    for active in [f.session.clone(), sibling] {
        f.client.command(&send(&active, "run", "wait"))?;
        let (mut stream, _) = listener.accept()?;
        let _ = read_request(&mut stream);
        assert!(f.preview("a")?.has_conflicts_or_drifted);
        assert!(f.restore("a").is_err());
        assert_eq!(fs::read(f.root.join("x"))?, b"keep");
        assert_eq!(f.list()?.len(), 1);
        reply_sse(&mut stream, &full_body());
        workflow(
            &mut f.client,
            &mut SessionCursor {
                session_id: active,
                after: None,
            },
            completed,
        )?;
    }
    f.restore("a")?;
    assert_eq!(fs::read(f.root.join("x"))?, b"old");
    Ok(())
}

#[test]
fn real_checkpoint_restores_only_the_recorded_git_checkout() -> Test {
    let temp = tempfile::tempdir()?;
    let repo = temp.path().join("repo");
    worktree::fixture(&repo)?;
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &repo, &listener)?;
    let worker = thread::spawn(move || {
        respond(
            &listener,
            &calls(&[("create_file", json!({"path":"new.txt","text":"created"}))]),
        );
        respond(&listener, &full_body());
    });
    client.command(&send(&session, "edit", "create"))?;
    let mut checkpoint = None;
    workflow(
        &mut client,
        &mut SessionCursor {
            session_id: session.clone(),
            after: None,
        },
        |event| {
            if let Payload::CheckpointSaved { checkpoint_id } = &event {
                checkpoint = Some(checkpoint_id.clone());
            }
            completed(event)
        },
    )?;
    worker.join().expect("loopback");
    let rows = list(&mut client, &session)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].snapshot_id, checkpoint.ok_or("no checkpoint")?);
    assert_eq!(rows[0].relative_path, "new.txt");
    let binding = History::read_only(&store)?
        .desktop_worktree(&session, "edit")?
        .ok_or("no checkout")?;
    let checkout = Path::new(&binding.checkout);
    fs::write(repo.join("new.txt"), b"main")?;
    worktree::git(checkout, &["switch", "-qc", "unrelated"])?;
    assert!(restore(&mut client, &session, &rows[0].snapshot_id).is_err());
    worktree::git(checkout, &["switch", "-q", &binding.branch])?;
    restore(&mut client, &session, &rows[0].snapshot_id)?;
    assert!(!checkout.join("new.txt").exists());
    let backup = list(&mut client, &session)?;
    restore(&mut client, &session, &backup[0].snapshot_id)?;
    assert_eq!(fs::read(checkout.join("new.txt"))?, b"created");
    assert_eq!(fs::read(repo.join("new.txt"))?, b"main");
    Ok(())
}
