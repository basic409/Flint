//! Single-use admission for trusted, fixed verification presets. Not a shell sandbox:
//! a host unable to establish the complete effects must use Unknown, not ReadOnly.
use super::{
    CheckCommand, CheckResult, HookLimits, HookOutcome, StopHook, StopHookError,
    StopHookRunContext, StopHookRunIdentity, StopHookRunner, run_process,
};
use crate::{
    NativeToolCancellationToken, OperationClass, PermissionAction, PermissionContext,
    PermissionOperation, PermissionReason, evaluate_permission,
};
use flint_protocol::AgentMode;
use flint_storage::{History, PermissionRequestRecord};
use same_file::Handle;
mod cli;
mod codex;
pub use cli::{CliObserver, PinnedCli};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

/// Trusted host input only, never deserialized from model or tool output. An external
/// program needs a separate explicit decision for each item, not a path allowlist.
pub struct SandboxCheck {
    command: CheckCommand,
    impact: OperationClass,
    approval: Option<Result<ProgramImage, &'static str>>,
}

impl SandboxCheck {
    pub fn new(command: CheckCommand, impact: OperationClass) -> Self {
        Self {
            command,
            impact,
            approval: None,
        }
    }

    /// Record a prior human approval for this invocation's executable only. This does
    /// not authorize external data, unknown effects, mutations or system operations.
    pub fn approve_external_program_once(mut self) -> Self {
        // A failed attempt must not turn into an implicit grant if a file appears later.
        if self.approval.is_none() && self.impact == OperationClass::ReadOnly {
            self.approval = Some(ProgramImage::open(Path::new(&self.command.program)));
        }
        self
    }
}

pub struct SandboxHook {
    hook: StopHook,
    runner: SandboxRunner,
}

struct SandboxRunner {
    root: PathBuf,
    directory: Handle,
    bindings: std::vec::IntoIter<Result<Binding, &'static str>>,
}

struct ProgramImage {
    path: PathBuf,
    handle: Handle,
}

struct Binding {
    image: ProgramImage,
    fingerprint: [u8; 32],
    external_program: bool,
}

impl SandboxHook {
    pub fn new(
        root: &Path,
        checks: Vec<SandboxCheck>,
        limits: HookLimits,
    ) -> Result<Self, StopHookError> {
        if checks.len() > 256
            || checks
                .iter()
                .any(|c| !Path::new(&c.command.program).is_absolute())
        {
            return Err(StopHookError::Runner(
                "invalid sandbox verification preset".into(),
            ));
        }
        let directory = Handle::from_path(root)
            .map_err(|_| StopHookError::Runner("cannot bind verification workspace".into()))?;
        let mut commands = Vec::with_capacity(checks.len());
        let mut bindings = Vec::with_capacity(checks.len());
        for item in checks {
            // Keep failures in their original slots. A missing program must never become
            // authorized just because it appears later, nor silently drop out of the list.
            bindings.push(Binding::admit(root, &item));
            commands.push(item.command);
        }
        Ok(Self {
            hook: StopHook::new(commands, limits)?,
            runner: SandboxRunner {
                root: root.to_owned(),
                directory,
                bindings: bindings.into_iter(),
            },
        })
    }

    pub fn run_persisted(
        mut self,
        history: &mut History,
        id: &StopHookRunIdentity,
        context: StopHookRunContext<'_>,
    ) -> Result<HookOutcome, StopHookError> {
        self.hook
            .run_persisted(&mut self.runner, history, id, context)
    }
}

fn context(root: &Path) -> PermissionContext<'_> {
    PermissionContext {
        mode: AgentMode::SandboxAuto,
        workspace_root: root,
        plan_approved: false,
        approved_plan_scope: &[],
        can_intercept_effects: false,
        approved_operation_fingerprint: None,
        snapshot_fingerprint: None,
    }
}

fn operation(root: &Path, check: &CheckCommand, impact: OperationClass) -> PermissionOperation {
    let mut hash = blake3::Hasher::new_derive_key("Flint sandbox verification v1");
    for field in [
        root.as_os_str().as_encoded_bytes(),
        check.id.as_bytes(),
        check.program.as_bytes(),
    ]
    .into_iter()
    .chain(check.args.iter().map(String::as_bytes))
    {
        hash.update(&(field.len() as u64).to_le_bytes());
        hash.update(field);
    }
    PermissionOperation::new(
        impact,
        vec![PathBuf::from(&check.program)],
        impact != OperationClass::ReadOnly,
        hash.finalize().as_bytes().to_vec(),
    )
}

impl ProgramImage {
    fn open(path: &Path) -> Result<Self, &'static str> {
        if !path.is_absolute() {
            return Err("verification denied: relative program");
        }
        let program =
            fs::canonicalize(path).map_err(|_| "verification denied: program unavailable")?;
        #[cfg(windows)]
        if !program
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return Err("verification denied: expected a native executable");
        }
        let mut options = File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
            // Retain the original object without allowing in-place writes or ID reuse.
            options.share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
        }
        let image = options
            .open(&program)
            .and_then(Handle::from_file)
            .map_err(|_| "verification denied: program unavailable")?;
        Ok(Self {
            path: program,
            handle: image,
        })
    }
}

impl Binding {
    fn admit(root: &Path, item: &SandboxCheck) -> Result<Self, &'static str> {
        Self::resolve(root, item, item.approval.is_some())
    }

    fn resolve(root: &Path, item: &SandboxCheck, external: bool) -> Result<Self, &'static str> {
        let op = operation(root, &item.command, item.impact);
        let decision = evaluate_permission(&context(root), &op);
        if item.impact != OperationClass::ReadOnly {
            return Err("verification denied: uncontained or unknown effects");
        }
        let external_program = match (decision.action, decision.reason) {
            (PermissionAction::Allow, _) => false,
            (PermissionAction::RequireApproval, PermissionReason::OutsideWorkspace) if external => {
                true
            }
            _ => return Err("verification denied: program not authorized"),
        };
        let program = decision
            .resolved_targets
            .into_iter()
            .next()
            .ok_or("verification program not resolved")?;
        let image = ProgramImage::open(&program)?;
        if image.path != program {
            return Err("verification denied: program resolution changed");
        }
        if let Some(approval) = &item.approval {
            let original = approval.as_ref().map_err(|reason| *reason)?;
            if original.path != image.path || original.handle != image.handle {
                return Err("verification denied: approved program changed");
            }
        }
        Ok(Self {
            image,
            fingerprint: decision
                .operation_fingerprint
                .ok_or("verification identity unavailable")?,
            external_program,
        })
    }
}

impl Binding {
    fn revalidate(
        &self,
        root: &Path,
        directory: &Handle,
        check: &CheckCommand,
    ) -> io::Result<bool> {
        if fs::canonicalize(root)? != root
            || Handle::from_path(root)? != *directory
            || Handle::from_path(&self.image.path)? != self.image.handle
        {
            return Ok(false);
        }
        let mut ctx = context(root);
        ctx.approved_operation_fingerprint = self.external_program.then_some(self.fingerprint);
        let current = evaluate_permission(&ctx, &operation(root, check, OperationClass::ReadOnly));
        Ok(current.action == PermissionAction::Allow
            && current.operation_fingerprint == Some(self.fingerprint)
            && current.resolved_targets == [self.image.path.as_path()])
    }
}

impl StopHookRunner for SandboxRunner {
    fn run(
        &mut self,
        check: &CheckCommand,
        timeout: Duration,
        cancellation: &NativeToolCancellationToken,
    ) -> Result<CheckResult, StopHookError> {
        let started = Instant::now();
        let blocked = |reason: &str| CheckResult {
            check_id: check.id.clone(),
            exit_code: None,
            timed_out: false,
            cancelled: false,
            summary: reason.into(),
        };
        let binding = match self.bindings.next() {
            Some(Ok(binding)) => binding,
            Some(Err(reason)) => return Ok(blocked(reason)),
            None => return Err(StopHookError::Runner("missing verification binding".into())),
        };
        #[cfg(windows)]
        let Ok(_locks) = lock_launch_paths(&self.root, &binding.image.path) else {
            return Ok(blocked("verification denied: cannot lock launch paths"));
        };
        if !matches!(
            binding.revalidate(&self.root, &self.directory, check),
            Ok(true)
        ) {
            return Ok(blocked("verification denied: program or workspace changed"));
        }
        if cancellation.is_cancelled() {
            return Ok(CheckResult {
                cancelled: true,
                ..blocked("verification cancelled before launch")
            });
        }
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Ok(CheckResult {
                timed_out: true,
                ..blocked("verification timed out before launch")
            });
        }
        // Do not follow the caller's spelling (possibly a redirected alias) a second time.
        let mut command = Command::new(&binding.image.path);
        command.current_dir(&self.root);
        run_process(command, check, remaining, cancellation)
    }
}

fn lock_launch_paths(root: &Path, program: &Path) -> io::Result<Vec<File>> {
    use crate::path_guard::{lock_directories, lock_parent, open_regular};
    let mut locks = lock_directories(root)?;
    locks.extend(lock_parent(program)?);
    locks.push(open_regular(File::options().read(true), program)?);
    Ok(locks)
}

/// A host-installed, reviewed read-only adapter. Pinning the program grants no
/// execution rights. Each launch needs a fresh, durably approved invocation.
/// Never use this for project executables, shells or unsandboxed package scripts.
pub struct PinnedVerifier {
    root: PathBuf,
    directory: Handle,
    binding: Binding,
    command: CheckCommand,
    digest: [u8; 32],
}

impl PinnedVerifier {
    /// The reviewed test adapter receives the guarded project directory followed
    /// by the static program and its arguments as separate data. Never resolve or
    /// launch the suggested program on the host.
    pub fn pin_test_preset(
        root: &Path,
        adapter: &Path,
        selected: &flint_protocol::StopHookPresetInfo,
        stop: &NativeToolCancellationToken,
        deadline: Instant,
    ) -> Result<Self, &'static str> {
        if !cfg!(windows)
            || !adapter.is_absolute()
            || adapter.starts_with(root)
            || !(1..=3600).contains(&selected.timeout_secs)
            || adapter.file_name().is_none_or(|name| name != "test.exe")
        {
            return Err("invalid test adapter");
        }
        // Re-resolve in the actual checkout. A persisted path is never a launch root.
        let preset = StopHook::detect_presets(root)
            .map_err(|_| "cannot inspect verification project")?
            .into_iter()
            .find(|p| {
                p.id == selected.id
                    && p.program == selected.program
                    && p.args == selected.args
                    && p.working_directory.to_str() == Some(&selected.relative_workdir)
            })
            .ok_or("verification preset no longer matches this project")?;
        let mut project = root.to_owned();
        for component in preset.working_directory.components() {
            match component {
                std::path::Component::Normal(name) => project.push(name),
                std::path::Component::CurDir => (),
                _ => return Err("invalid verification directory"),
            }
        }
        let mut args = vec![
            project.to_str().ok_or("invalid project path")?.to_owned(),
            preset.program.into(),
        ];
        args.extend(preset.args.iter().map(|&arg| arg.to_owned()));
        let check = CheckCommand::new(
            "test",
            adapter.to_str().ok_or("invalid test adapter")?,
            args,
        );
        Self::bind(&project, &check, stop, deadline)
    }

    pub fn command(&self) -> &CheckCommand {
        &self.command
    }

    pub fn pin(
        root: &Path,
        check: &CheckCommand,
        stop: &NativeToolCancellationToken,
        deadline: Instant,
    ) -> Result<Self, &'static str> {
        let path = Path::new(&check.program);
        if !cfg!(windows)
            || !matches!(check.id.as_str(), "build" | "test")
            || check.args.len() != 1
            || Path::new(&check.args[0]) != root
            || !path.is_absolute()
            || path.starts_with(root)
        {
            return Err("invalid verification command");
        }
        Self::bind(root, check, stop, deadline)
    }

    fn bind(
        root: &Path,
        check: &CheckCommand,
        stop: &NativeToolCancellationToken,
        deadline: Instant,
    ) -> Result<Self, &'static str> {
        Self::bind_bounded(
            root,
            check,
            || stop.is_cancelled(),
            deadline,
            64 * 1024 * 1024,
        )
    }

    fn bind_bounded(
        root: &Path,
        check: &CheckCommand,
        cancelled: impl Fn() -> bool,
        deadline: Instant,
        max_bytes: u64,
    ) -> Result<Self, &'static str> {
        use std::io::Read;
        let path = Path::new(&check.program);
        let unavailable = "verification program unavailable or unsafe";
        let _locks =
            lock_launch_paths(root, path).map_err(|_| "cannot lock verification program")?;
        let directory = Handle::from_path(root).map_err(|_| "verification root unavailable")?;
        let item = SandboxCheck::new(check.clone(), OperationClass::ReadOnly);
        let binding = Binding::resolve(root, &item, true)?;
        if !binding.external_program || binding.image.path != path {
            return Err("verification program is not canonical");
        }
        #[cfg(windows)]
        if winapi_util::file::information(binding.image.handle.as_file())
            .map_err(|_| unavailable)?
            .number_of_links()
            != 1
        {
            return Err("verification program is not a single file");
        }
        let mut reader = binding.image.handle.as_file();
        let size = reader.metadata().map_err(|_| unavailable)?.len();
        if size == 0 || size > max_bytes {
            return Err("invalid verification program size");
        }
        let mut hash = blake3::Hasher::new();
        let mut buffer = [0u8; 32768];
        let mut remaining = size;
        while remaining > 0 {
            if cancelled() || Instant::now() >= deadline {
                return Err("verification admission stopped");
            }
            let n = buffer.len().min(remaining as usize);
            reader
                .read_exact(&mut buffer[..n])
                .map_err(|_| unavailable)?;
            hash.update(&buffer[..n]);
            remaining -= n as u64;
        }
        Ok(Self {
            root: root.to_owned(),
            directory,
            binding,
            command: item.command,
            digest: *hash.finalize().as_bytes(),
        })
    }

    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        self.binding.fingerprint
    }

    pub fn launch(
        &self,
        history: &mut History,
        request: &PermissionRequestRecord,
        timeout: Duration,
        cancellation: &NativeToolCancellationToken,
        on_consumed: impl FnOnce() -> Result<(), StopHookError>,
        on_line: impl Fn(&str) -> io::Result<()> + Send + Sync + 'static,
    ) -> Result<CheckResult, StopHookError> {
        let started = Instant::now();
        let check = &self.command;
        let path = &self.binding.image.path;
        let blocked = |reason: &str| CheckResult {
            check_id: check.id.clone(),
            exit_code: None,
            timed_out: false,
            cancelled: false,
            summary: reason.into(),
        };
        let Ok(mut locks) = lock_launch_paths(&self.root, path) else {
            return Ok(blocked("verification denied: cannot lock launch paths"));
        };
        if check.id == "test"
            && let Some(program) = check.args.get(1)
        {
            let Ok(marker) = super::presets::lock_marker(&self.root, program) else {
                return Ok(blocked(
                    "verification denied: project marker unavailable or unsafe",
                ));
            };
            locks.push(marker);
        }
        if request.target != check.program
            || request.arguments != check.args
            || request.operation != check.id
            || !matches!(
                self.binding.revalidate(&self.root, &self.directory, check),
                Ok(true)
            )
        {
            return Ok(blocked("verification denied: program or workspace changed"));
        }
        let Some(parent) = path.parent() else {
            return Ok(blocked("invalid verification program"));
        };
        // Do not inherit the daemon environment or search a project-controlled cwd.
        let mut command = Command::new(path);
        command.env_clear().current_dir(parent);
        if !history.consume_permission_request(
            &request.request_id,
            &request.session_id,
            &request.task_id,
            self.fingerprint(),
            super::unix_time_ms()?,
        )? {
            return Ok(blocked("verification denied: approval no longer valid"));
        }
        on_consumed()?;
        let remaining = timeout.saturating_sub(started.elapsed());
        if cancellation.is_cancelled() || remaining.is_zero() {
            return Ok(CheckResult {
                cancelled: cancellation.is_cancelled(),
                timed_out: remaining.is_zero(),
                ..blocked("verification stopped before launch")
            });
        }
        super::run_observed(
            command,
            check,
            remaining,
            cancellation,
            Some(std::sync::Arc::new(on_line)),
        )
    }
}
