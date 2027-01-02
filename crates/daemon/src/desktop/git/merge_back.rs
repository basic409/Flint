//! Build the merge in the object database. The target ref is the last write.
use super::*;
use flint_protocol::{MergeCheck, MergeStrategy};

impl Plan {
    fn checked_out_here(&self, target: &str) -> Result<bool> {
        let here = self.current()? == target;
        let marker = format!("branch refs/heads/{target}");
        let worktrees = self.read(&self.repo, &["worktree", "list", "--porcelain", "-z"])?;
        if worktrees.split('\0').filter(|line| *line == marker).count() != usize::from(here) {
            return Err(rejected("目标分支已在其他工作树打开"));
        }
        if here {
            self.clean_main()?;
            // Do not trust a clean status if the real index hides local edits.
            let index = self.read(&self.repo, &["ls-files", "--stage", "-v", "-z", "--"])?;
            if index
                .split_terminator('\0')
                .any(|row| !row.starts_with("H 100"))
            {
                return Err(conflict());
            }
        }
        Ok(here)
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
        let here = self.checked_out_here(target_branch)?;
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
        self.reviewed_paths(desktop, cancelled)?;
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
        args.extend(review.files.into_iter().map(|f| f.path));
        self.target = self.repo.to_str().ok_or_else(stale)?.to_owned();
        self.before = target_head.clone();
        self.operation = "git_merge";
        self.binding = review.merged_tree;
        self.arguments = args;
        self.commits = commits;
        self.impact = match strategy {
            MergeStrategy::Squash => "压缩为一次提交，保留任务分支和工作树。",
            MergeStrategy::Merge => "创建双亲合并提交，保留任务提交历史和工作树。",
        };
        self.risk = if here {
            "目标分支和主工作区将一起更新，可能包含文件删除。"
        } else {
            "仅更新未检出的本地目标分支，可能包含文件删除。"
        };
        Ok(())
    }

    pub(super) fn publish_merge(
        &self,
        target: &str,
        strategy: MergeStrategy,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String> {
        let tree = self.tree()?;
        let old = &self.before;
        let tip = tree.tip();
        let merged = self.read(&self.repo, &["merge-tree", "--write-tree", "--", old, tip])?;
        if merged != self.binding || !valid_hash(&merged) {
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
        let here = self.checked_out_here(target)?;
        if !valid_hash(&next)
            || self.git.head(tree.root()).map_err(|_| stale())? != tip
            || worktrees::target(&self.git, &self.repo, Some(target))?.1 != *old
            || cancelled()
        {
            return Err(stale());
        }
        let reference = format!("refs/heads/{target}");
        // Never interrupt a checkout half way through on IPC disconnect. Two-tree
        // read-tree refuses untracked collisions, including ignored files. No
        // MERGE_HEAD, conflict entries, reset --hard, or automatic stashing.
        let run = |args: &[&str]| {
            crate::worktree::git_process(&self.repo, args, Duration::from_secs(30), &|| false, None)
                .map_err(|_| conflict())
        };
        let checkout = |from: &str, to: &str| run(&["read-tree", "-m", "-u", from, to]);
        if here {
            run(&["read-tree", "--dry-run", "-m", "-u", old, &next])?;
            checkout(old, &next)?;
        }
        if let Err(error) = run(&["update-ref", "--no-deref", &reference, &next, old]) {
            if here {
                checkout(&next, old)
                    .map_err(|_| rejected("目标分支未更新，无法安全恢复文件，请人工核对工作区"))?;
            }
            return Err(error);
        }
        Ok(next)
    }
}
