//! Trusted, local Git worktree provisioning. No client-supplied Git arguments.
pub(crate) mod catalog;
mod preview;
#[cfg(windows)]
mod windows_git;
use crate::{ExecutionError, ExecutionWorker, Result, now_ms};
pub(crate) use catalog::{branches, remotes, summary};
use flint_core::{
    NativeToolCancellationToken, NativeToolContext, NativeToolResult, NativeTools,
    StopHookRunIdentity,
};
use flint_protocol::{AgentMode, StartTask};
use flint_storage::{History, WorktreeRecord};
pub(crate) use preview::{Forecast, verify_clean_checkout};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq, Eq)]
pub struct Worktree {
    root: PathBuf,
    branch: String,
    base: String,
    reviewed: Option<String>,
    repository: PathBuf,
}

impl Worktree {
    pub(crate) fn dirty(&self, stop: &NativeToolCancellationToken) -> Result<bool> {
        // Status may run a clean filter; don't trust admission-time config.
        check_config(&self.repository, stop)?;
        Ok(!git(
            &self.root,
            &[
                "--no-optional-locks",
                "status",
                "--porcelain",
                "--ignore-submodules=all",
            ],
            stop,
        )?
        .is_empty())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn branch(&self) -> &str {
        &self.branch
    }
    pub fn base(&self) -> &str {
        &self.base
    }
    pub(crate) fn tip(&self) -> &str {
        self.reviewed.as_deref().unwrap_or(&self.base)
    }
    pub fn repository(&self) -> &Path {
        &self.repository
    }

    /// Reopen for inspection only. Never check out, reset or recreate a missing branch.
    pub fn inspect(
        repository: &Path,
        root: &Path,
        branch: &str,
        base: &str,
        stop: &NativeToolCancellationToken,
    ) -> Result<Self> {
        Self::inspect_head(repository, root, branch, Some(base), stop)
    }

    fn inspect_head(
        repository: &Path,
        root: &Path,
        branch: &str,
        expected_head: Option<&str>,
        stop: &NativeToolCancellationToken,
    ) -> Result<Self> {
        let repository = fs::canonicalize(repository)?;
        let root = fs::canonicalize(root)?;
        if overlaps(&root, &repository) {
            return Err(ExecutionError::Workspace);
        }
        let admin = registered_admin(&repository, &root, branch)?;
        check_config(&repository, stop)?;
        let identity = git(
            &root,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-common-dir",
                "--show-toplevel",
                "--git-dir",
                "--verify",
                "HEAD^{commit}",
            ],
            stop,
        )?;
        let mut lines = identity.lines();
        let mut next_path = || -> Result<_> {
            Ok(fs::canonicalize(
                lines.next().ok_or(ExecutionError::Workspace)?,
            )?)
        };
        if next_path()? != repository.join(".git") || next_path()? != root || next_path()? != admin
        {
            return Err(ExecutionError::Workspace);
        }
        let base = lines.next().ok_or(ExecutionError::Workspace)?;
        if !catalog::valid_hash(base)
            || expected_head.is_some_and(|expected| expected != base)
            || lines.next().is_some()
            || git(&root, &["symbolic-ref", "HEAD"], stop)? != format!("refs/heads/{branch}")
        {
            return Err(ExecutionError::Workspace);
        }
        Ok(Self {
            root,
            repository,
            branch: branch.into(),
            base: base.into(),
            reviewed: None,
        })
    }

    pub(crate) fn recheck(&self, stop: &NativeToolCancellationToken) -> Result<()> {
        if fs::canonicalize(&self.repository)? != self.repository
            || fs::canonicalize(&self.root)? != self.root
        {
            return Err(ExecutionError::Workspace);
        }
        Self::inspect(&self.repository, &self.root, &self.branch, self.tip(), stop)?;
        Ok(())
    }

    pub(crate) fn desktop(
        repository: &Path,
        store: &Path,
        audit: &History,
        task: &StartTask,
        stop: &NativeToolCancellationToken,
    ) -> Result<Self> {
        Self::desktop_checked(repository, store, audit, task, stop, None)
    }

    /// Compute the exact disclosure without creating the pool, a journal
    /// reservation, a branch or a checkout. Only a real Git root is eligible.
    pub(crate) fn preview_desktop(
        repository: &Path,
        store: &Path,
        task: &StartTask,
        stop: &NativeToolCancellationToken,
    ) -> Result<Self> {
        if let Some(record) = History::read_only(store)?.pending_checkout(&task.session_id)? {
            return Self::pending(repository, store, &task.session_id, &record, stop);
        }
        let name = desktop_name(store, &task.session_id, &task.turn_id);
        let pool = desktop_pool(store);
        let root = pool.join(format!("flint-{name}"));
        // The preview must not probe a child through an untrusted pool.
        let _private = match fs::symlink_metadata(&pool) {
            Ok(meta) if meta.is_dir() && fs::canonicalize(&pool)? == pool => Some(
                private_fs::PrivateDir::open(dunce::simplified(&pool))
                    .map_err(|_| ExecutionError::Workspace)?,
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            _ => return Err(ExecutionError::Workspace),
        };
        if overlaps_pool(store, repository)
            || overlaps_pool(store, store)
            || fs::canonicalize(repository)? != repository
            || !matches!(fs::symlink_metadata(&root), Err(e) if e.kind() == io::ErrorKind::NotFound)
        {
            return Err(ExecutionError::Workspace);
        }
        Ok(Self {
            root,
            repository: repository.to_owned(),
            branch: format!("flint/{name}"),
            base: repository_base(repository, stop)?,
            reviewed: None,
        })
    }

    pub(crate) fn desktop_checked(
        repository: &Path,
        store: &Path,
        audit: &History,
        task: &StartTask,
        stop: &NativeToolCancellationToken,
        expected: Option<&Self>,
    ) -> Result<Self> {
        if let Some(record) = audit.pending_checkout(&task.session_id)? {
            let tree = Self::pending(repository, store, &task.session_id, &record, stop)?;
            if expected.is_some_and(|plan| plan != &tree) || stop.is_cancelled() {
                return Err(ExecutionError::Workspace);
            }
            audit.claim_checkout(&task.session_id, &task.turn_id, &record)?;
            return Ok(tree);
        }
        Self::provision_desktop(
            repository,
            store,
            audit,
            (&task.session_id, &task.turn_id),
            stop,
            expected,
            None,
        )
    }

    fn pending(
        repository: &Path,
        store: &Path,
        session: &str,
        record: &WorktreeRecord,
        stop: &NativeToolCancellationToken,
    ) -> Result<Self> {
        verify_binding(repository, store, session, "", record)?;
        Self::inspect_record(repository, store, record, Some(&record.base_commit), stop)
    }

    pub(crate) fn provision_desktop(
        repository: &Path,
        store: &Path,
        audit: &History,
        (session, turn): (&str, &str),
        stop: &NativeToolCancellationToken,
        expected: Option<&Self>,
        base: Option<&str>,
    ) -> Result<Self> {
        let pool = desktop_pool(store);
        if overlaps_pool(store, store) || overlaps_pool(store, repository) {
            return Err(ExecutionError::Workspace);
        }
        // The pool is a sibling of the private store, outside all selectable
        // projects and trusted verifier directories. Never trust an IPC path.
        for workspace in audit.workspaces()? {
            if overlaps_pool(store, Path::new(&workspace.root_path))
                || audit
                    .cli(workspace.workspace_id)?
                    .is_some_and(|(dir, _)| overlaps_pool(store, Path::new(&dir)))
                || audit
                    .verifiers(workspace.workspace_id)?
                    .is_some_and(|(dir, _)| overlaps_pool(store, Path::new(&dir)))
            {
                return Err(ExecutionError::Workspace);
            }
        }
        // On Windows the creation handle requests DELETE. Release it before
        // NativeTools locks the checkout's ancestors against replacement.
        if !pool.try_exists()? {
            private_fs::PrivateDir::ensure(dunce::simplified(&pool))
                .map_err(|_| ExecutionError::Workspace)?;
        }
        let _private = private_fs::PrivateDir::open(dunce::simplified(&pool))
            .map_err(|_| ExecutionError::Workspace)?;
        if fs::canonicalize(&pool)? != pool || fs::canonicalize(repository)? != repository {
            return Err(ExecutionError::Workspace);
        }
        let name = desktop_name(store, session, turn);
        // Rule synchronization has its own audited identity. It must not
        // contribute to the model's file changes or its undo baseline.
        let id = StopHookRunIdentity {
            session_id: session.to_owned(),
            run_id: format!("prepare:{name}"),
            turn_id: format!("prepare:{name}"),
            task_id: name,
        };
        Self::provision(
            repository,
            &pool,
            store,
            &id,
            stop,
            base.map(|oid| (oid, audit)),
            |tree| {
                if expected.is_some_and(|approved| approved != tree) || stop.is_cancelled() {
                    return Err(ExecutionError::Workspace);
                }
                let path = |p: &Path| {
                    p.to_str()
                        .map(str::to_owned)
                        .ok_or(ExecutionError::Workspace)
                };
                let record = WorktreeRecord {
                    repository: path(&tree.repository)?,
                    checkout: path(&tree.root)?,
                    branch: tree.branch.to_owned(),
                    base_commit: tree.base.to_owned(),
                };
                if turn.is_empty() {
                    audit.reserve_session_checkout(session, &record)?;
                } else {
                    audit.reserve_desktop_worktree(session, turn, &record)?;
                }
                Ok(())
            },
        )
    }

    /// Resolve the journal owner before opening an undo target. A stale
    /// binding must never fall through to the registered main checkout.
    pub(crate) fn reopen_desktop(
        repository: &Path,
        store: &Path,
        session: &str,
        turn: &str,
        record: &WorktreeRecord,
    ) -> Result<Self> {
        Self::reopen_desktop_with(
            repository,
            store,
            session,
            turn,
            record,
            &NativeToolCancellationToken::default(),
        )
    }

    pub(crate) fn reopen_desktop_with(
        repository: &Path,
        store: &Path,
        session: &str,
        turn: &str,
        record: &WorktreeRecord,
        stop: &NativeToolCancellationToken,
    ) -> Result<Self> {
        let tip = History::read_only(store)?.reviewed_git_head(session, turn)?;
        verify_binding(repository, store, session, turn, record)?;
        Self::inspect_record(
            repository,
            store,
            record,
            Some(tip.as_deref().unwrap_or(&record.base_commit)),
            stop,
        )
    }

    /// The cockpit may observe an externally advanced branch, but such a
    /// tip never authorizes writes. Removal requires the journal or retained
    /// registration and a fresh check of its recorded tip.
    pub(crate) fn inspect_record(
        repository: &Path,
        store: &Path,
        record: &WorktreeRecord,
        expected: Option<&str>,
        stop: &NativeToolCancellationToken,
    ) -> Result<Self> {
        verify_registration(repository, store, record)?;
        let root = PathBuf::from(&record.checkout);
        let _private = private_fs::PrivateDir::open(dunce::simplified(&desktop_pool(store)))
            .map_err(|_| ExecutionError::Workspace)?;
        if fs::canonicalize(&root)? != root || fs::canonicalize(repository)? != repository {
            return Err(ExecutionError::Workspace);
        }
        let _checkout = flint_core::GitRootIdentity::checkout(&root)?.lock()?;
        let mut tree = Self::inspect_head(repository, &root, &record.branch, expected, stop)?;
        if expected.is_some() && tree.base != record.base_commit {
            tree.reviewed = Some(std::mem::replace(
                &mut tree.base,
                record.base_commit.clone(),
            ));
        }
        Ok(tree)
    }
}

pub(crate) fn task_branch(branch: &str) -> bool {
    branch.strip_prefix("flint/task-").is_some_and(|id| {
        id.len() == 24
            && id
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    })
}

pub(crate) fn verify_registration(
    repository: &Path,
    store: &Path,
    record: &WorktreeRecord,
) -> Result<()> {
    let name = record
        .branch
        .strip_prefix("flint/")
        .ok_or(ExecutionError::Workspace)?;
    let root = desktop_pool(store).join(format!("flint-{name}"));
    if !task_branch(&record.branch)
        || Path::new(&record.repository) != repository
        || Path::new(&record.checkout) != root
        || !catalog::valid_hash(&record.base_commit)
    {
        return Err(ExecutionError::Workspace);
    }
    Ok(())
}

pub(crate) fn verify_binding(
    repository: &Path,
    store: &Path,
    session: &str,
    turn: &str,
    record: &WorktreeRecord,
) -> Result<()> {
    // Empty turn is reserved for a checkout provisioned before the first
    // prompt. Only its journaled claiming turn may reopen that identity.
    let turn = if !turn.is_empty()
        && Path::new(&record.checkout) == desktop_checkout(store, session, "")
    {
        if !History::read_only(store)?.owns_session_checkout(session, turn)? {
            return Err(ExecutionError::Workspace);
        }
        ""
    } else {
        turn
    };
    if Path::new(&record.repository) != repository
        || Path::new(&record.checkout) != desktop_checkout(store, session, turn)
        || record.branch != format!("flint/{}", desktop_name(store, session, turn))
        || !catalog::valid_hash(&record.base_commit)
    {
        return Err(ExecutionError::Workspace);
    }
    Ok(())
}

pub(crate) fn desktop_checkout(store: &Path, session: &str, turn: &str) -> PathBuf {
    desktop_pool(store).join(format!("flint-{}", desktop_name(store, session, turn)))
}

pub(crate) fn desktop_pool(store: &Path) -> PathBuf {
    store.with_file_name("FlintWorktrees")
}

pub(crate) fn overlaps_pool(store: &Path, path: &Path) -> bool {
    overlaps(&desktop_pool(store), path)
}

pub(crate) fn overlaps(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    let (a, b) = {
        // Workspace paths in the catalog omit the verbatim prefix. Compare
        // components after normalizing case, even before the pool exists.
        let key = |p: &Path| PathBuf::from(dunce::simplified(p).to_string_lossy().to_uppercase());
        (key(a), key(b))
    };
    #[cfg(windows)]
    let (a, b) = (a.as_path(), b.as_path());
    a.starts_with(b) || b.starts_with(a)
}

fn desktop_name(store: &Path, session: &str, turn: &str) -> String {
    let mut hash = blake3::Hasher::new();
    hash.update(store.as_os_str().as_encoded_bytes());
    hash.update(&[0])
        .update(session.as_bytes())
        .update(&[0])
        .update(turn.as_bytes());
    format!("task-{}", &hash.finalize().to_hex()[..24])
}

/// Only a standalone directory may use the non-Git execution path. Invalid
/// markers, linked worktrees, bare repositories and project subfolders must
/// not silently fall back to writing the selected directory.
pub(crate) fn is_repository(root: &Path, stop: &NativeToolCancellationToken) -> Result<bool> {
    let root = fs::canonicalize(root)?;
    if !git_marker(&root)? {
        return Ok(false);
    }
    repository_base(&root, stop)?;
    Ok(true)
}

pub(crate) fn git_marker(root: &Path) -> Result<bool> {
    if !root.is_dir() || fs::canonicalize(root)? != root {
        return Err(ExecutionError::Workspace);
    }
    for parent in root.ancestors() {
        match fs::symlink_metadata(parent.join(".git")) {
            Ok(_) if parent == root => return Ok(true),
            Ok(_) => return Err(ExecutionError::Workspace),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        if parent.join("HEAD").try_exists()?
            && (parent.join("objects").try_exists()? || parent.join("refs").try_exists()?)
        {
            return Err(ExecutionError::Workspace);
        }
    }
    Ok(false)
}

fn repository_base(repository: &Path, stop: &NativeToolCancellationToken) -> Result<String> {
    check_config(repository, stop)?;
    let head = git(
        repository,
        &["rev-parse", "--show-toplevel", "--verify", "HEAD^{commit}"],
        stop,
    )?;
    let (root, base) = head.rsplit_once('\n').ok_or(ExecutionError::Workspace)?;
    if fs::canonicalize(root.trim_end_matches('\r'))? != repository
        || !matches!(base.len(), 40 | 64)
        || !base.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err(ExecutionError::Workspace);
    }
    Ok(base.to_owned())
}

/// Pin existing Git metadata directories before a worktree or ref write.
/// A canonical repository root alone does not rule out a nested junction.
pub(crate) fn guard_git_writes(repository: &Path, branch: &str) -> Result<Vec<fs::File>> {
    let admin = repository.join(".git");
    let mut locks = Vec::new();
    for (leaf, directory) in [
        (admin.join("worktrees"), true),
        (admin.join("objects"), true),
        (admin.join("index"), false),
        (admin.join("logs/HEAD"), false),
        (admin.join("refs/heads").join(branch), false),
        (admin.join("logs/refs/heads").join(branch), false),
    ] {
        for parent in leaf.ancestors().skip(usize::from(!directory)) {
            match fs::symlink_metadata(parent) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Ok(_) => {
                    locks.extend(flint_core::lock_directories(parent)?);
                    break;
                }
                Err(e) => return Err(e.into()),
            }
        }
        if directory {
            continue;
        }
        match fs::symlink_metadata(&leaf) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Ok(m) if m.is_file() && fs::canonicalize(&leaf)? == leaf => {}
            _ => return Err(ExecutionError::Workspace),
        }
    }
    Ok(locks)
}

fn check_config(repository: &Path, stop: &NativeToolCancellationToken) -> Result<()> {
    let marker = repository.join(".git");
    let file = marker.join("config");
    if !fs::symlink_metadata(&marker)?.is_dir()
        || !fs::symlink_metadata(&file)?.is_file()
        || fs::canonicalize(&file)? != file
    {
        return Err(ExecutionError::Workspace);
    }
    // Checkout and status can execute configured filters. Inspect names only,
    // without expanding includes or collecting any configuration values.
    let config = git(
        repository,
        &[
            "config",
            "--file",
            ".git/config",
            "--no-includes",
            "--null",
            "--name-only",
            "--list",
        ],
        stop,
    )?;
    if config.split('\0').any(unsafe_checkout_key) {
        return Err(ExecutionError::Workspace);
    }
    Ok(())
}

fn unsafe_checkout_key(key: &str) -> bool {
    matches!(
        key.split('.').next(),
        Some("filter" | "include" | "includeif")
    ) || matches!(
        key,
        "extensions.worktreeconfig" | "core.worktree" | "core.sparsecheckout"
    )
}

fn registered_admin(repository: &Path, root: &Path, branch: &str) -> Result<PathBuf> {
    use ExecutionError::Workspace;
    let marker = root.join(".git");
    let common = repository.join(".git");
    let registrations = common.join("worktrees");
    let link = git_path(&marker, "gitdir: ")?;
    if link.parent() != Some(dunce::simplified(&registrations)) {
        return Err(Workspace);
    }
    let admin = registrations.join(link.file_name().ok_or(Workspace)?);
    let _guard = flint_core::lock_directories(&admin)?;
    // Check both directions before launching Git. A copied marker can
    // otherwise borrow a different checkout's branch and object database.
    if git_path(&admin.join("gitdir"), "")? != dunce::simplified(&marker)
        || git_path(&admin.join("commondir"), "")? != dunce::simplified(&common)
    {
        return Err(Workspace);
    }
    let head = admin.join("HEAD");
    if !fs::symlink_metadata(&head)?.is_file() || fs::canonicalize(&head)? != head {
        return Err(Workspace);
    }
    // Check the immediate ref here and the recursively resolved ref via
    // symbolic-ref. Neither HEAD nor the task branch may alias another ref.
    let mut value = String::new();
    fs::File::open(&head)?
        .take(4097)
        .read_to_string(&mut value)?;
    if value.len() > 4096
        || value.trim_end_matches(['\r', '\n']) != format!("ref: refs/heads/{branch}")
    {
        return Err(Workspace);
    }
    Ok(admin)
}

fn git_path(file: &Path, prefix: &str) -> Result<PathBuf> {
    use ExecutionError::Workspace;
    use std::path::Component;
    if !fs::symlink_metadata(file)?.is_file() || fs::canonicalize(file)? != file {
        return Err(Workspace);
    }
    let mut value = String::new();
    fs::File::open(file)?
        .take(65537)
        .read_to_string(&mut value)?;
    let raw = value
        .strip_prefix(prefix)
        .filter(|_| value.len() <= 65536)
        .ok_or(Workspace)?
        .trim_end_matches(['\r', '\n']);
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return Err(Workspace);
    }
    // Compare the stored path before resolving any untrusted destination.
    // Relative links may ascend first (not through an intervening junction).
    let path = dunce::simplified(Path::new(raw));
    if path.is_absolute() {
        return Ok(path.to_owned());
    }
    let mut dest = dunce::simplified(file.parent().ok_or(Workspace)?).to_owned();
    let mut descended = false;
    for part in path.components() {
        match part {
            Component::ParentDir if !descended && dest.pop() => {}
            Component::CurDir => {}
            Component::Normal(name) => {
                descended = true;
                dest.push(name);
            }
            _ => return Err(Workspace),
        }
    }
    Ok(dest)
}

impl ExecutionWorker {
    /// Called only on the exclusive execution worker, for an operator-selected
    /// repository and a disjoint, trusted parent. Retain the checkout on failure.
    pub fn create_worktree(
        &mut self,
        repository: &Path,
        parent: &Path,
        id: &StopHookRunIdentity,
        stop: &NativeToolCancellationToken,
    ) -> Result<Worktree> {
        if self.state(&id.run_id)?.is_some() {
            return Err(ExecutionError::Workspace);
        }
        Worktree::provision(repository, parent, &self.store, id, stop, None, |_| Ok(()))
    }
}

impl Worktree {
    fn provision(
        repository: &Path,
        parent: &Path,
        store: &Path,
        id: &StopHookRunIdentity,
        stop: &NativeToolCancellationToken,
        selected_base: Option<(&str, &History)>,
        reserve: impl FnOnce(&Self) -> Result<()>,
    ) -> Result<Self> {
        let repository = fs::canonicalize(repository)?;
        let parent = fs::canonicalize(parent)?;
        let roots = [repository.as_path(), parent.as_path(), store];
        for (index, root) in roots.iter().enumerate() {
            if !root.is_dir() || roots[..index].iter().any(|other| overlaps(root, other)) {
                return Err(ExecutionError::Workspace);
            }
        }
        if id.task_id.is_empty()
            || id.task_id.len() > 64
            || !id
                .task_id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err(ExecutionError::Workspace);
        }
        let branch = format!("flint/{}", id.task_id);
        let root = parent.join(format!("flint-{}", id.task_id));
        if !matches!(fs::symlink_metadata(&root), Err(err) if err.kind() == io::ErrorKind::NotFound)
        {
            return Err(ExecutionError::Workspace);
        }
        let head = repository_base(&repository, stop)?;
        let base = match selected_base {
            None => head,
            Some((oid, _)) if catalog::valid_hash(oid) => oid.to_owned(),
            _ => return Err(ExecutionError::Workspace),
        };
        let tree = Self {
            repository,
            root,
            branch,
            base,
            reviewed: None,
        };
        let target = dunce::simplified(&tree.root)
            .to_str()
            .ok_or(ExecutionError::Workspace)?;
        let _admin = if selected_base.is_some() {
            let guard = guard_git_writes(&tree.repository, &tree.branch)?;
            let modes = git(
                &tree.repository,
                &["ls-tree", "-r", "--format=%(objectmode)", &tree.base, "--"],
                stop,
            )?;
            if modes
                .lines()
                .any(|mode| !matches!(mode, "100644" | "100755"))
            {
                return Err(ExecutionError::Workspace);
            }
            Some(guard)
        } else {
            None
        };
        reserve(&tree)?;
        if let Some((_, audit)) = selected_base {
            // Acquire the exact ref before checkout. If add fails, a pre-existing
            // branch at the same commit must never become a cleanup candidate.
            let reference = format!("refs/heads/{}", tree.branch);
            let release = || audit.cancel_checkout(&id.session_id, &tree.branch);
            if let Err(error) = git(
                &tree.repository,
                &["update-ref", "--no-deref", &reference, &tree.base, ""],
                stop,
            ) {
                release()?;
                return Err(error);
            }
            let result = git(
                &tree.repository,
                &["worktree", "add", "--quiet", "--", target, &tree.branch],
                stop,
            )
            .and_then(|_| tree.recheck(stop))
            .and_then(|_| sync_rules(&tree, store, id, stop));
            if let Err(error) = result {
                tree.rollback_session(target, &reference)?;
                release()?;
                return Err(error);
            }
            return Ok(tree);
        }
        git(
            &tree.repository,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                &tree.branch,
                "--",
                target,
                &tree.base,
            ],
            stop,
        )?;
        tree.recheck(stop)?;
        sync_rules(&tree, store, id, stop)?;
        Ok(tree)
    }

    fn rollback_session(&self, target: &str, reference: &str) -> Result<()> {
        let stop = &NativeToolCancellationToken::default();
        match fs::symlink_metadata(&self.root) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => {
                self.recheck(stop)?;
                let status = git(
                    &self.root,
                    &[
                        "--no-optional-locks",
                        "status",
                        "--porcelain",
                        "-z",
                        "--untracked-files=all",
                        "--ignored=matching",
                    ],
                    stop,
                )?;
                let mut args = vec!["worktree", "remove"];
                if !status.is_empty() {
                    // Force only for files copied by sync_rules. Preserve an
                    // externally edited checkout for inspection on any doubt.
                    for row in status.split_terminator('\0') {
                        let name = row.get(3..).ok_or(ExecutionError::Workspace)?;
                        let source = self.repository.join(name);
                        let copy = self.root.join(name);
                        if !matches!(row.get(..3), Some(" M " | "?? " | "!! "))
                            || !matches!(name, "AGENTS.md" | ".gitignore")
                            || text_length(&source)?.is_none()
                            || text_length(&copy)?.is_none()
                            || fs::read(source)? != fs::read(copy)?
                        {
                            return Err(ExecutionError::Workspace);
                        }
                    }
                    args.push("--force");
                }
                args.extend(["--", target]);
                git(&self.repository, &args, stop)?;
            }
            Err(e) => return Err(e.into()),
        }
        let marker = format!("branch {reference}");
        if git(
            &self.repository,
            &["worktree", "list", "--porcelain", "-z"],
            stop,
        )?
        .split('\0')
        .any(|row| row == marker)
        {
            return Err(ExecutionError::Workspace);
        }
        git(
            &self.repository,
            &["update-ref", "--no-deref", "-d", reference, &self.base],
            stop,
        )?;
        Ok(())
    }
}

fn sync_rules(
    tree: &Worktree,
    store: &Path,
    id: &StopHookRunIdentity,
    stop: &NativeToolCancellationToken,
) -> Result<()> {
    let mut source = NativeTools::open(&tree.repository, History::open(store)?)?;
    let mut checkout = NativeTools::open(&tree.root, History::open(store)?)?;
    for name in ["AGENTS.md", ".gitignore"] {
        let from = tree.repository.join(name);
        let to = tree.root.join(name);
        let Some(length) = text_length(&from)? else {
            // Do not restore a locally deleted rule or silently delete a tracked file.
            if text_length(&to)?.is_some() {
                return Err(ExecutionError::Workspace);
            }
            continue;
        };
        let ctx = NativeToolContext {
            session_id: &id.session_id,
            task_id: &id.task_id,
            turn_id: &id.turn_id,
            call_id: &format!("{}:rules:{name}", id.run_id),
            mode: AgentMode::SandboxAuto,
            plan_approved: false,
            approved_plan_scope: &[],
            can_intercept_effects: true,
            approval_request_id: None,
            now_ms: now_ms()?,
            deadline: Instant::now() + Duration::from_secs(30),
            cancellation: stop.clone(),
        };
        let text = read_text(&mut source, &ctx, &from, length)?;
        if let Some(existing) = text_length(&to)?
            && read_text(&mut checkout, &ctx, &to, existing)? == text
        {
            continue;
        }
        if !matches!(
            checkout.write_file(&ctx, &to, text.as_bytes())?,
            NativeToolResult::Completed {
                snapshot_id: Some(_),
                ..
            }
        ) {
            return Err(ExecutionError::Approval);
        }
    }
    Ok(())
}

pub(crate) fn text_length(path: &Path) -> Result<Option<u64>> {
    match fs::symlink_metadata(path) {
        Ok(meta)
            if meta.is_file() && meta.len() < 1024 * 1024 && fs::canonicalize(path)? == path =>
        {
            Ok(Some(meta.len()))
        }
        Ok(_) => Err(ExecutionError::Workspace),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

pub(crate) fn read_text(
    tools: &mut NativeTools,
    ctx: &NativeToolContext<'_>,
    path: &Path,
    length: u64,
) -> Result<String> {
    match tools.read_file(ctx, path, 0, length + 1)? {
        NativeToolResult::Completed { output, .. } if output.len() as u64 == length => Ok(output),
        _ => Err(ExecutionError::Workspace),
    }
}

pub(crate) fn current_branch(root: &Path) -> Option<String> {
    // Don't let discovery walk up to a different project's repository.
    let marker = fs::symlink_metadata(root.join(".git")).ok()?;
    if !(marker.is_dir() || marker.is_file()) || marker.is_symlink() {
        return None;
    }
    let stop = NativeToolCancellationToken::default();
    let branch = run_git(
        root,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
        &stop,
        Duration::from_secs(2),
    )
    .ok()?;
    (!branch.is_empty() && branch.len() <= 1024 && !branch.chars().any(char::is_control))
        .then_some(branch)
}

fn git(root: &Path, args: &[&str], stop: &NativeToolCancellationToken) -> Result<String> {
    // An inspector read or undo uses three metadata queries on the shared
    // IPC worker. Leave room inside the five-second request deadline.
    let seconds = match args.first() {
        Some(&"config" | &"rev-parse" | &"symbolic-ref") => 1,
        _ => 60,
    };
    run_git(root, args, stop, Duration::from_secs(seconds))
}

fn run_git(
    root: &Path,
    args: &[&str],
    stop: &NativeToolCancellationToken,
    timeout: Duration,
) -> Result<String> {
    git_process(root, args, timeout, &|| stop.is_cancelled(), None)
}

pub(crate) fn git_process(
    root: &Path,
    args: &[&str],
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
    publish_objects: Option<&Path>,
) -> Result<String> {
    let (status, output) = git_output(
        root,
        args,
        timeout,
        cancelled,
        publish_objects.map(GitObjects::Publish),
    )?;
    if status != 0 {
        return Err(ExecutionError::Workspace);
    }
    Ok(output)
}

enum GitObjects<'a> {
    Publish(&'a Path),
    Index(&'a Path),
    Preview { scratch: &'a Path, common: &'a Path },
}

pub(crate) fn git_command(root: &Path) -> Command {
    configure_git_command(root, Command::new("git"))
}

fn configure_git_command(root: &Path, mut command: Command) -> Command {
    // Inherited Git directives can redirect the repository, index, config,
    // child executable or trace output away from our audited roots.
    for (name, _) in std::env::vars_os() {
        if name
            .as_encoded_bytes()
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"GIT_"))
        {
            command.env_remove(name);
        }
    }
    command
        .arg("-C")
        .arg(dunce::simplified(root))
        .args([
            "--no-pager",
            "--no-lazy-fetch",
            "--no-replace-objects",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.quotePath=false",
            "-c",
            "maintenance.auto=false",
            "-c",
            "gc.auto=0",
            "-c",
            "submodule.recurse=false",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_COUNT", "0")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    command
}

fn git_output(
    root: &Path,
    args: &[&str],
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
    objects: Option<GitObjects<'_>>,
) -> Result<(i32, String)> {
    #[cfg(windows)]
    let mut command = configure_git_command(root, windows_git::command(args, objects.is_none()));
    #[cfg(not(windows))]
    let mut command = git_command(root);
    if let Some(GitObjects::Index(index)) = objects {
        command
            .args(["-c", "core.splitIndex=false", "-c", "core.ignoreStat=false"])
            .env("GIT_INDEX_FILE", dunce::simplified(index));
    }
    if let Some(GitObjects::Preview { scratch, common }) = objects {
        command
            .args(["-c", "core.splitIndex=false", "-c", "core.ignoreStat=false"])
            .env("GIT_DIR", dunce::simplified(scratch))
            .env("GIT_COMMON_DIR", dunce::simplified(common))
            .env("GIT_WORK_TREE", dunce::simplified(root))
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_INDEX_FILE", dunce::simplified(&scratch.join("index")))
            .env(
                "GIT_OBJECT_DIRECTORY",
                dunce::simplified(&scratch.join("objects")),
            )
            .env(
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                dunce::simplified(&common.join("objects")),
            );
    }
    if let Some(GitObjects::Publish(objects)) = objects {
        // Only an approved transfer from a fresh, private bare repository.
        // Never allow project config to choose a helper, URL rewrite or upload command.
        command
            .env("GIT_ALLOW_PROTOCOL", "https:ssh")
            .env(
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                dunce::simplified(objects),
            )
            .env("GCM_INTERACTIVE", "never")
            .env(
                "GIT_SSH_COMMAND",
                "ssh -o BatchMode=yes -o StrictHostKeyChecking=yes",
            );
    }
    command.args(args);
    #[cfg(windows)]
    let mut command = {
        use process_wrap::std::{CommandWrap, JobObject, KillOnDrop};
        let mut wrapped = CommandWrap::from(command);
        wrapped.wrap(JobObject).wrap(KillOnDrop);
        wrapped
    };
    let deadline = Instant::now() + timeout;
    if cancelled() {
        return Err(ExecutionError::Workspace);
    }
    let mut child = command.spawn()?;
    #[cfg(windows)]
    let stdout = child.stdout().take();
    #[cfg(not(windows))]
    let stdout = child.stdout.take();
    let mut pipe = stdout.ok_or(ExecutionError::Worker)?;
    // Index verification reads one metadata row per tracked file, even
    // for a one-line change. None of these rows enter a reply.
    let limit = if args == preview::INDEX
        || args.starts_with(&["ls-tree", "-r", "--format=%(objectmode)"])
    {
        8 * 1024 * 1024
    } else {
        65536
    };
    let output = thread::spawn(move || {
        let mut bytes = Vec::new();
        pipe.by_ref()
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)?;
        io::copy(&mut pipe, &mut io::sink())?;
        Ok::<_, io::Error>(bytes)
    });
    let code = loop {
        if let Some(status) = child.try_wait()? {
            break status.code();
        }
        if cancelled() || Instant::now() >= deadline {
            #[cfg(windows)]
            child.start_kill()?;
            #[cfg(not(windows))]
            child.kill()?;
            child.wait()?;
            break None;
        }
        thread::sleep(Duration::from_millis(5));
    };
    let bytes = output.join().map_err(|_| ExecutionError::Worker)??;
    if bytes.len() > limit {
        return Err(ExecutionError::Workspace);
    }
    Ok((
        code.ok_or(ExecutionError::Workspace)?,
        String::from_utf8(bytes)
            .map_err(|_| ExecutionError::Workspace)?
            .trim_end_matches(['\r', '\n'])
            .to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn desktop_pool_overlap_checks_components_and_case() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = fs::canonicalize(temp.path())?;
        let store = root.join("Example").join("db");
        let plain = dunce::simplified(&root);
        assert!(overlaps_pool(&store, &plain.join("example")));
        assert!(overlaps_pool(
            &store,
            &plain.join(r"EXAMPLE\flintworktrees\tree")
        ));
        assert!(!overlaps_pool(
            &store,
            &plain.join(r"Example\FlintWorktrees2")
        ));
        Ok(())
    }

    #[test]
    fn only_standalone_non_git_directories_allow_direct_execution() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let stop = NativeToolCancellationToken::default();
        assert!(!is_repository(root, &stop)?);
        let broken = root.join("broken");
        fs::create_dir(&broken)?;
        fs::write(broken.join(".git"), "invalid")?;
        assert!(is_repository(&broken, &stop).is_err());
        let bare = root.join("bare");
        fs::create_dir(&bare)?;
        git(&bare, &["init", "--quiet", "--bare"], &stop)?;
        assert!(is_repository(&bare, &stop).is_err());
        git(root, &["init", "--quiet", "-b", "main"], &stop)?;
        assert!(is_repository(root, &stop).is_err());
        let nested = root.join("nested");
        fs::create_dir(&nested)?;
        assert!(is_repository(&nested, &stop).is_err());
        Ok(())
    }

    #[test]
    fn inspect_requires_registered_checkout_and_safe_config() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path().join("主仓库");
        let child = dir.path().join("任务");
        let copy = dir.path().join("副本");
        fs::create_dir(&repo)?;
        let stop = NativeToolCancellationToken::default();
        git(&repo, &["init", "--quiet", "-b", "main"], &stop)?;
        git(
            &repo,
            &[
                "-c",
                "user.name=Flint Dev",
                "-c",
                "user.email=flint-dev@local.invalid",
                "commit",
                "--allow-empty",
                "--no-gpg-sign",
                "-qm",
                "base",
            ],
            &stop,
        )?;
        let path = child.to_str().ok_or(ExecutionError::Workspace)?;
        git(
            &repo,
            &["worktree", "add", "--quiet", "-b", "task", "--", path],
            &stop,
        )?;
        let base = git(&repo, &["rev-parse", "HEAD"], &stop)?;
        assert!(is_repository(&repo, &stop)?);
        assert!(is_repository(&child, &stop).is_err());
        let tree = Worktree::inspect(&repo, &child, "task", &base, &stop)?;
        fs::create_dir(&copy)?;
        fs::copy(child.join(".git"), copy.join(".git"))?;
        assert!(Worktree::inspect(&repo, &copy, "task", &base, &stop).is_err());
        git(
            &repo,
            &["config", "--local", "filter.custom.required", "true"],
            &stop,
        )?;
        assert!(tree.recheck(&stop).is_err());
        assert!(tree.dirty(&stop).is_err());
        assert!(is_repository(&repo, &stop).is_err());
        Ok(())
    }
}
