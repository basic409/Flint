//! Project a linked checkout into private Git state. All commands which
//! can refresh an index or write objects run with a disposable Git directory.
use super::{
    ExecutionError::Workspace, GitObjects, Result, Worktree, catalog, git_output, git_process,
    registered_admin,
};
use flint_core::worktree_cockpit as cockpit;
use flint_protocol::{MergeCheck, MergeFile, PruneStatus, WorktreeStats};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Instant,
};

pub(crate) struct Forecast {
    pub stats: WorktreeStats,
    pub merge_base: String,
    pub files: Vec<MergeFile>,
    pub merge_check: MergeCheck,
    pub conflicts: Vec<String>,
    pub diff: Option<String>,
    pub merged_tree: String,
}

struct Preview<'a> {
    tree: &'a Worktree,
    _admin_guard: Vec<fs::File>,
    scratch: tempfile::TempDir,
    index: PathBuf,
    index_digest: blake3::Hash,
    staged: String,
    deadline: Instant,
    cancelled: &'a dyn Fn() -> bool,
}

pub(super) const INDEX: &[&str] = &["ls-files", "--stage", "-v", "-z", "--"];

fn index_bytes(path: &Path) -> Result<Vec<u8>> {
    use io::Read;
    const LIMIT: usize = 32 * 1024 * 1024;
    if !fs::symlink_metadata(path)?.is_file() || fs::canonicalize(path)? != path {
        return Err(Workspace);
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT {
        return Err(Workspace);
    }
    Ok(bytes)
}

/// Verify the actual files against a fresh index, independent of saved stat
/// data, assume-unchanged flags and the fsmonitor cache in the real index.
pub(crate) fn verify_clean_checkout(
    root: &Path,
    head: &str,
    store: &Path,
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    let scratch = tempfile::Builder::new()
        .prefix("verify-checkout-")
        .tempdir_in(store)?;
    let index = scratch.path().join("index");
    for args in [
        &["read-tree", "--", head][..],
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    ] {
        let (status, output) = git_output(
            root,
            args,
            deadline
                .checked_duration_since(Instant::now())
                .ok_or(Workspace)?,
            cancelled,
            Some(GitObjects::Index(&index)),
        )?;
        if status != 0 || !output.is_empty() {
            return Err(Workspace);
        }
    }
    Ok(())
}

impl<'a> Preview<'a> {
    fn new(
        tree: &'a Worktree,
        admin: &Path,
        store: &Path,
        deadline: Instant,
        cancelled: &'a dyn Fn() -> bool,
    ) -> Result<Self> {
        let admin_guard = flint_core::lock_directories(admin)?;
        let common = tree.repository.join(".git");
        let config = common.join("config");
        if !fs::symlink_metadata(&config)?.is_file() || fs::canonicalize(&config)? != config {
            return Err(Workspace);
        }
        for name in [
            "info",
            "info/attributes",
            "info/exclude",
            "objects/info",
            "objects/pack",
        ] {
            let path = common.join(name);
            match fs::symlink_metadata(&path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Ok(m) if (m.is_file() || m.is_dir()) && fs::canonicalize(&path)? == path => {}
                _ => return Err(Workspace),
            }
        }
        let objects = common.join("objects");
        let stop = || cancelled() || Instant::now() >= deadline;
        if fs::canonicalize(&objects)? != objects
            || objects
                .to_string_lossy()
                .contains(if cfg!(windows) { ';' } else { ':' })
            || !matches!(fs::symlink_metadata(objects.join("info/alternates")), Err(e) if e.kind() == io::ErrorKind::NotFound)
            || !cockpit::plain_checkout(admin, stop)
            || !cockpit::plain_checkout(tree.root(), stop)
        {
            return Err(Workspace);
        }
        let index = admin.join("index");
        let bytes = index_bytes(&index)?;
        let scratch = tempfile::Builder::new()
            .prefix("merge-preview-")
            .tempdir_in(store)?;
        fs::create_dir(scratch.path().join("objects"))?;
        fs::write(scratch.path().join("HEAD"), format!("{}\n", tree.tip()))?;
        fs::write(scratch.path().join("index"), &bytes)?;
        let mut preview = Self {
            tree,
            _admin_guard: admin_guard,
            scratch,
            index,
            index_digest: blake3::hash(&bytes),
            staged: String::new(),
            deadline,
            cancelled,
        };
        let config = preview.checked(&[
            "config",
            "--local",
            "--no-includes",
            "--null",
            "--name-only",
            "--list",
        ])?;
        if config.split('\0').any(|key| {
            super::unsafe_checkout_key(key)
                || (key.starts_with("merge.") && key.ends_with(".driver"))
                || matches!(
                    key,
                    "core.attributesfile" | "core.excludesfile" | "diff.orderfile"
                )
        }) {
            return Err(Workspace);
        }
        let index = preview.checked(INDEX)?;
        // Reject skip-worktree, assume-unchanged, symlinks, gitlinks and conflicts.
        if index
            .split_terminator('\0')
            .any(|row| !row.starts_with("H 100"))
        {
            return Err(Workspace);
        }
        preview.staged = preview.checked(&["write-tree"])?;
        if !catalog::valid_hash(&preview.staged) {
            return Err(Workspace);
        }
        preview.reset_index()?;
        // Intent-to-add or an unsupported extension may disappear in write-tree.
        if preview.checked(INDEX)? != index {
            return Err(Workspace);
        }
        Ok(preview)
    }

    fn run(&self, args: &[&str]) -> Result<(i32, String)> {
        git_output(
            self.tree.root(),
            args,
            self.deadline
                .checked_duration_since(Instant::now())
                .ok_or(Workspace)?,
            self.cancelled,
            Some(GitObjects::Preview {
                scratch: self.scratch.path(),
                common: &self.tree.repository.join(".git"),
            }),
        )
    }

    fn checked(&self, args: &[&str]) -> Result<String> {
        let (code, output) = self.run(args)?;
        if code != 0 {
            return Err(Workspace);
        }
        Ok(output)
    }

    fn reset_index(&self) -> Result<()> {
        // Loading the staged tree into a new index preserves force-added
        // ignored files but discards stale size/mtime and fsmonitor caches.
        fs::remove_file(self.scratch.path().join("index"))?;
        self.checked(&["read-tree", "--", &self.staged])?;
        Ok(())
    }

    fn status(&self, ignored: bool) -> Result<String> {
        self.checked(&[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            if ignored {
                "--ignored=matching"
            } else {
                "--ignored=no"
            },
            "--ignore-submodules=all",
            "--",
        ])
    }

    fn finish(self) -> Result<()> {
        let read = |args: &[&str]| {
            git_process(
                self.tree.root(),
                args,
                self.deadline
                    .checked_duration_since(Instant::now())
                    .ok_or(Workspace)?,
                self.cancelled,
                None,
            )
        };
        if fs::canonicalize(self.tree.root())? != self.tree.root()
            || fs::canonicalize(self.tree.repository())? != self.tree.repository()
            || registered_admin(self.tree.repository(), self.tree.root(), self.tree.branch())?
                .join("index")
                != self.index
            || read(&["rev-parse", "--verify", "HEAD^{commit}"])? != self.tree.tip()
            || read(&["symbolic-ref", "--quiet", "HEAD"])?
                != format!("refs/heads/{}", self.tree.branch())
            || blake3::hash(&index_bytes(&self.index)?) != self.index_digest
            || (self.cancelled)()
            || Instant::now() >= self.deadline
        {
            return Err(Workspace);
        }
        self.scratch.close()?;
        Ok(())
    }
}

impl Worktree {
    pub(crate) fn prune_status(
        &self,
        store: &Path,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<PruneStatus> {
        let admin = registered_admin(&self.repository, &self.root, self.branch())?;
        const IN_PROGRESS: &[&str] = &[
            "locked",
            "index.lock",
            "HEAD.lock",
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "BISECT_LOG",
            "rebase-apply",
            "rebase-merge",
            "sequencer",
        ];
        let locked = || {
            IN_PROGRESS.iter().any(|name| {
                !matches!(fs::symlink_metadata(admin.join(name)), Err(e) if e.kind() == io::ErrorKind::NotFound)
            })
        };
        if locked() {
            return Ok(PruneStatus::Locked);
        }
        let preview = Preview::new(self, &admin, store, deadline, cancelled)?;
        // Git's own worktree remove tolerates ignored files.
        let clean = preview.status(true)?.is_empty();
        preview.finish()?;
        Ok(if locked() {
            PruneStatus::Locked
        } else if clean {
            PruneStatus::Eligible
        } else {
            PruneStatus::Dirty
        })
    }

    pub(crate) fn forecast(
        &self,
        target: &str,
        path: Option<&str>,
        store: &Path,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Forecast> {
        let head = self.tip();
        if !catalog::valid_hash(target) {
            return Err(Workspace);
        }
        let admin = registered_admin(&self.repository, &self.root, self.branch())?;
        let preview = Preview::new(self, &admin, store, deadline, cancelled)?;
        let initial = preview.status(false)?;
        let dirty_files = cockpit::dirty_files(&initial).ok_or(Workspace)?;
        let merge_base = preview.checked(&["merge-base", "--all", "--", target, head])?;
        // A single base is required for unambiguous file statistics.
        if !catalog::valid_hash(&merge_base) {
            return Err(Workspace);
        }
        let counts = preview.checked(&[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{target}...{head}"),
            "--",
        ])?;
        let (ahead, behind) = cockpit::divergence(&counts).ok_or(Workspace)?;
        let mut source = head.to_owned();
        if dirty_files != 0 {
            preview.checked(&["add", "--all", "--", "."])?;
            source = preview.checked(&["write-tree"])?;
            if !catalog::valid_hash(&source) {
                return Err(Workspace);
            }
        }
        let diff = preview.checked(&[
            "diff",
            "--numstat",
            "-z",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            &merge_base,
            &source,
            "--",
        ])?;
        let changes = cockpit::changes(&diff).ok_or(Workspace)?;
        let base_arg = format!("--merge-base={merge_base}");
        let mut args = vec![
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "-z",
        ];
        if dirty_files != 0 {
            args.push(&base_arg);
        }
        args.extend(["--", target, &source]);
        let (code, result) = preview.run(&args)?;
        let (merge_check, conflicts) = cockpit::merge_result(code, &result).ok_or(Workspace)?;
        let merged_tree = result.split('\0').next().ok_or(Workspace)?.to_owned();
        let diff = if let Some(path) = path {
            let conflict = conflicts.iter().any(|p| p == path);
            if !conflict && !changes.files.iter().any(|file| file.path == path) {
                return Err(Workspace);
            }
            // For conflicts show the two competing versions, including
            // target-only paths. Never interpret a file name as a pathspec.
            Some(preview.checked(&[
                "--literal-pathspecs",
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--no-color",
                if conflict { target } else { &merge_base },
                &source,
                "--",
                path,
            ])?)
        } else {
            None
        };
        if dirty_files != 0 {
            preview.checked(&[
                "diff-files",
                "--quiet",
                "--no-ext-diff",
                "--no-textconv",
                "--",
            ])?;
            preview.reset_index()?;
        }
        if preview.status(false)? != initial {
            return Err(Workspace);
        }
        preview.finish()?;
        Ok(Forecast {
            stats: WorktreeStats {
                head: head.into(),
                dirty_files,
                insertions: changes.insertions,
                deletions: changes.deletions,
                ahead,
                behind,
            },
            merge_base,
            files: changes.files,
            merge_check,
            conflicts,
            diff,
            merged_tree,
        })
    }
}
