use super::*;
use flint_core::NativeTools;
use flint_storage::History;
use std::fs::{self, File};

fn rule(path: &str) -> bool {
    ["AGENTS.md", ".gitignore", ".flint/rules.md"]
        .iter()
        .any(|p| path.eq_ignore_ascii_case(p))
}

fn conflict() -> flint_protocol::BackendError {
    rejected("工作区有变更、未完成的 Git 操作或分支冲突，已停止，请先人工处理")
}

#[path = "merge_back.rs"]
mod merge_back;

impl Plan {
    fn current(&self) -> Result<String> {
        let reference = self.read(&self.repo, &["symbolic-ref", "HEAD"])?;
        let name = reference.strip_prefix("refs/heads/").ok_or_else(conflict)?;
        validate_branch(name)?;
        Ok(name.to_owned())
    }

    fn clean_main(&self) -> Result<()> {
        if !self.git.clean(&self.repo).map_err(|_| conflict())? {
            return Err(conflict());
        }
        self.no_in_progress(&self.repo)
    }

    fn no_in_progress(&self, root: &Path) -> Result<()> {
        let dir = fs::canonicalize(self.read(root, &["rev-parse", "--absolute-git-dir"])?)
            .map_err(|_| conflict())?;
        if !dir.starts_with(self.repo.join(".git")) {
            return Err(conflict());
        }
        for name in [
            "MERGE_HEAD",
            "REVERT_HEAD",
            "CHERRY_PICK_HEAD",
            "rebase-apply",
            "rebase-merge",
            "sequencer",
            "BISECT_LOG",
            "index.lock",
        ] {
            if !matches!(fs::symlink_metadata(dir.join(name)),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
            {
                return Err(conflict());
            }
        }
        Ok(())
    }

    pub(super) fn switch(&mut self, branch: &str, create: bool) -> Result<()> {
        validate_branch(branch)?;
        self.clean_main()?;
        let from = self.current()?;
        let full = format!("refs/heads/{branch}");
        let matches = self.read(
            &self.repo,
            &[
                "for-each-ref",
                "--format=%(refname)%00%(objectname)%00%(worktreepath)",
                &full,
            ],
        )?;
        let dest = if create {
            if !matches.is_empty() {
                return Err(conflict());
            }
            self.before.to_owned()
        } else {
            let mut parts = matches.split('\0');
            if parts.next() != Some(full.as_str()) {
                return Err(conflict());
            }
            let hash = parts
                .next()
                .filter(|v| valid_hash(v))
                .ok_or_else(conflict)?;
            if parts.next() != Some("") || parts.next().is_some() {
                return Err(conflict());
            }
            hash.to_owned()
        };
        self.operation = "git_switch";
        self.arguments = vec![from, self.before.to_owned(), branch.into(), dest];
        self.impact = if create {
            "从当前提交新建并切换本地分支"
        } else {
            "切换本地分支并更新主工作区"
        };
        self.risk = "将按目标提交更新或移除受版本控制的文件，不覆盖未提交或忽略文件。";
        Ok(())
    }

    fn changes(&self, discard: bool) -> Result<Vec<String>> {
        let root = self.tree()?.root();
        self.no_in_progress(root)?;
        let mut args = vec![
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ];
        if discard {
            // A clean status alone is insufficient for recursive removal.
            // Lowercase tags are assume-unchanged, S is skip-worktree.
            let index = self.read(root, &["ls-files", "-v", "-z"])?;
            if index
                .split_terminator('\0')
                .any(|entry| !entry.starts_with("H "))
            {
                return Err(rejected("索引存在可能隐藏文件改动的标记，不能安全清理"));
            }
            args.push("--ignored=matching");
        }
        let status = self.read(root, &args)?;
        let mut paths = Vec::new();
        for line in status.split_terminator('\0') {
            if !matches!(line.get(..3), Some(" M " | " D " | "?? ")) {
                return Err(rejected(
                    "工作树含暂存、冲突、忽略文件或不支持的变更，请先人工处理",
                ));
            }
            let path = &line[3..];
            if path.is_empty()
                || path.ends_with('/')
                || path.chars().any(char::is_control)
                || path.contains('\\')
                || path.contains(':')
                || paths.len() >= 36
            {
                return Err(conflict());
            }
            if discard || !rule(path) {
                paths.push(path.to_owned());
            }
        }
        Ok(paths)
    }

    fn checked_paths(
        &self,
        desktop: &Desktop,
        discard: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<String>> {
        let paths = self.changes(discard)?;
        if paths.iter().any(|p| !rule(p)) {
            let native = NativeTools::open(
                self.tree()?.root(),
                History::read_only(&desktop.owner.store).map_err(unavailable)?,
            )
            .map_err(|_| stale())?;
            let (_, files) = native
                .check_worktree_files(&self.session, &self.turn, cancelled, self.git.deadline)
                .map_err(|_| rejected("无法核验本轮文件快照"))?;
            if files.iter().any(|f| !f.matches)
                || paths.iter().any(|path| {
                    !rule(path)
                        && !files
                            .iter()
                            .any(|file| file.path.replace('\\', "/") == *path)
                })
            {
                return Err(rejected("工作树含外部修改或未登记的文件，请重新核对"));
            }
        }
        Ok(paths)
    }

    fn stamp(
        &self,
        store: &Path,
        save: Option<&str>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String> {
        let db = if save.is_some() {
            History::open(store)
        } else {
            History::read_only(store)
        }
        .map_err(unavailable)?;
        let record = save
            .map(|id| {
                db.permission_request(id)
                    .map_err(unavailable)?
                    .ok_or_else(stale)
            })
            .transpose()?;
        let mut native = NativeTools::open(self.tree()?.root(), db).map_err(|_| stale())?;
        let digest = native
            .worktree_stamp(&self.paths, record.as_ref(), cancelled, self.git.deadline)
            .map_err(|_| rejected("工作树文件身份或快照不可用"))?;
        Ok(blake3::Hash::from(digest).to_hex().to_string())
    }

    pub(super) fn commit(
        &mut self,
        desktop: &Desktop,
        message: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        if message.trim().is_empty()
            || message.len() > 4096
            || message.chars().any(|c| c.is_control() && c != '\n')
            || super::super::redact_git_subject(message) != message
        {
            return Err(rejected("提交信息为空、过长或可能包含敏感信息"));
        }
        self.paths = self.checked_paths(desktop, false, cancelled)?;
        if self.paths.is_empty() {
            return Err(rejected("本轮没有可提交的文件"));
        }
        self.binding = self.stamp(&desktop.owner.store, None, cancelled)?;
        self.operation = "git_commit";
        self.arguments = vec![
            self.session.to_owned(),
            self.turn.to_owned(),
            self.tree()?.branch().into(),
            self.before.to_owned(),
            message.into(),
        ];
        self.arguments.extend_from_slice(&self.paths);
        self.impact = "仅提交本轮已核验的文件，排除同步规则文件。";
        self.risk = "将更新任务分支和索引，提交后需通过 Git 撤回。";
        Ok(())
    }

    fn reviewed_paths(&self, desktop: &Desktop, cancelled: &dyn Fn() -> bool) -> Result<String> {
        let tree = self.tree()?;
        let native = NativeTools::open(
            tree.root(),
            History::read_only(&desktop.owner.store).map_err(unavailable)?,
        )
        .map_err(|_| stale())?;
        let (_, files) = native
            .check_worktree_files(&self.session, &self.turn, cancelled, self.git.deadline)
            .map_err(|_| stale())?;
        if files.iter().any(|file| !file.matches) {
            return Err(stale());
        }
        self.read(
            &self.repo,
            &["merge-base", "--is-ancestor", tree.base(), tree.tip()],
        )?;
        let changed = self.read(
            &self.repo,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--name-only",
                "-z",
                tree.base(),
                tree.tip(),
                "--",
            ],
        )?;
        if changed.is_empty()
            || changed
                .split_terminator('\0')
                .any(|p| rule(p) || !files.iter().any(|f| f.path.replace('\\', "/") == p))
        {
            return Err(stale());
        }
        Ok(changed)
    }

    pub(super) fn merge(
        &mut self,
        desktop: &Desktop,
        target: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        validate_branch(target)?;
        self.clean_main()?;
        let tree = self.tree()?;
        if self.current()? != target
            || self.git.head(&self.repo).map_err(|_| conflict())? != tree.base()
            || self.before == tree.base()
            || !self.changes(false)?.is_empty()
        {
            return Err(rejected(
                "目标分支、基准提交或工作树状态不匹配，不能快进合并",
            ));
        }
        let changed = self.reviewed_paths(desktop, cancelled)?;
        let args = vec![
            self.session.to_owned(),
            self.turn.to_owned(),
            tree.branch().into(),
            tree.tip().into(),
            target.into(),
            tree.base().into(),
        ];
        let commits =
            commits(&self.git, &self.repo, tree.base(), tree.tip()).map_err(|_| stale())?;
        self.target = self.repo.to_str().ok_or_else(stale)?.to_owned();
        self.before = self.tree()?.base().to_owned();
        self.operation = "git_merge";
        self.arguments = args;
        self.arguments
            .extend(changed.split_terminator('\0').map(str::to_owned));
        self.commits = commits;
        self.impact = "仅快进合并至主工作区当前分支，保留任务工作树。";
        self.risk = "主工作区将应用这些提交中的文件变更与删除，冲突时停止。";
        Ok(())
    }

    pub(super) fn discard(
        &mut self,
        desktop: &Desktop,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        self.paths = self.checked_paths(desktop, true, cancelled)?;
        self.binding = self.stamp(&desktop.owner.store, None, cancelled)?;
        let tree = self.tree()?;
        let args = vec![
            self.session.to_owned(),
            self.turn.to_owned(),
            tree.branch().into(),
            self.before.to_owned(),
        ];
        self.commits =
            commits(&self.git, &self.repo, tree.base(), tree.tip()).map_err(|_| stale())?;
        self.operation = "git_discard";
        self.arguments = args;
        self.arguments.extend_from_slice(&self.paths);
        self.impact = "清理指定任务工作树及专属分支，保留提交恢复引用与未提交文件快照。";
        self.risk = "任务目录将被删除，包括列出的未提交文件和规则副本。不会删除主工作区。";
        Ok(())
    }

    pub(super) fn apply(
        &self,
        command: &Cmd,
        id: &str,
        checkout: Option<Vec<File>>,
        cancelled: &dyn Fn() -> bool,
        store: &Path,
    ) -> Result<(String, Option<String>)> {
        let run = |root: &Path, args: &[&str]| self.write(root, args, cancelled);
        let head = match command {
            Cmd::GitSwitchBranch { branch, create, .. } => {
                self.clean_main()?;
                if self.current()? != self.arguments[0]
                    || self.git.head(&self.repo).map_err(|_| stale())? != self.before
                {
                    return Err(stale());
                }
                let mut args = vec!["switch", "--no-guess", "--no-overwrite-ignore"];
                if *create {
                    args.extend(["--no-track", "-c"]);
                }
                args.push(branch);
                run(&self.repo, &args)?;
                let new = self.git.head(&self.repo).map_err(|_| stale())?;
                if self.current()? != *branch || new != self.arguments[3] {
                    return Err(stale());
                }
                new
            }
            Cmd::WorktreeCommit { message, .. } => {
                let tree = self.tree()?;
                let root = tree.root();
                if self.git.head(root).map_err(|_| stale())? != self.before
                    || self.changes(false)? != self.paths
                    || self.stamp(store, None, cancelled)? != self.binding
                {
                    return Err(stale());
                }
                let mut add = vec!["--literal-pathspecs", "add", "--"];
                add.extend(self.paths.iter().map(String::as_str));
                run(root, &add)?;
                if self.stamp(store, None, cancelled)? != self.binding {
                    return Err(stale());
                }
                let mut args = vec![
                    "--literal-pathspecs",
                    "-c",
                    "user.name=Flint Dev",
                    "-c",
                    "user.email=flint-dev@local.invalid",
                    "commit",
                    "--only",
                    "--no-gpg-sign",
                    "--quiet",
                    "--cleanup=verbatim",
                    "-m",
                    message,
                    "--",
                ];
                args.extend(self.paths.iter().map(String::as_str));
                run(root, &args)?;
                let new = self.git.head(root).map_err(|_| stale())?;
                if self.read(root, &["rev-parse", "HEAD^"])? != self.before
                    || self.read(root, &["symbolic-ref", "HEAD"])?
                        != format!("refs/heads/{}", tree.branch())
                {
                    return Err(stale());
                }
                new
            }
            Cmd::MergeWorktreeBack {
                target_branch,
                strategy,
                ..
            } => self.publish_merge(target_branch, *strategy, store, cancelled)?,
            Cmd::WorktreeMerge { target_branch, .. } => {
                let tip = self.tree()?.tip();
                if self.current()? != *target_branch
                    || self.git.head(&self.repo).map_err(|_| stale())? != self.before
                {
                    return Err(conflict());
                }
                run(
                    &self.repo,
                    &[
                        "merge",
                        "--ff-only",
                        "--no-autostash",
                        "--no-overwrite-ignore",
                        "--no-edit",
                        "--no-gpg-sign",
                        tip,
                    ],
                )?;
                let head = self.git.head(&self.repo).map_err(|_| stale())?;
                if head != tip {
                    return Err(conflict());
                }
                head
            }
            Cmd::WorktreeDiscard { confirm: true, .. } => {
                let tree = self.tree()?;
                if self.changes(true)? != self.paths
                    || self.stamp(store, Some(id), cancelled)? != self.binding
                {
                    return Err(stale());
                }
                let reference = format!(
                    "refs/flint/recovery/{}",
                    id.strip_prefix("git:").ok_or_else(stale)?
                );
                run(&self.repo, &["update-ref", &reference, tree.tip(), ""])?;
                let target = dunce::simplified(tree.root()).to_str().ok_or_else(stale)?;
                let mut args = vec!["worktree", "remove"];
                // Only the disclosed, snapshotted dirty checkout can require this.
                if !self.paths.is_empty() {
                    args.push("--force");
                }
                args.extend(["--", target]);
                if self.git.head(tree.root()).map_err(|_| stale())? != tree.tip()
                    || self.changes(true)? != self.paths
                    || self.stamp(store, None, cancelled)? != self.binding
                {
                    return Err(stale());
                }
                // Windows won't remove a directory while our no-delete share guards are held.
                drop(checkout);
                run(&self.repo, &args)?;
                run(
                    &self.repo,
                    &[
                        "update-ref",
                        "-d",
                        &format!("refs/heads/{}", tree.branch()),
                        tree.tip(),
                    ],
                )?;
                tree.tip().into()
            }
            Cmd::GitPush { target_branch, .. } => {
                return self.push(target_branch, store, cancelled);
            }
            _ => return Err(stale()),
        };
        Ok((head, None))
    }
}
