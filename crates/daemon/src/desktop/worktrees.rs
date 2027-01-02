//! Workspace-scoped inventory and merge previews. A client can select a
//! registered turn or a generated branch, never a filesystem or Git path.
use super::{
    Desktop, GitRootIdentity, LocalGit, Path, Plan, Reply, Result, Worktree, rejected, stale,
    unavailable, valid_hash, validate_branch,
};
use crate::worktree::{self, Forecast};
use flint_core::NativeToolCancellationToken;
use flint_protocol::{MergeCheck, PruneCandidate, PruneStatus, WorkspaceWorktree};
use flint_storage::CheckoutRow as Entry;
use std::{
    fs::{self, File},
    io,
    time::{Duration, Instant},
};

fn invalid() -> flint_protocol::BackendError {
    rejected("无法核验工作树归属、Git 配置或提交，请刷新后重试")
}

fn open(entry: &Entry, repo: &Path, store: &Path, write: bool) -> Result<Worktree> {
    // A consumed discard or unresolved Git intent is not an invitation
    // to follow a replacement at the retired checkout path.
    let reviewed = entry.expected.as_deref().ok_or_else(invalid)?;
    let expected = write.then_some(reviewed);
    Worktree::inspect_record(
        repo,
        store,
        &entry.record,
        expected,
        &NativeToolCancellationToken::default(),
    )
    .map_err(|_| invalid())
}

pub(super) fn target(
    git: &LocalGit,
    repo: &Path,
    requested: Option<&str>,
) -> Result<(String, String)> {
    let mut names = Vec::new();
    if let Some(name) = requested {
        validate_branch(name)?;
        names.push(name.to_owned());
    } else {
        // Only use a locally available default. Never contact a remote.
        let sym = git
            .read(
                repo,
                &[
                    "for-each-ref",
                    "--format=%(symref)",
                    "--",
                    "refs/remotes/origin/HEAD",
                ],
            )
            .map_err(|_| invalid())?;
        if let Some(name) = sym.strip_prefix("refs/remotes/origin/") {
            validate_branch(name)?;
            names.push(name.into());
        }
        names.extend(["main".into(), "master".into()]);
        if let Some(current) = worktree::current_branch(repo) {
            names.push(current);
        }
    }
    for name in names {
        validate_branch(&name)?;
        let reference = format!("refs/heads/{name}");
        let rows = git
            .read(
                repo,
                &[
                    "for-each-ref",
                    "--format=%(refname)%00%(objectname)%00%(symref)",
                    "--",
                    &reference,
                ],
            )
            .map_err(|_| invalid())?;
        for row in rows.lines() {
            let mut fields = row.split('\0');
            if fields.next() == Some(reference.as_str())
                && let Some(hash) = fields.next().filter(|oid| valid_hash(oid))
                && fields.next() == Some("")
                && fields.next().is_none()
            {
                return Ok((name, hash.into()));
            }
        }
    }
    Err(rejected("目标本地分支不存在"))
}

fn project(
    tree: Worktree,
    store: &Path,
    head: &str,
    path: Option<&str>,
    git: &LocalGit,
    cancelled: &dyn Fn() -> bool,
) -> Result<Forecast> {
    let _guard = GitRootIdentity::checkout(tree.root())
        .and_then(|id| id.lock())
        .map_err(|_| invalid())?;
    tree.forecast(head, path, store, git.deadline, cancelled)
        .map_err(|_| rejected("无法安全完成合入预检，请检查 Git 版本、分支、索引与变更规模"))
}

impl Desktop {
    pub(in crate::desktop) fn create_worktree_session(
        &self,
        workspace: u32,
        base: Option<String>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Reply> {
        let repo = self.git_root(workspace)?;
        let _guard = GitRootIdentity::repository(&repo)
            .and_then(|id| id.lock())
            .map_err(|_| invalid())?;
        let git = LocalGit::new(&repo).map_err(|_| invalid())?;
        let (_, head) = target(&git, &repo, base.as_deref())?;
        if cancelled() {
            return Err(stale());
        }
        let db = &self.owner.history;
        let session = db.create_chat_in(Some(workspace)).map_err(unavailable)?;
        if Worktree::provision_desktop(
            &repo,
            &self.owner.store,
            db,
            (&session.session_id, ""),
            &NativeToolCancellationToken::default(),
            None,
            Some(&head),
        )
        .is_err()
        {
            // Keep interrupted Git reservations for inspection like deleted chats.
            db.delete_session(self.chat_id(&session.session_id)?)
                .map_err(unavailable)?;
            return Err(rejected(
                "隔离任务创建失败，请检查工作区、项目规则与 Git 状态",
            ));
        }
        Ok(Reply::Created { session })
    }

    pub(super) fn inventory(
        &self,
        workspace: u32,
        repo: &Path,
        after: Option<&str>,
        branch: Option<&str>,
    ) -> Result<(Vec<Entry>, bool)> {
        if after.is_some_and(|b| !worktree::task_branch(b))
            || branch.is_some_and(|b| !worktree::task_branch(b) || after.is_some())
        {
            return Err(invalid());
        }
        let store = &self.owner.store;
        let pool = worktree::desktop_pool(store);
        match fs::symlink_metadata(&pool) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((vec![], false)),
            Ok(m) if m.is_dir() && fs::canonicalize(&pool).map_err(unavailable)? == pool => {}
            _ => return Err(invalid()),
        }
        let _pool =
            private_fs::PrivateDir::open(dunce::simplified(&pool)).map_err(|_| invalid())?;
        let (mut entries, more) = self
            .owner
            .history
            .workspace_checkouts(workspace, repo.to_str().ok_or_else(invalid)?, after, branch)
            .map_err(unavailable)?;
        for entry in &mut entries {
            let record = &entry.record;
            worktree::verify_registration(repo, store, record).map_err(|_| invalid())?;
            if let Some(owner) = &mut entry.owner {
                worktree::verify_binding(repo, store, &owner.session, &owner.turn, record)
                    .map_err(|_| invalid())?;
                owner.active |= self.compactions.running(&owner.session)
                    || self
                        .active
                        .get(&owner.session)
                        .map(|backend| backend.busy())
                        .transpose()
                        .map_err(unavailable)?
                        .unwrap_or(false);
            }
        }
        Ok((entries, more))
    }

    pub(in crate::desktop) fn preflight_worktree(
        &self,
        workspace_id: u32,
        session_id: String,
        turn_id: String,
        target_branch: Option<String>,
        file: Option<(String, String, String)>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Reply> {
        let repo = self.git_root(workspace_id)?;
        let db = &self.owner.history;
        let store = &self.owner.store;
        if db
            .chat_workspace(self.chat_id(&session_id)?)
            .map_err(unavailable)?
            != Some(workspace_id)
        {
            return Err(invalid());
        }
        let record = db
            .desktop_worktree(&session_id, &turn_id)
            .map_err(unavailable)?
            .ok_or_else(invalid)?;
        db.reviewed_git_head(&session_id, &turn_id)
            .map_err(|_| invalid())?;
        worktree::verify_binding(&repo, store, &session_id, &turn_id, &record)
            .map_err(|_| invalid())?;
        let _repo = GitRootIdentity::repository(&repo)
            .and_then(|id| id.lock())
            .map_err(|_| invalid())?;
        let git = LocalGit::new(&repo).map_err(|_| invalid())?;
        let (target_branch, target_head) = target(&git, &repo, target_branch.as_deref())?;
        let tree = Worktree::inspect_record(
            &repo,
            store,
            &record,
            None,
            &NativeToolCancellationToken::default(),
        )
        .map_err(|_| invalid())?;
        if let Some((_, source, expected)) = &file
            && (expected != &target_head || source != tree.tip())
        {
            return Err(stale());
        }
        let result = project(
            tree,
            store,
            &target_head,
            file.as_ref().map(|f| f.0.as_str()),
            &git,
            cancelled,
        )?;
        if target(&git, &repo, Some(&target_branch))?.1 != target_head {
            return Err(stale());
        }
        if let Some((path, _, _)) = file {
            return Ok(Reply::WorktreeFileDiff {
                session_id,
                turn_id,
                path,
                diff: result.diff.ok_or_else(invalid)?,
            });
        }
        Ok(Reply::WorktreeMergePreflight {
            workspace_id,
            session_id,
            turn_id,
            branch: record.branch,
            target_branch,
            target_head,
            merge_base: result.merge_base,
            stats: result.stats,
            merge_check: result.merge_check,
            conflicts: result.conflicts,
            files: result.files,
        })
    }

    pub(in crate::desktop) fn list_worktrees(
        &self,
        workspace_id: u32,
        after: Option<String>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Reply> {
        let repo = self.git_root(workspace_id)?;
        let _repo = GitRootIdentity::repository(&repo)
            .and_then(|id| id.lock())
            .map_err(|_| invalid())?;
        let git = LocalGit::new(&repo).map_err(|_| invalid())?;
        let (target_branch, target_head) = target(&git, &repo, None)?;
        let mut worktrees = Vec::new();
        let store = &self.owner.store;
        let entries = self.inventory(workspace_id, &repo, after.as_deref(), None)?;
        let next_after = page(entries, &git, cancelled, |entry| {
            let result = open(entry, &repo, store, false)
                .and_then(|tree| project(tree, store, &target_head, None, &git, cancelled));
            let (stats, merge_check) = match result {
                Ok(result) => (Some(result.stats), result.merge_check),
                Err(_) => (None, MergeCheck::Unavailable),
            };
            let owner = entry.owner.as_ref();
            worktrees.push(WorkspaceWorktree {
                branch: entry.record.branch.clone(),
                base_commit: entry.record.base_commit.clone(),
                session_id: owner.map(|o| o.session.clone()),
                title: owner.map(|o| o.title.clone()),
                turn_id: owner.filter(|o| !o.turn.is_empty()).map(|o| o.turn.clone()),
                active: owner.is_some_and(|o| o.active),
                stats,
                merge_check,
            });
        })?;
        Ok(Reply::WorkspaceWorktrees {
            workspace_id,
            target_branch,
            target_head,
            worktrees,
            next_after,
        })
    }
}

// Keep the shared history worker inside its five-second IPC budget.
fn page(
    (entries, more): (Vec<Entry>, bool),
    git: &LocalGit,
    cancelled: &dyn Fn() -> bool,
    mut visit: impl FnMut(&Entry),
) -> Result<Option<String>> {
    let mut last = None;
    for entry in &entries {
        if cancelled() {
            return Err(stale());
        }
        if last.is_some() && Instant::now() + Duration::from_millis(650) >= git.deadline {
            return Ok(last);
        }
        last = Some(entry.record.branch.clone());
        if !matches!(fs::symlink_metadata(&entry.record.checkout), Err(e) if e.kind() == io::ErrorKind::NotFound)
        {
            visit(entry);
        }
    }
    Ok(if more { last } else { None })
}

fn candidate(
    entry: &Entry,
    repo: &Path,
    store: &Path,
    git: &LocalGit,
    cancelled: &dyn Fn() -> bool,
) -> std::result::Result<Worktree, PruneStatus> {
    if entry.owner.as_ref().is_some_and(|o| o.active) {
        return Err(PruneStatus::Active);
    }
    let tree = open(entry, repo, store, true).map_err(|_| PruneStatus::Unverified)?;
    let _checkout = GitRootIdentity::checkout(tree.root())
        .and_then(|id| id.lock())
        .map_err(|_| PruneStatus::Unverified)?;
    let status = tree
        .prune_status(store, git.deadline, cancelled)
        .map_err(|_| PruneStatus::Unverified)?;
    if status != PruneStatus::Eligible {
        return Err(status);
    }
    if entry.owner.as_ref().is_some_and(|o| !o.completed) {
        return Err(PruneStatus::Incomplete);
    }
    Ok(tree)
}

impl Desktop {
    pub(in crate::desktop) fn prune_preview(
        &self,
        workspace_id: u32,
        branch: Option<String>,
        after: Option<String>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Reply> {
        let repo = self.git_root(workspace_id)?;
        let _repo = GitRootIdentity::repository(&repo)
            .and_then(|id| id.lock())
            .map_err(|_| invalid())?;
        let git = LocalGit::new(&repo).map_err(|_| invalid())?;
        let entries = self.inventory(workspace_id, &repo, after.as_deref(), branch.as_deref())?;
        if branch.is_some() && entries.0.len() != 1 {
            return Err(invalid());
        }
        let mut candidates = Vec::new();
        let next_after = page(entries, &git, cancelled, |entry| {
            let status = candidate(entry, &repo, &self.owner.store, &git, cancelled)
                .err()
                .unwrap_or(PruneStatus::Eligible);
            candidates.push(PruneCandidate {
                branch: entry.record.branch.clone(),
                session_id: entry.owner.as_ref().map(|o| o.session.clone()),
                turn_id: entry
                    .owner
                    .as_ref()
                    .filter(|o| !o.turn.is_empty())
                    .map(|o| o.turn.clone()),
                status,
            });
        })?;
        Ok(Reply::WorktreePrunePreview {
            workspace_id,
            dry_run: true,
            candidates,
            next_after,
        })
    }

    // Built once to disclose the exact checkout, then rebuilt under the
    // ticket's path guards before consuming the single-use approval.
    pub(super) fn prune_plan(
        &self,
        workspace: u32,
        branch: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Plan> {
        let repo = self.git_root(workspace)?;
        let _repo = GitRootIdentity::repository(&repo)
            .and_then(|id| id.lock())
            .map_err(|_| invalid())?;
        let git = LocalGit::new(&repo).map_err(|_| invalid())?;
        let (entries, _) = self.inventory(workspace, &repo, None, Some(branch))?;
        let [entry] = entries.as_slice() else {
            return Err(invalid());
        };
        let tree =
            candidate(entry, &repo, &self.owner.store, &git, cancelled).map_err(|reason| {
                match reason {
                    PruneStatus::Active => rejected("会话仍在运行，不能回收"),
                    PruneStatus::Dirty => rejected("工作树含未提交、未跟踪或忽略文件，不能回收"),
                    PruneStatus::Incomplete => rejected("任务未完成，不能回收"),
                    PruneStatus::Locked => rejected("工作树已锁定或仍有 Git 操作，不能回收"),
                    _ => invalid(),
                }
            })?;
        let (session, turn) = entry
            .owner
            .as_ref()
            .map(|o| (o.session.clone(), o.turn.clone()))
            .unwrap_or_else(|| (format!("workspace-{workspace}"), branch.into()));
        let before = tree.tip().to_owned();
        let target = tree.root().to_str().ok_or_else(invalid)?.into();
        let arguments = vec![session.clone(), turn.clone(), branch.into(), before.clone()];
        Ok(Plan {
            git,
            repo,
            tree: Some(tree),
            session,
            turn,
            operation: "git_discard",
            target,
            arguments,
            before,
            commits: vec![],
            paths: vec![],
            binding: entry.record.base_commit.clone(),
            impact: "仅回收这棵干净的任务工作树，保留本地分支和提交。",
            risk: "将移除任务目录及其 Git 登记，此后不能在原位置撤销或恢复快照。",
        })
    }
}

impl Plan {
    pub(super) fn prune(
        &self,
        desktop: &Desktop,
        checkout: Option<Vec<File>>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(String, Option<String>)> {
        let tree = self.tree()?;
        let store = &desktop.owner.store;
        let _pool =
            flint_core::lock_directories(&worktree::desktop_pool(store)).map_err(|_| stale())?;
        let _idle = desktop
            .owner
            .history
            .restore_guard(&self.session)
            .map_err(|_| stale())?;
        // The final scan checks registration, configuration, both HEAD
        // identities and the live index again under the SQLite writer lock.
        if tree
            .prune_status(store, self.git.deadline, cancelled)
            .map_err(|_| stale())?
            != PruneStatus::Eligible
            || cancelled()
        {
            return Err(stale());
        }
        let target = dunce::simplified(tree.root()).to_str().ok_or_else(stale)?;
        // Windows needs the checkout share guards released for removal.
        // Never pass --force, never delete the branch, never prune other registrations.
        drop(checkout);
        self.write(&self.repo, &["worktree", "remove", "--", target], cancelled)?;
        Ok((self.before.clone(), None))
    }
}
