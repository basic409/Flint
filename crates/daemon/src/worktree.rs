//! Trusted, local Git worktree provisioning. No client-supplied Git arguments.
pub(crate) mod catalog;
use crate::{ExecutionError, ExecutionWorker, Result, now_ms};
pub(crate) use catalog::{branches, remotes, summary};
use flint_core::{
    NativeToolCancellationToken, NativeToolContext, NativeToolResult, NativeTools,
    StopHookRunIdentity,
};
use flint_protocol::{AgentMode, StartTask};
use flint_storage::{History, WorktreeRecord};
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
        let repository = fs::canonicalize(repository)?;
        let root = fs::canonicalize(root)?;
        if overlaps(&root, &repository) {
            return Err(ExecutionError::Workspace);
        }
        let marker = root.join(".git");
        let admin = git_path(&marker, "gitdir: ")?;
        if admin.parent() != Some(repository.join(".git/worktrees").as_path())
            || git_path(&admin.join("gitdir"), "")? != marker
        {
            // A copied .git file also resolves the original branch and HEAD.
            // Require Git's registration to point back to this exact checkout.
            return Err(ExecutionError::Workspace);
        }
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
        if next_path()? != repository.join(".git")
            || next_path()? != root
            || next_path()? != admin
            || lines.next() != Some(base)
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
        let name = desktop_name(store, &task.session_id, &task.turn_id);
        // Rule synchronization has its own audited identity. It must not
        // contribute to the model's file changes or its undo baseline.
        let id = StopHookRunIdentity {
            session_id: task.session_id.to_owned(),
            run_id: format!("prepare:{name}"),
            turn_id: format!("prepare:{name}"),
            task_id: name,
        };
        Self::provision(repository, &pool, store, &id, stop, |tree| {
            if expected.is_some_and(|approved| approved != tree) || stop.is_cancelled() {
                return Err(ExecutionError::Workspace);
            }
            let path = |p: &Path| {
                p.to_str()
                    .map(str::to_owned)
                    .ok_or(ExecutionError::Workspace)
            };
            audit.reserve_desktop_worktree(
                &task.session_id,
                &task.turn_id,
                &WorktreeRecord {
                    repository: path(&tree.repository)?,
                    checkout: path(&tree.root)?,
                    branch: tree.branch.to_owned(),
                    base_commit: tree.base.to_owned(),
                },
            )?;
            Ok(())
        })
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
        let name = desktop_name(store, session, turn);
        let root = desktop_pool(store).join(format!("flint-{name}"));
        if Path::new(&record.repository) != repository
            || Path::new(&record.checkout) != root
            || record.branch != format!("flint/{name}")
            || fs::canonicalize(&root)? != root
        {
            return Err(ExecutionError::Workspace);
        }
        let _private = private_fs::PrivateDir::open(dunce::simplified(&desktop_pool(store)))
            .map_err(|_| ExecutionError::Workspace)?;
        let mut tree = Self::inspect(
            repository,
            &root,
            &record.branch,
            tip.as_deref().unwrap_or(&record.base_commit),
            stop,
        )?;
        if tip.is_some() {
            tree.base.clone_from(&record.base_commit);
            tree.reviewed = tip;
        }
        Ok(tree)
    }
}

pub(crate) fn desktop_checkout(store: &Path, session: &str, turn: &str) -> PathBuf {
    desktop_pool(store).join(format!("flint-{}", desktop_name(store, session, turn)))
}

fn desktop_pool(store: &Path) -> PathBuf {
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
    if config.split('\0').any(|key| {
        matches!(
            key.split('.').next(),
            Some("filter" | "include" | "includeif")
        ) || matches!(
            key,
            "extensions.worktreeconfig" | "core.worktree" | "core.sparsecheckout"
        )
    }) {
        return Err(ExecutionError::Workspace);
    }
    Ok(())
}

fn git_path(file: &Path, prefix: &str) -> Result<PathBuf> {
    if !fs::symlink_metadata(file)?.is_file() || fs::canonicalize(file)? != file {
        return Err(ExecutionError::Workspace);
    }
    let mut value = String::new();
    fs::File::open(file)?
        .take(65537)
        .read_to_string(&mut value)?;
    let raw = value
        .strip_prefix(prefix)
        .filter(|_| value.len() <= 65536)
        .ok_or(ExecutionError::Workspace)?;
    Ok(fs::canonicalize(
        file.parent()
            .ok_or(ExecutionError::Workspace)?
            .join(raw.trim_end_matches(['\r', '\n'])),
    )?)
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
        Worktree::provision(repository, parent, &self.store, id, stop, |_| Ok(()))
    }
}

impl Worktree {
    fn provision(
        repository: &Path,
        parent: &Path,
        store: &Path,
        id: &StopHookRunIdentity,
        stop: &NativeToolCancellationToken,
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
        let base = repository_base(&repository, stop)?;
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
        reserve(&tree)?;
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
    let mut command = Command::new("git");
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
        .args(args)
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
    if let Some(objects) = publish_objects {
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
    #[cfg(windows)]
    let mut command = {
        use process_wrap::std::{CommandWrap, JobObject, KillOnDrop};
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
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
    let output = thread::spawn(move || {
        let mut bytes = Vec::new();
        pipe.by_ref().take(65537).read_to_end(&mut bytes)?;
        io::copy(&mut pipe, &mut io::sink())?;
        Ok::<_, io::Error>(bytes)
    });
    let success = loop {
        if let Some(status) = child.try_wait()? {
            break status.success();
        }
        if cancelled() || Instant::now() >= deadline {
            #[cfg(windows)]
            child.start_kill()?;
            #[cfg(not(windows))]
            child.kill()?;
            child.wait()?;
            break false;
        }
        thread::sleep(Duration::from_millis(5));
    };
    let bytes = output.join().map_err(|_| ExecutionError::Worker)??;
    if !success || bytes.len() > 65536 {
        return Err(ExecutionError::Workspace);
    }
    Ok(String::from_utf8(bytes)
        .map_err(|_| ExecutionError::Workspace)?
        .trim_end_matches(['\r', '\n'])
        .to_owned())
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
