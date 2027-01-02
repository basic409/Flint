//! Build the merge in the object database. The target ref is the last write.
use super::*;
use flint_protocol::{MergeCheck, MergeStrategy};
use std::io::{BufRead, BufReader, Write};
use std::process::Stdio;

impl Plan {
    fn merge_checkout(
        &self,
        target: &str,
        store: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String> {
        let current = self.current()?;
        let here = current == target;
        let marker = format!("branch refs/heads/{target}");
        let worktrees = self.read(&self.repo, &["worktree", "list", "--porcelain", "-z"])?;
        if worktrees.split('\0').filter(|line| *line == marker).count() != usize::from(here) {
            return Err(rejected("目标分支已在其他工作树打开"));
        }
        // Even a ref-only merge requires a clean primary checkout.
        self.clean_main()?;
        let index = self.read(&self.repo, &["ls-files", "--stage", "-v", "-z", "--"])?;
        if index
            .split_terminator('\0')
            .any(|row| !row.starts_with("H 100"))
        {
            return Err(conflict());
        }
        crate::worktree::verify_clean_checkout(
            &self.repo,
            &self.git.head(&self.repo).map_err(|_| stale())?,
            store,
            self.git.deadline,
            cancelled,
        )
        .map_err(|_| conflict())?;
        Ok(current)
    }

    pub(in crate::desktop::git) fn merge_back(
        &mut self,
        desktop: &Desktop,
        cmd: &Cmd,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let Cmd::MergeWorktreeBack {
            workspace_id,
            target_branch,
            target_head,
            source_head,
            strategy,
            ..
        } = cmd
        else {
            return Err(stale());
        };
        let tree = self.tree()?;
        if desktop.git_root(*workspace_id)? != self.repo
            || tree.tip() != source_head
            || worktrees::target(&self.git, &self.repo, Some(target_branch))?.1 != *target_head
        {
            return Err(stale());
        }
        let (entries, _) =
            desktop.inventory(*workspace_id, &self.repo, None, Some(tree.branch()))?;
        if !matches!(entries.as_slice(),[entry] if entry.owner.as_ref().is_some_and(|o| o.completed && !o.active && o.session == self.session && o.turn == self.turn))
        {
            return Err(rejected("请等待任务完成后再合入"));
        }
        let current = self.merge_checkout(target_branch, &desktop.owner.store, cancelled)?;
        self.no_in_progress(tree.root())?;
        let _guard = GitRootIdentity::checkout(tree.root())
            .and_then(|id| id.lock())
            .map_err(|_| stale())?;
        let review = tree
            .forecast(
                target_head,
                None,
                &desktop.owner.store,
                self.git.deadline,
                cancelled,
            )
            .map_err(|_| stale())?;
        if review.merge_check != MergeCheck::Clean || !review.conflicts.is_empty() {
            return Err(conflict());
        }
        if review.stats.dirty_files != 0 {
            return Err(rejected("请在 Git 面板提交工作树变更，再重新预检"));
        }
        if review.stats.ahead == 0
            || review.files.is_empty()
            || review.merged_tree
                == self.read(
                    &self.repo,
                    &["rev-parse", &format!("{target_head}^{{tree}}")],
                )?
        {
            return Err(rejected("没有需要合入的新变更"));
        }
        let reviewed = self.reviewed_paths(desktop, cancelled)?;
        if review
            .files
            .iter()
            .any(|f| !reviewed.split_terminator('\0').any(|p| p == f.path))
        {
            return Err(rejected("预检包含未经本轮审阅的文件，请核对基准分支"));
        }
        let commits =
            commits(&self.git, &self.repo, target_head, source_head).map_err(|_| stale())?;
        if commits.len() != review.stats.ahead as usize {
            return Err(stale());
        }
        let mut args = vec![
            self.session.clone(),
            self.turn.clone(),
            tree.branch().into(),
            source_head.clone(),
            target_branch.clone(),
            target_head.clone(),
            format!("{strategy:?}"),
            commits.len().to_string(),
            review.files.len().to_string(),
            review.stats.insertions.to_string(),
            review.stats.deletions.to_string(),
        ];
        self.paths = review.files.into_iter().map(|f| f.path).collect();
        args.extend(self.paths.iter().cloned());
        self.target = self.repo.to_str().ok_or_else(stale)?.to_owned();
        self.before = target_head.clone();
        self.operation = "git_merge";
        self.binding = format!("{current} {}", review.merged_tree);
        self.arguments = args;
        self.commits = commits;
        self.impact = match strategy {
            MergeStrategy::Squash => "压缩为一次提交，保留任务分支和工作树。",
            MergeStrategy::Merge => "创建双亲合并提交，保留任务提交历史和工作树。",
        };
        self.risk = if current == *target_branch {
            "目标分支和主工作区将一起更新，可能包含文件删除。"
        } else {
            "仅更新未检出的本地目标分支，可能包含文件删除。"
        };
        Ok(())
    }

    // A rename on the target can redirect a clean merge to an undisclosed
    // path. Also, read-tree can silently overwrite ignored files on addition.
    fn verify_destinations(&self, next: &str, here: bool) -> Result<()> {
        let changes = self.read(
            &self.repo,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--name-status",
                "-z",
                &self.before,
                next,
                "--",
            ],
        )?;
        let mut records = changes.split_terminator('\0');
        while let Some(kind) = records.next() {
            let path = records.next().ok_or_else(stale)?;
            if !self.paths.iter().any(|p| p == path) || !matches!(kind, "A" | "M" | "D") {
                return Err(stale());
            }
            if !here {
                continue;
            }
            let dest = self.repo.join(path);
            let mut parent = dest.parent().ok_or_else(stale)?;
            while parent != self.repo {
                match fs::symlink_metadata(parent) {
                    Ok(m) if m.is_dir() && fs::canonicalize(parent).is_ok_and(|p| p == parent) => {
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        parent = parent.parent().ok_or_else(stale)?
                    }
                    _ => return Err(conflict()),
                }
            }
            match fs::symlink_metadata(&dest) {
                Err(e) if kind == "A" && e.kind() == std::io::ErrorKind::NotFound => {}
                Ok(m)
                    if kind != "A"
                        && m.is_file()
                        && fs::canonicalize(&dest).is_ok_and(|p| p == dest) =>
                {
                    // Refuse a sharing violation before read-tree can update
                    // any earlier file in the same checkout.
                    #[cfg(windows)]
                    {
                        use std::os::windows::fs::OpenOptionsExt;
                        use windows_sys::Win32::Storage::FileSystem::{
                            DELETE, FILE_FLAG_OPEN_REPARSE_POINT,
                        };
                        File::options()
                            .access_mode(DELETE)
                            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                            .open(&dest)
                            .map_err(|_| conflict())?;
                    }
                }
                _ => return Err(conflict()),
            }
        }
        Ok(())
    }

    pub(super) fn publish_merge(
        &self,
        target: &str,
        strategy: MergeStrategy,
        store: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String> {
        let tree = self.tree()?;
        let _admin = crate::worktree::guard_git_writes(&self.repo, target).map_err(|_| stale())?;
        let old = &self.before;
        let tip = tree.tip();
        let merged = self.read(&self.repo, &["merge-tree", "--write-tree", "--", old, tip])?;
        let current = self.current()?;
        if !valid_hash(&merged) || format!("{current} {merged}") != self.binding {
            return Err(stale());
        }
        let message = format!("{strategy:?} {} into {target}", tree.branch());
        let mut args = vec![
            "-c",
            "user.name=Flint Dev",
            "-c",
            "user.email=flint-dev@local.invalid",
            "commit-tree",
            "--no-gpg-sign",
            &merged,
            "-p",
            old,
        ];
        if strategy == MergeStrategy::Merge {
            args.extend(["-p", tip]);
        }
        args.extend(["-m", &message]);
        let next = self.read(&self.repo, &args)?;
        if !valid_hash(&next) || cancelled() {
            return Err(stale());
        }
        // prepare checks both OIDs and holds the ref locks until commit or EOF.
        // Git implicitly locks HEAD when updating its referent. For a ref-only
        // merge verify the symbolic HEAD separately to exclude a concurrent switch.
        let here = current == target;
        let mut commands = format!(
            "start\nverify refs/heads/{} {tip}\nupdate refs/heads/{target} {next} {old}\n",
            tree.branch()
        );
        if !here {
            commands.push_str(&format!("symref-verify HEAD refs/heads/{current}\n"));
        }
        commands.push_str("prepare\n");
        let mut refs = crate::worktree::git_command(&self.repo)
            .args([
                "-c",
                "core.filesRefLockTimeout=500",
                "update-ref",
                "--stdin",
                "--no-deref",
            ])
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|_| conflict())?;
        let mut checked_out = false;
        // Neither cancellation nor the read deadline may interrupt a live checkout.
        let checkout = |from: &str, to: &str| {
            crate::worktree::git_command(&self.repo)
                .args(["read-tree", "-m", "-u", from, to])
                .status()
                .is_ok_and(|s| s.success())
        };
        let result = (|| {
            let mut input = refs.stdin.take().ok_or_else(conflict)?;
            let mut output = BufReader::new(refs.stdout.take().ok_or_else(conflict)?);
            input
                .write_all(commands.as_bytes())
                .map_err(|_| conflict())?;
            for expected in ["start: ok", "prepare: ok"] {
                let mut line = String::new();
                output.read_line(&mut line).map_err(|_| conflict())?;
                if line.trim_end() != expected {
                    return Err(conflict());
                }
            }
            tree.recheck(&flint_core::NativeToolCancellationToken::default())
                .map_err(|_| stale())?;
            self.no_in_progress(tree.root())?;
            if self.merge_checkout(target, store, cancelled)? != current
                || worktrees::target(&self.git, &self.repo, Some(target))?.1 != *old
                || !self.git.clean(tree.root()).map_err(|_| conflict())?
                || cancelled()
            {
                return Err(stale());
            }
            self.verify_destinations(&next, here)?;
            if here {
                self.read(
                    &self.repo,
                    &["read-tree", "--dry-run", "-m", "-u", old, &next],
                )?;
                if cancelled() {
                    return Err(stale());
                }
                checked_out = true;
                if !checkout(old, &next) {
                    return Err(conflict());
                }
                // A filesystem write error must not turn into a published ref.
                crate::worktree::git_process(
                    &self.repo,
                    &[
                        "--no-optional-locks",
                        "diff",
                        "--quiet",
                        "--no-ext-diff",
                        "--no-textconv",
                        &next,
                        "--",
                    ],
                    Duration::from_secs(30),
                    &|| false,
                    None,
                )
                .map_err(|_| conflict())?;
            }
            input.write_all(b"commit\n").map_err(|_| conflict())?;
            let mut line = String::new();
            output.read_line(&mut line).map_err(|_| conflict())?;
            if line.trim_end() != "commit: ok" {
                return Err(conflict());
            }
            Ok(())
        })();
        // Closing stdin aborts any prepared but uncommitted transaction.
        let status = refs.wait();
        if result.is_ok() && status.is_ok_and(|s| s.success()) {
            return Ok(next);
        }
        if checked_out {
            let actual = crate::worktree::git_process(
                &self.repo,
                &["rev-parse", "--verify", &format!("refs/heads/{target}")],
                Duration::from_secs(2),
                &|| false,
                None,
            );
            if actual.as_ref().is_ok_and(|oid| oid == &next) {
                return Ok(next);
            }
            if !actual.is_ok_and(|oid| oid == *old) || !checkout(&next, old) {
                return Err(rejected("无法安全恢复文件，请人工核对工作区"));
            }
        }
        Err(result.err().unwrap_or_else(conflict))
    }
}
