//! Local desktop IPC, real linked checkouts and the durable Ask journal.
use super::{
    Command, LocalHistoryClient, LocalHistoryServer, Reply, Test, Value, fs, json, worktree::git,
};
use flint_storage::{AskOutcome, History, WorktreeRecord};
use std::path::{Path, PathBuf};

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

struct Fixture {
    client: LocalHistoryClient,
    server: LocalHistoryServer,
    repo: PathBuf,
    store: PathBuf,
    _temp: tempfile::TempDir,
}

struct Tree {
    path: PathBuf,
    branch: String,
    session: String,
}

impl Fixture {
    fn new() -> Fallible<Self> {
        let temp = tempfile::tempdir()?;
        let base = dunce::canonicalize(temp.path())?;
        let store = base.join("store");
        let repo = base.join("主 仓库");
        fs::create_dir(&repo)?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        fs::write(repo.join("src.txt"), "base\n")?;
        fs::write(repo.join(".gitignore"), "output/\n")?;
        git(&repo, &["add", "--", "."])?;
        git(&repo, &["commit", "--no-gpg-sign", "-qm", "base"])?;
        let server = LocalHistoryServer::desktop(&store)?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        client.command(&Command::AddWorkspace {
            root_path: repo.display().to_string(),
        })?;
        Ok(Self {
            client,
            server,
            repo,
            store,
            _temp: temp,
        })
    }

    fn tree(&mut self, active: bool) -> Fallible<Tree> {
        let Reply::Created { session } = self.client.command(&Command::Create {
            workspace_id: Some(1),
        })?
        else {
            panic!("expected session")
        };
        let session = session.session_id;
        let store = fs::canonicalize(&self.store)?;
        let mut digest = blake3::Hasher::new();
        digest
            .update(store.as_os_str().as_encoded_bytes())
            .update(&[0])
            .update(session.as_bytes())
            .update(b"\0edit");
        let name = format!("task-{}", &digest.finalize().to_hex()[..24]);
        let pool = store.with_file_name("FlintWorktrees");
        if !pool.exists() {
            private_fs::PrivateDir::ensure(dunce::simplified(&pool))?;
        }
        let path = pool.join(format!("flint-{name}"));
        let branch = format!("flint/{name}");
        let mut db = History::open(&self.store)?;
        let usage = serde_json::from_value(json!({
            "request_id":session,"provider":"p","model":"local","role":"Executor","confidence":"Unknown"
        }))?;
        let writer = db.start_streamed_ask(&session, "task", "edit", "开发功能", &usage, 1)?;
        History::open(&self.store)?.reserve_desktop_worktree(
            &session,
            "edit",
            &WorktreeRecord {
                repository: fs::canonicalize(&self.repo)?.display().to_string(),
                checkout: path.display().to_string(),
                branch: branch.clone(),
                base_commit: git(&self.repo, &["rev-parse", "HEAD"])?,
            },
        )?;
        git(
            &self.repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &branch,
                "--",
                dunce::simplified(&path).to_str().ok_or("path")?,
            ],
        )?;
        if !active {
            writer.finish(AskOutcome::Answered("完成"), 2)?;
        }
        Ok(Tree {
            path,
            branch,
            session,
        })
    }

    fn request(&mut self, value: Value) -> Fallible<Value> {
        let command = serde_json::from_value(value)?;
        Ok(serde_json::to_value(self.client.command(&command)?)?)
    }

    fn list(&mut self) -> Fallible<Value> {
        self.request(json!({"type":"ListWorkspaceWorktrees","workspace_id":1}))
    }

    fn preview(&mut self) -> Fallible<Value> {
        self.request(json!({"type":"PruneStaleWorktrees","workspace_id":1}))
    }

    fn propose(&mut self, tree: &Tree) -> Fallible<Value> {
        self.request(json!({"type":"PruneStaleWorktrees","workspace_id":1,"dry_run":false,"branch":tree.branch}))
    }

    fn approve(&mut self, prompt: &Value) -> Fallible<Value> {
        self.request(json!({"type":"ResolveGit","request_id":prompt["request_id"],"approved":true}))
    }
}

fn preflight(tree: &Tree) -> Value {
    json!({"type":"PreflightMergeWorktree","workspace_id":1,"session_id":tree.session,"turn_id":"edit","target_branch":"main"})
}

fn indices(repo: &Path, path: &Path) -> Fallible<(Vec<u8>, Vec<u8>, String)> {
    let admin = git(path, &["rev-parse", "--absolute-git-dir"])?;
    Ok((
        fs::read(repo.join(".git/index"))?,
        fs::read(Path::new(&admin).join("index"))?,
        git(repo, &["count-objects", "-v"])?,
    ))
}

#[test]
fn projects_staged_unstaged_and_new_files_without_writing_indexes_objects_or_refs() -> Test {
    let mut f = Fixture::new()?;
    let tree = f.tree(false)?;
    fs::write(tree.path.join("src.txt"), "staged\n")?;
    git(&tree.path, &["add", "--", "src.txt"])?;
    fs::write(tree.path.join("src.txt"), "working\nsecond\n")?;
    fs::write(tree.path.join("-新增 file"), "new\n")?;
    fs::write(tree.path.join("image.bin"), [0, 128, 0])?;
    fs::write(f.repo.join("src.txt"), "target\n")?;
    git(&f.repo, &["commit", "-a", "--no-gpg-sign", "-qm", "target"])?;
    fs::write(f.repo.join("src.txt"), "main local edit\n")?;
    let before = indices(&f.repo, &tree.path)?;
    let refs = git(&f.repo, &["show-ref"])?;
    let list = f.list()?;
    assert_eq!(list["target_branch"], "main");
    let item = &list["worktrees"][0];
    assert_eq!(item["branch"], tree.branch);
    assert_eq!(item["title"], "开发功能");
    assert_eq!(item["session_id"], tree.session);
    assert_eq!(item["stats"]["dirty_files"], 3);
    assert_eq!(item["stats"]["behind"], 1);
    assert_eq!(item["merge_check"], "Conflicts");
    let result = f.request(preflight(&tree))?;
    let mut file = preflight(&tree);
    file["type"] = json!("WorktreeFileDiff");
    file["target_head"] = result["target_head"].clone();
    file["source_head"] = result["stats"]["head"].clone();
    file["path"] = json!("src.txt");
    let diff = f.request(file.clone())?;
    assert!(
        diff["diff"]
            .as_str()
            .is_some_and(|s| s.contains("-target") && s.contains("+working"))
    );
    file["path"] = json!("-新增 file");
    assert!(
        f.request(file.clone())?["diff"]
            .as_str()
            .is_some_and(|s| s.contains("+new"))
    );
    file["path"] = json!("../src.txt");
    assert!(f.request(file).is_err());
    assert_eq!(result["conflicts"], json!(["src.txt"]));
    assert_eq!(result["stats"], item["stats"]);
    assert_eq!(result["stats"]["insertions"], 3);
    assert_eq!(result["stats"]["deletions"], 1);
    assert_eq!(result["files"][0]["path"], "-新增 file");
    assert!(result["files"][1]["insertions"].is_null());
    assert_eq!(result["files"].as_array().ok_or("files")?.len(), 3);
    assert_eq!(indices(&f.repo, &tree.path)?, before);
    assert_eq!(git(&f.repo, &["show-ref"])?, refs);
    assert_eq!(
        fs::read_to_string(f.repo.join("src.txt"))?,
        "main local edit\n"
    );
    assert_eq!(
        fs::read_to_string(tree.path.join("src.txt"))?,
        "working\nsecond\n"
    );
    assert!(!fs::read_dir(&f.store)?.flatten().any(|e| {
        e.file_name()
            .to_string_lossy()
            .starts_with("merge-preview-")
    }));
    f.server.shutdown()?;
    Ok(())
}

#[test]
fn archived_sessions_and_diverged_commits_use_the_selected_local_target() -> Test {
    let mut f = Fixture::new()?;
    let tree = f.tree(false)?;
    git(&f.repo, &["branch", "release/test"])?;
    fs::write(tree.path.join("src.txt"), "task\n")?;
    git(&tree.path, &["commit", "--no-gpg-sign", "-qam", "task"])?;
    fs::write(f.repo.join("src.txt"), "main\n")?;
    git(&f.repo, &["commit", "--no-gpg-sign", "-qam", "main"])?;
    f.client.command(&Command::ArchiveSession {
        session_id: tree.session.clone(),
        archived: true,
    })?;
    let item = &f.list()?["worktrees"][0];
    assert_eq!(item["stats"]["ahead"], 1);
    assert_eq!(item["stats"]["behind"], 1);
    assert_eq!(item["stats"]["dirty_files"], 0);
    assert_eq!(item["merge_check"], "Conflicts");
    let mut query = preflight(&tree);
    query["target_branch"] = json!("release/test");
    let result = f.request(query)?;
    assert_eq!(result["merge_check"], "Clean");
    assert_eq!(result["conflicts"], json!([]));
    assert_eq!(result["stats"]["behind"], 0);
    assert_eq!(result["files"][0]["path"], "src.txt");
    assert_eq!(f.preview()?["candidates"][0]["status"], "Unverified");
    assert!(f.propose(&tree).is_err());
    f.server.shutdown()?;
    Ok(())
}

#[test]
fn preview_protects_active_dirty_ignored_and_hidden_changes_and_stale_approval() -> Test {
    let mut f = Fixture::new()?;
    let tree = f.tree(false)?;
    let preview = f.preview()?;
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["candidates"][0]["status"], "Eligible");
    let prompt = f.propose(&tree)?;
    assert_eq!(prompt["type"], "GitApproval");
    fs::write(tree.path.join("new.txt"), "do not lose")?;
    assert!(f.approve(&prompt).is_err());
    assert_eq!(f.preview()?["candidates"][0]["status"], "Dirty");
    assert!(f.propose(&tree).is_err());
    fs::remove_file(tree.path.join("new.txt"))?;
    fs::create_dir(tree.path.join("output"))?;
    fs::write(tree.path.join("output/local"), "ignored")?;
    assert_eq!(f.preview()?["candidates"][0]["status"], "Dirty");
    fs::remove_file(tree.path.join("output/local"))?;
    fs::remove_dir(tree.path.join("output"))?;
    git(
        &tree.path,
        &["update-index", "--assume-unchanged", "--", "src.txt"],
    )?;
    fs::write(tree.path.join("src.txt"), "hidden")?;
    assert_eq!(f.preview()?["candidates"][0]["status"], "Unverified");
    let active = f.tree(true)?;
    let statuses = f.preview()?;
    let rows = statuses["candidates"].as_array().ok_or("candidates")?;
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .any(|r| r["branch"] == active.branch && r["status"] == "Active")
    );
    assert!(f.propose(&active).is_err());
    assert_eq!(fs::read_to_string(tree.path.join("src.txt"))?, "hidden");
    assert!(active.path.exists());
    f.server.shutdown()?;
    Ok(())
}

#[test]
fn approved_clean_and_orphan_pruning_is_scoped_audited_and_retains_branches() -> Test {
    let mut f = Fixture::new()?;
    for orphan in [false, true] {
        let tree = f.tree(false)?;
        if orphan {
            f.client.command(&Command::DeleteSession {
                session_id: tree.session.clone(),
            })?;
            let item = &f.list()?["worktrees"][0];
            assert_eq!(item["branch"], tree.branch);
            assert!(item["session_id"].is_null());
        }
        assert_eq!(f.preview()?["candidates"][0]["status"], "Eligible");
        let prompt = f.propose(&tree)?;
        assert!(tree.path.exists());
        let id = prompt["request_id"].as_str().ok_or("approval")?;
        let result = f.approve(&prompt)?;
        assert_eq!(result["type"], "GitResult");
        assert!(f.approve(&prompt).is_err());
        assert!(!tree.path.exists());
        assert_eq!(git(&f.repo, &["rev-parse", &tree.branch])?, result["head"]);
        let audit = History::read_only(&f.store)?
            .permission_request(id)?
            .ok_or("audit")?;
        assert_eq!(audit.operation, "git_discard");
        assert!(audit.consumed_at_ms.is_some());
        assert_eq!(f.list()?["worktrees"], json!([]));
    }
    f.server.shutdown()?;
    Ok(())
}

#[test]
fn foreign_workspace_copied_marker_driver_and_argument_injection_fail_closed() -> Test {
    let mut f = Fixture::new()?;
    let tree = f.tree(false)?;
    let other = f.repo.with_file_name("other");
    fs::create_dir(&other)?;
    f.client.command(&Command::AddWorkspace {
        root_path: other.display().to_string(),
    })?;
    let mut query = preflight(&tree);
    query["workspace_id"] = json!(2);
    assert!(f.request(query).is_err());
    for bad in [
        "--help",
        "../main",
        "main^",
        "main:src.txt",
        "HEAD",
        "flint/task-x",
        "main\n",
    ] {
        let mut query = preflight(&tree);
        query["target_branch"] = json!(bad);
        assert!(f.request(query).is_err());
    }
    let mut query = preflight(&tree);
    query["path"] = json!("../");
    assert!(f.request(query).is_err());
    git(&f.repo, &["config", "merge.custom.driver", "false"])?;
    assert!(f.request(preflight(&tree)).is_err());
    git(&f.repo, &["config", "--unset", "merge.custom.driver"])?;
    let moved = tree.path.with_extension("saved");
    // A real Git move updates the backlink. A copied marker must not
    // let an unregistered directory borrow the old branch and HEAD.
    git(
        &f.repo,
        &[
            "worktree",
            "move",
            "--",
            dunce::simplified(&tree.path).to_str().ok_or("path")?,
            dunce::simplified(&moved).to_str().ok_or("path")?,
        ],
    )?;
    fs::create_dir(&tree.path)?;
    fs::copy(moved.join(".git"), tree.path.join(".git"))?;
    assert!(f.request(preflight(&tree)).is_err());
    assert!(f.propose(&tree).is_err());
    assert_eq!(f.list()?["worktrees"][0]["merge_check"], "Unavailable");
    assert!(moved.join("src.txt").exists());
    f.server.shutdown()?;
    Ok(())
}

#[test]
fn checkout_redirect_cannot_be_inspected_or_proposed_for_removal() -> Test {
    let mut f = Fixture::new()?;
    let tree = f.tree(false)?;
    let saved = tree.path.with_extension("saved");
    fs::rename(&tree.path, &saved)?;
    directory_link(&tree.path, &saved)?;
    assert!(f.request(preflight(&tree)).is_err());
    assert!(f.propose(&tree).is_err());
    assert_eq!(f.preview()?["candidates"][0]["status"], "Unverified");
    assert_eq!(fs::read_to_string(saved.join("src.txt"))?, "base\n");
    f.server.shutdown()?;
    Ok(())
}

fn directory_link(link: &Path, target: &Path) -> Test {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link)?;
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(dunce::simplified(link))
            .arg(dunce::simplified(target))
            .output()?
            .status
            .success()
    );
    Ok(())
}

#[test]
fn creation_rejects_redirected_checkout_pool_and_git_metadata() -> Test {
    for location in ["pool", "worktrees", "refs/heads/flint"] {
        let mut f = Fixture::new()?;
        let outside = f.store.with_file_name("redirect");
        fs::create_dir(&outside)?;
        let link = if location == "pool" {
            f.store.with_file_name("FlintWorktrees")
        } else {
            f.repo.join(".git").join(location)
        };
        directory_link(&link, &outside)?;
        assert!(
            f.request(json!({"type":"CreateWorktreeSession","workspace_id":1}))
                .is_err()
        );
        assert_eq!(fs::read_dir(&outside)?.count(), 0);
        assert!(git(&f.repo, &["branch", "--list", "flint/*"])?.is_empty());
        f.server.shutdown()?;
    }
    Ok(())
}

#[test]
fn preflight_ignores_the_main_index_and_includes_force_added_ignored_files() -> Test {
    let mut f = Fixture::new()?;
    let tree = f.tree(false)?;
    fs::create_dir(tree.path.join("output"))?;
    fs::write(tree.path.join("output/tracked"), "staged\n")?;
    git(&tree.path, &["add", "-f", "--", "output/tracked"])?;
    fs::write(tree.path.join("output/tracked"), "working\ncopy\n")?;
    fs::write(tree.path.join("output/untracked"), "ignored\n")?;
    let main = f.repo.join(".git");
    let admin = PathBuf::from(git(&tree.path, &["rev-parse", "--absolute-git-dir"])?);
    // Any attempt to consult the primary index as a Git index must fail.
    fs::write(main.join("index"), b"not a git index")?;
    fs::write(main.join("index.lock"), b"busy")?;
    fs::write(admin.join("MERGE_HEAD"), b"in progress")?;
    let before = indices(&f.repo, &tree.path)?;
    let result = f.request(preflight(&tree))?;
    assert_eq!(
        result["files"],
        json!([{"path":"output/tracked","insertions":2,"deletions":0}])
    );
    assert_eq!(result["stats"]["dirty_files"], 1);
    assert_eq!(f.list()?["worktrees"][0]["merge_check"], "Clean");
    assert_eq!(f.preview()?["candidates"][0]["status"], "Locked");
    assert!(f.propose(&tree).is_err());
    assert_eq!(indices(&f.repo, &tree.path)?, before);
    assert_eq!(fs::read(main.join("index.lock"))?, b"busy");
    assert_eq!(fs::read(admin.join("MERGE_HEAD"))?, b"in progress");
    f.server.shutdown()?;
    Ok(())
}

#[test]
fn approval_rechecks_streaming_in_another_turn_of_the_same_session() -> Test {
    let mut f = Fixture::new()?;
    let tree = f.tree(false)?;
    let prompt = f.propose(&tree)?;
    let usage = serde_json::from_value(json!({
        "request_id":"second","provider":"p","model":"local","role":"Executor","confidence":"Unknown"
    }))?;
    let mut db = History::open(&f.store)?;
    let writer = db.start_streamed_ask(&tree.session, "second", "next", "new task", &usage, 3)?;
    assert_eq!(f.preview()?["candidates"][0]["status"], "Active");
    assert_eq!(f.list()?["worktrees"][0]["active"], true);
    assert!(f.approve(&prompt).is_err());
    writer.finish(AskOutcome::Cancelled, 4)?;
    assert!(f.approve(&prompt).is_err());
    assert!(tree.path.join("src.txt").exists());
    assert_eq!(f.preview()?["candidates"][0]["status"], "Eligible");
    f.server.shutdown()?;
    Ok(())
}

#[test]
fn approval_cannot_cross_connections_or_remove_a_locked_checkout() -> Test {
    let mut f = Fixture::new()?;
    let tree = f.tree(false)?;
    for request in [
        json!({"type":"PruneStaleWorktrees","workspace_id":1,"dry_run":false}),
        json!({"type":"PruneStaleWorktrees","workspace_id":1,"dry_run":false,"branch":"--all"}),
        json!({"type":"PruneStaleWorktrees","workspace_id":1,"branch":tree.branch,"after":tree.branch}),
        json!({"type":"ListWorkspaceWorktrees","workspace_id":1,"after":"../main"}),
    ] {
        assert!(f.request(request).is_err());
    }
    let prompt = f.propose(&tree)?;
    let mut other = LocalHistoryClient::connect(f.server.endpoint())?;
    let resolve = serde_json::from_value(
        json!({"type":"ResolveGit","request_id":prompt["request_id"],"approved":true}),
    )?;
    assert!(other.command(&resolve).is_err());
    git(
        &f.repo,
        &[
            "worktree",
            "lock",
            "--",
            dunce::simplified(&tree.path).to_str().ok_or("path")?,
        ],
    )?;
    assert_eq!(f.preview()?["candidates"][0]["status"], "Locked");
    assert!(f.approve(&prompt).is_err());
    assert!(tree.path.join("src.txt").exists());
    drop(other);
    f.server.shutdown()?;
    Ok(())
}

#[test]
fn fresh_index_catches_content_with_restored_stat_and_skip_worktree() -> Test {
    let mut f = Fixture::new()?;
    let tree = f.tree(false)?;
    let file = tree.path.join("src.txt");
    let prompt = f.propose(&tree)?;
    let mtime = fs::metadata(&file)?.modified()?;
    fs::write(&file, "same\n")?;
    fs::File::options()
        .write(true)
        .open(&file)?
        .set_modified(mtime)?;
    assert_eq!(f.preview()?["candidates"][0]["status"], "Dirty");
    assert!(f.approve(&prompt).is_err());
    git(
        &tree.path,
        &["update-index", "--skip-worktree", "--", "src.txt"],
    )?;
    assert_eq!(f.preview()?["candidates"][0]["status"], "Unverified");
    assert!(f.request(preflight(&tree)).is_err());
    assert_eq!(fs::read(&file)?, b"same\n");
    f.server.shutdown()?;
    Ok(())
}

#[test]
fn redirects_inside_checkout_and_git_markers_fail_even_when_destination_is_valid() -> Test {
    let mut f = Fixture::new()?;
    let tree = f.tree(false)?;
    let prompt = f.propose(&tree)?;
    let outside = f.repo.with_file_name("outside");
    fs::create_dir(&outside)?;
    fs::write(outside.join("private"), "keep")?;
    let nested = tree.path.join("output");
    directory_link(&nested, &outside)?;
    assert_eq!(f.list()?["worktrees"][0]["merge_check"], "Unavailable");
    assert!(f.request(preflight(&tree)).is_err());
    assert!(f.approve(&prompt).is_err());
    assert_eq!(fs::read(outside.join("private"))?, b"keep");
    // A dangling entry is still a redirect, even under an ignored name.
    fs::remove_file(outside.join("private"))?;
    fs::remove_dir(&outside)?;
    assert!(fs::symlink_metadata(&nested).is_ok());
    assert!(f.request(preflight(&tree)).is_err());
    assert!(f.propose(&tree).is_err());
    let second = f.tree(false)?;
    let admin = PathBuf::from(git(&second.path, &["rev-parse", "--absolute-git-dir"])?);
    let alias = f.repo.with_file_name("alias");
    directory_link(&alias, &admin)?;
    fs::write(
        second.path.join(".git"),
        format!("gitdir: {}\n", alias.display()),
    )?;
    assert!(f.request(preflight(&second)).is_err());
    assert!(f.propose(&second).is_err());
    assert!(second.path.join("src.txt").exists());
    f.server.shutdown()?;
    Ok(())
}

#[test]
fn unregistered_lookalike_and_a_deleted_sessions_dirty_tree_are_preserved() -> Test {
    let mut f = Fixture::new()?;
    let tree = f.tree(false)?;
    let branch = "flint/task-000000000000000000000000";
    let foreign = tree
        .path
        .with_file_name("flint-task-000000000000000000000000");
    git(
        &f.repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            branch,
            "--",
            dunce::simplified(&foreign).to_str().ok_or("path")?,
        ],
    )?;
    fs::write(tree.path.join("pending"), "keep")?;
    f.client.command(&Command::DeleteSession {
        session_id: tree.session.clone(),
    })?;
    let listed = f.list()?;
    assert_eq!(listed["worktrees"].as_array().ok_or("worktrees")?.len(), 1);
    assert!(listed["worktrees"][0]["session_id"].is_null());
    assert_eq!(f.preview()?["candidates"][0]["status"], "Dirty");
    assert!(f.propose(&tree).is_err());
    assert!(
        f.request(
            json!({"type":"PruneStaleWorktrees","workspace_id":1,"dry_run":false,"branch":branch})
        )
        .is_err()
    );
    assert_eq!(fs::read(tree.path.join("pending"))?, b"keep");
    assert!(foreign.join("src.txt").exists());
    f.server.shutdown()?;
    Ok(())
}

#[test]
fn task_ref_cannot_alias_main_even_at_the_same_commit() -> Test {
    let mut f = Fixture::new()?;
    let tree = f.tree(false)?;
    let prompt = f.propose(&tree)?;
    let head = git(&f.repo, &["rev-parse", "HEAD"])?;
    let task_ref = format!("refs/heads/{}", tree.branch);
    git(&f.repo, &["symbolic-ref", &task_ref, "refs/heads/main"])?;
    assert!(f.request(preflight(&tree)).is_err());
    assert_eq!(f.preview()?["candidates"][0]["status"], "Unverified");
    assert!(f.approve(&prompt).is_err());
    assert_eq!(git(&f.repo, &["rev-parse", "HEAD"])?, head);
    assert!(tree.path.join("src.txt").exists());
    f.server.shutdown()?;
    Ok(())
}

#[test]
fn cursor_is_exclusive_and_staged_only_changes_prevent_pruning() -> Test {
    let mut f = Fixture::new()?;
    let first = f.tree(false)?;
    let second = f.tree(false)?;
    let (a, b) = if first.branch < second.branch {
        (first, second)
    } else {
        (second, first)
    };
    let page =
        f.request(json!({"type":"ListWorkspaceWorktrees","workspace_id":1,"after":a.branch}))?;
    assert_eq!(page["worktrees"].as_array().ok_or("worktrees")?.len(), 1);
    assert_eq!(page["worktrees"][0]["branch"], b.branch);
    assert!(page["next_after"].is_null());
    let prompt = f.propose(&b)?;
    fs::write(b.path.join("src.txt"), "staged only\n")?;
    git(&b.path, &["add", "--", "src.txt"])?;
    fs::write(b.path.join("src.txt"), "base\n")?;
    let before = indices(&f.repo, &b.path)?;
    let page = f.request(
        json!({"type":"PruneStaleWorktrees","workspace_id":1,"after":a.branch,"dry_run":null}),
    )?;
    assert_eq!(page["candidates"][0]["status"], "Dirty");
    assert!(f.approve(&prompt).is_err());
    assert_eq!(indices(&f.repo, &b.path)?, before);
    assert_eq!(git(&b.path, &["show", ":src.txt"])?, "staged only");
    assert!(a.path.exists());
    f.server.shutdown()?;
    Ok(())
}
