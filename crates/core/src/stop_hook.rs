mod display;
mod presets;
mod sandbox;
pub use sandbox::{CliObserver, PinnedCli, PinnedVerifier, SandboxCheck, SandboxHook};

use flint_storage::{
    History, StopHookCheckRecord, StopHookCheckState, StopHookRunRecord, StopHookRunState,
};
use std::{
    fs,
    io::{self, Read},
    path::{Component, Path},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const MAX_SUMMARY_BYTES: usize = 4096;
const POLL_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckCommand {
    pub id: String,
    pub program: String,
    pub args: Vec<String>,
}

impl CheckCommand {
    pub fn new(id: impl Into<String>, program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            id: id.into(),
            program: program.into(),
            args,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookLimits {
    pub per_command: Duration,
    pub total: Duration,
    pub max_cost_micros: Option<u64>,
    pub max_repairs: u32,
    pub max_repeated_errors: u32,
}

impl Default for HookLimits {
    fn default() -> Self {
        Self {
            per_command: Duration::from_secs(60),
            total: Duration::from_secs(10 * 60),
            max_cost_micros: None,
            max_repairs: 3,
            max_repeated_errors: 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    pub check_id: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookOutcome {
    Passed {
        checks: Vec<CheckResult>,
    },
    FailedCheck {
        result: CheckResult,
    },
    Cancelled {
        completed: Vec<CheckResult>,
    },
    TimedOut {
        completed: Vec<CheckResult>,
        active_check: Option<CheckResult>,
    },
    BudgetExceeded {
        completed: Vec<CheckResult>,
        reason: BudgetReason,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetReason {
    Cost,
    RepairLimit,
    RepeatedErrorLimit,
}

#[derive(Debug, Clone, Copy)]
pub struct StopHookRunContext<'a> {
    pub cancellation: &'a crate::NativeToolCancellationToken,
    pub estimated_cost_micros: Option<u64>,
    pub repair_attempt: u32,
    pub repeated_error_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopHookRunIdentity {
    pub run_id: String,
    pub session_id: String,
    pub task_id: String,
    pub turn_id: String,
}

#[derive(Debug, thiserror::Error)]
pub enum StopHookError {
    #[error("stop hook command {check_id} could not start: {source}")]
    Start { check_id: String, source: io::Error },
    #[error("stop hook runner failed: {0}")]
    Runner(String),
    #[error(transparent)]
    Storage(#[from] flint_storage::HistoryError),
    #[error("stop hook persistence refused a state transition")]
    PersistenceState,
    #[error("system clock is outside the supported range")]
    Clock,
}

pub trait StopHookRunner {
    fn run(
        &mut self,
        check: &CheckCommand,
        timeout: Duration,
        cancellation: &crate::NativeToolCancellationToken,
    ) -> Result<CheckResult, StopHookError>;
}

#[derive(Debug, Default)]
pub struct ProcessCommandRunner;

impl StopHookRunner for ProcessCommandRunner {
    fn run(
        &mut self,
        check: &CheckCommand,
        timeout: Duration,
        cancellation: &crate::NativeToolCancellationToken,
    ) -> Result<CheckResult, StopHookError> {
        run_process(Command::new(&check.program), check, timeout, cancellation)
    }
}

pub(crate) fn run_process(
    command: Command,
    check: &CheckCommand,
    timeout: Duration,
    cancellation: &crate::NativeToolCancellationToken,
) -> Result<CheckResult, StopHookError> {
    run_observed(command, check, timeout, cancellation, None)
}

fn run_observed(
    mut command: Command,
    check: &CheckCommand,
    timeout: Duration,
    cancellation: &crate::NativeToolCancellationToken,
    display: Option<display::Sink>,
) -> Result<CheckResult, StopHookError> {
    command
        .args(&check.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let started = Instant::now();
    #[cfg(windows)]
    let mut command = {
        use process_wrap::std::{CommandWrap, JobObject, KillOnDrop};
        // The leader starts suspended until job assignment. Poll the entire job, not
        // just the leader. The last job handle closing also covers abrupt owner death.
        let mut wrapped = CommandWrap::from(command);
        wrapped.wrap(JobObject).wrap(KillOnDrop);
        wrapped
    };
    let mut child = command.spawn().map_err(|source| StopHookError::Start {
        check_id: check.id.clone(),
        source,
    })?;
    #[cfg(windows)]
    let pipes = (child.stdout().take(), child.stderr().take());
    #[cfg(not(windows))]
    let pipes = (child.stdout.take(), child.stderr.take());
    let stdout = drain_output(pipes.0, display.as_ref().map(std::sync::Arc::clone));
    let stderr = drain_output(pipes.1, display);
    let status = loop {
        let status = match child.try_wait() {
            Ok(status) => status,
            Err(error) => {
                terminate_process_tree(&mut child)
                    .map_err(|termination| StopHookError::Runner(termination.to_string()))?;
                join_output(stdout, stderr)?;
                return Err(StopHookError::Runner(error.to_string()));
            }
        };
        // A zero exit first observed after the deadline is not evidence of a timely pass.
        let cancelled = cancellation.is_cancelled();
        let remaining = timeout.saturating_sub(started.elapsed());
        if cancelled || remaining.is_zero() {
            if status.is_none() {
                terminate_process_tree(&mut child)
                    .map_err(|error| StopHookError::Runner(error.to_string()))?;
            }
            join_output(stdout, stderr)?;
            return Ok(CheckResult {
                check_id: check.id.clone(),
                exit_code: None,
                timed_out: !cancelled,
                cancelled,
                summary: if cancelled {
                    "command was cancelled and its process tree was terminated".to_owned()
                } else {
                    "command timed out and was terminated".to_owned()
                },
            });
        }
        if let Some(status) = status {
            break status;
        }
        thread::sleep(POLL_INTERVAL.min(remaining));
    };
    let output = join_output(stdout, stderr)?;
    Ok(CheckResult {
        check_id: check.id.clone(),
        exit_code: status.code(),
        timed_out: false,
        cancelled: false,
        summary: summarize_output(&output),
    })
}

pub struct StopHook {
    checks: Vec<CheckCommand>,
    limits: HookLimits,
}

/// Display data only. Even a standard test command may run untrusted project code.
/// A host must obtain explicit opt-in and revalidate the directory and executable
/// under its execution policy before preparing any check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopHookPreset {
    pub id: String,
    /// Workspace-relative path, with "." denoting the root.
    pub working_directory: std::path::PathBuf,
    pub program: &'static str,
    pub args: &'static [&'static str],
    pub timeout: Duration,
    pub description_zh: &'static str,
    pub description_en: &'static str,
    pub enabled: bool,
}

/// A root-level suggestion, never an approved check. The host must obtain
/// explicit opt-in and revalidate the project and tool before any execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestedPreset {
    pub name: &'static str,
    pub description: &'static str,
    pub program: &'static str,
    pub args: &'static [&'static str],
    /// Fixed basenames only. No manifest text or user-provided paths.
    pub trigger_files: Vec<&'static str>,
    pub enabled: bool,
}

fn is_regular_marker(root: &Path, name: &'static str) -> io::Result<bool> {
    match fs::symlink_metadata(root.join(name)) {
        Ok(meta) => {
            // Windows reparse points are not necessarily symbolic links.
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Ok(false);
                }
            }
            Ok(meta.is_file())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

impl StopHook {
    /// Suggest checks from root marker metadata only. Unlike the selectable
    /// sandbox presets, these do not scan subprojects or register any checks.
    pub fn suggest_presets(workspace_root: &Path) -> io::Result<Vec<SuggestedPreset>> {
        // Check before absolute() can normalize away a parent component.
        if workspace_root.as_os_str().is_empty()
            || workspace_root
                .components()
                .any(|c| c == Component::ParentDir)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let root = std::path::absolute(workspace_root)?;
        #[cfg(windows)]
        if !matches!(
            root.components().next(),
            Some(Component::Prefix(p))
                if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))
        ) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let _guards = crate::path_guard::lock_directories(&root)?;
        if !fs::symlink_metadata(&root)?.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        let has = |name| is_regular_marker(&root, name);
        let mut suggestions = Vec::new();
        let mut add = |name, description, program, args: &'static [&'static str], trigger_files| {
            suggestions.push(SuggestedPreset {
                name,
                description,
                program,
                args,
                trigger_files,
                enabled: false,
            });
        };
        if has("Cargo.toml")? {
            add(
                "Rust check",
                "Check Rust code. Build scripts may run.",
                "cargo",
                &["check"],
                vec!["Cargo.toml"],
            );
            add(
                "Rust tests",
                "Run Rust tests and build scripts.",
                "cargo",
                &["test"],
                vec!["Cargo.toml"],
            );
        }
        if has("package.json")? {
            let mut markers = vec!["package.json"];
            // Prefer pnpm to Yarn in mixed-lockfile checkouts. Never parse or
            // interpolate package scripts, even when a test script is missing.
            let (manager, type_args): (_, &'static [&'static str]) = if has("pnpm-lock.yaml")? {
                markers.push("pnpm-lock.yaml");
                ("pnpm", &["exec", "tsc", "--noEmit"])
            } else if has("yarn.lock")? {
                markers.push("yarn.lock");
                ("yarn", &["run", "tsc", "--noEmit"])
            } else {
                (
                    "npm",
                    &["exec", "--offline", "--no", "--", "tsc", "--noEmit"],
                )
            };
            add(
                "Node.js tests",
                "Run the project's test and lifecycle scripts.",
                manager,
                &["test"],
                markers.clone(),
            );
            if has("tsconfig.json")? {
                markers.push("tsconfig.json");
                add(
                    "TypeScript check",
                    "Check types with the project's TypeScript compiler without emitting files.",
                    manager,
                    type_args,
                    markers,
                );
            }
        }
        let mut python = Vec::new();
        for name in ["pyproject.toml", "pytest.ini"] {
            if has(name)? {
                python.push(name);
            }
        }
        if !python.is_empty() {
            add(
                "Python tests",
                "Run pytest. Project plugins may load.",
                "pytest",
                &[],
                python,
            );
        }
        if has("pubspec.yaml")? {
            add(
                "Flutter analysis",
                "Analyze Dart code in the Flutter project.",
                "flutter",
                &["analyze"],
                vec!["pubspec.yaml"],
            );
            add(
                "Flutter tests",
                "Run Flutter project tests.",
                "flutter",
                &["test"],
                vec!["pubspec.yaml"],
            );
        }
        if has("go.mod")? {
            add(
                "Go tests",
                "Run tests for all packages in the Go module.",
                "go",
                &["test", "./..."],
                vec!["go.mod"],
            );
        }
        Ok(suggestions)
    }

    /// Inspect marker metadata at the root and up to two subproject levels.
    /// No manifest contents, executable discovery, approval or launch is involved.
    pub fn detect_presets(workspace_root: &std::path::Path) -> io::Result<Vec<StopHookPreset>> {
        presets::detect(workspace_root)
    }

    pub fn new(checks: Vec<CheckCommand>, limits: HookLimits) -> Result<Self, StopHookError> {
        if checks.is_empty() {
            return Err(StopHookError::Runner(
                "a stop hook requires at least one pre-approved check".to_owned(),
            ));
        }
        let mut ids = std::collections::BTreeSet::new();
        if checks.iter().any(|check| !ids.insert(check.id.clone())) {
            return Err(StopHookError::Runner(
                "stop hook check ids must be unique".to_owned(),
            ));
        }
        if checks
            .iter()
            .any(|check| check.id.trim().is_empty() || check.program.trim().is_empty())
        {
            return Err(StopHookError::Runner(
                "stop hook checks require stable ids and programs".to_owned(),
            ));
        }
        if limits.per_command.is_zero() || limits.total.is_zero() {
            return Err(StopHookError::Runner(
                "stop hook time limits must be positive".to_owned(),
            ));
        }
        Ok(Self { checks, limits })
    }

    pub fn run<R: StopHookRunner>(
        &self,
        runner: &mut R,
        cancellation: &crate::NativeToolCancellationToken,
        estimated_cost_micros: Option<u64>,
    ) -> Result<HookOutcome, StopHookError> {
        self.run_with_context(
            runner,
            StopHookRunContext {
                cancellation,
                estimated_cost_micros,
                repair_attempt: 0,
                repeated_error_count: 0,
            },
        )
    }

    pub fn run_with_context<R: StopHookRunner>(
        &self,
        runner: &mut R,
        context: StopHookRunContext<'_>,
    ) -> Result<HookOutcome, StopHookError> {
        if let Some(max) = self.limits.max_cost_micros
            && context.estimated_cost_micros.is_none_or(|cost| cost > max)
        {
            return Ok(HookOutcome::BudgetExceeded {
                completed: Vec::new(),
                reason: BudgetReason::Cost,
            });
        }
        if context.repair_attempt > self.limits.max_repairs {
            return Ok(HookOutcome::BudgetExceeded {
                completed: Vec::new(),
                reason: BudgetReason::RepairLimit,
            });
        }
        if context.repeated_error_count > self.limits.max_repeated_errors {
            return Ok(HookOutcome::BudgetExceeded {
                completed: Vec::new(),
                reason: BudgetReason::RepeatedErrorLimit,
            });
        }
        let started = Instant::now();
        let mut completed = Vec::with_capacity(self.checks.len());
        for check in &self.checks {
            if context.cancellation.is_cancelled() {
                return Ok(HookOutcome::Cancelled { completed });
            }
            if started.elapsed() >= self.limits.total {
                return Ok(HookOutcome::TimedOut {
                    completed,
                    active_check: None,
                });
            }
            let remaining = self.limits.total.saturating_sub(started.elapsed());
            let timeout = self.limits.per_command.min(remaining);
            let result = match runner.run(check, timeout, context.cancellation) {
                Ok(result) => result,
                Err(StopHookError::Start { check_id, source }) => {
                    return Ok(HookOutcome::FailedCheck {
                        result: CheckResult {
                            check_id,
                            exit_code: None,
                            timed_out: false,
                            cancelled: false,
                            summary: format!(
                                "check could not start, OS error kind {:?}",
                                source.kind()
                            ),
                        },
                    });
                }
                Err(error) => return Err(error),
            };
            if result.timed_out {
                if started.elapsed() >= self.limits.total {
                    return Ok(HookOutcome::TimedOut {
                        completed,
                        active_check: Some(result),
                    });
                }
                return Ok(HookOutcome::FailedCheck { result });
            }
            if result.cancelled {
                return Ok(HookOutcome::Cancelled { completed });
            }
            if result.exit_code != Some(0) {
                return Ok(HookOutcome::FailedCheck { result });
            }
            completed.push(result);
            if started.elapsed() >= self.limits.total {
                return Ok(HookOutcome::TimedOut {
                    completed,
                    active_check: None,
                });
            }
        }
        if completed.len() != self.checks.len() {
            return Err(StopHookError::Runner(
                "stop hook did not execute the complete approved checklist".to_owned(),
            ));
        }
        if context.cancellation.is_cancelled() {
            return Ok(HookOutcome::Cancelled { completed });
        }
        Ok(HookOutcome::Passed { checks: completed })
    }

    /// Run the frozen checklist on a dedicated blocking worker and persist each check transition.
    pub fn run_persisted<R: StopHookRunner>(
        &self,
        runner: &mut R,
        history: &mut History,
        identity: &StopHookRunIdentity,
        context: StopHookRunContext<'_>,
    ) -> Result<HookOutcome, StopHookError> {
        let created_at_ms = unix_time_ms()?;
        let checks = self
            .checks
            .iter()
            .enumerate()
            .map(|(index, check)| {
                Ok(StopHookCheckRecord {
                    ordinal: u32::try_from(index).map_err(|_| {
                        StopHookError::Runner("too many stop hook checks".to_owned())
                    })?,
                    check_id: check.id.clone(),
                    program: check.program.clone(),
                    args: check.args.clone(),
                    state: StopHookCheckState::Pending,
                    started_at_ms: None,
                    completed_at_ms: None,
                    exit_code: None,
                    summary: None,
                })
            })
            .collect::<Result<Vec<_>, StopHookError>>()?;
        history.start_stop_hook_run(&StopHookRunRecord {
            run_id: identity.run_id.clone(),
            session_id: identity.session_id.clone(),
            task_id: identity.task_id.clone(),
            turn_id: identity.turn_id.clone(),
            state: StopHookRunState::Running,
            created_at_ms,
            completed_at_ms: None,
            checks,
        })?;

        let result = {
            let mut durable_runner = PersistedRunner {
                inner: runner,
                history,
                run_id: &identity.run_id,
            };
            self.run_with_context(&mut durable_runner, context)
        };
        let state = match result.as_ref() {
            Ok(HookOutcome::Passed { .. }) => StopHookRunState::Passed,
            // A per-command timeout is repairable, but its durable evidence is TimedOut,
            // not a failed exit status. Do not leave a running row for crash recovery.
            Ok(HookOutcome::FailedCheck { result }) if result.timed_out => {
                StopHookRunState::TimedOut
            }
            Ok(HookOutcome::FailedCheck { .. }) | Err(_) => StopHookRunState::Failed,
            Ok(HookOutcome::Cancelled { .. }) => StopHookRunState::Cancelled,
            Ok(HookOutcome::TimedOut { .. }) => StopHookRunState::TimedOut,
            Ok(HookOutcome::BudgetExceeded { .. }) => StopHookRunState::BudgetExceeded,
        };
        let completed_at_ms = unix_time_ms()?;
        if !history.finish_stop_hook_run(&identity.run_id, state, completed_at_ms)? {
            return Err(StopHookError::PersistenceState);
        }
        result
    }
}

struct PersistedRunner<'a, R> {
    inner: &'a mut R,
    history: &'a mut History,
    run_id: &'a str,
}

impl<R: StopHookRunner> StopHookRunner for PersistedRunner<'_, R> {
    fn run(
        &mut self,
        check: &CheckCommand,
        timeout: Duration,
        cancellation: &crate::NativeToolCancellationToken,
    ) -> Result<CheckResult, StopHookError> {
        if !self
            .history
            .start_stop_hook_check(self.run_id, &check.id, unix_time_ms()?)?
        {
            return Err(StopHookError::PersistenceState);
        }
        match self.inner.run(check, timeout, cancellation) {
            Ok(mut result) => {
                if result.check_id != check.id {
                    if !self.history.finish_stop_hook_check(
                        self.run_id,
                        &check.id,
                        StopHookCheckState::Failed,
                        None,
                        "runner returned a result for a different checklist item",
                        unix_time_ms()?,
                    )? {
                        return Err(StopHookError::PersistenceState);
                    }
                    return Err(StopHookError::Runner(
                        "runner returned a result for a different checklist item".to_owned(),
                    ));
                }
                result.summary = redact_summary(&result.summary);
                let (state, exit_code) = if result.cancelled {
                    (StopHookCheckState::Cancelled, None)
                } else if result.timed_out {
                    (StopHookCheckState::TimedOut, None)
                } else if result.exit_code == Some(0) {
                    (StopHookCheckState::Passed, Some(0))
                } else {
                    (StopHookCheckState::Failed, result.exit_code)
                };
                if !self.history.finish_stop_hook_check(
                    self.run_id,
                    &check.id,
                    state,
                    exit_code,
                    &result.summary,
                    unix_time_ms()?,
                )? {
                    return Err(StopHookError::PersistenceState);
                }
                Ok(result)
            }
            Err(error) => {
                let summary = match &error {
                    StopHookError::Start { .. } => "check could not start",
                    _ => "runner failed before a check result was recorded",
                };
                if !self.history.finish_stop_hook_check(
                    self.run_id,
                    &check.id,
                    StopHookCheckState::Failed,
                    None,
                    summary,
                    unix_time_ms()?,
                )? {
                    return Err(StopHookError::PersistenceState);
                }
                Err(error)
            }
        }
    }
}

fn unix_time_ms() -> Result<u64, StopHookError> {
    let duration = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| StopHookError::Clock)?;
    u64::try_from(duration.as_millis()).map_err(|_| StopHookError::Clock)
}

fn redact_summary(summary: &str) -> String {
    let mut output = String::new();
    for line in summary.lines() {
        let safe_line = redact_line(line);
        if output
            .len()
            .saturating_add(safe_line.len())
            .saturating_add(1)
            > MAX_SUMMARY_BYTES
        {
            break;
        }
        output.push_str(&safe_line);
        output.push('\n');
    }
    output
}

type OutputThread = thread::JoinHandle<io::Result<Vec<u8>>>;

fn drain_output(
    reader: Option<impl Read + Send + 'static>,
    display: Option<display::Sink>,
) -> OutputThread {
    thread::spawn(move || {
        let Some(mut reader) = reader else {
            return Err(io::Error::other("missing verification output pipe"));
        };
        let mut kept = Vec::new();
        let mut lines = display.map(display::Lines::new);
        let mut buffer = [0_u8; 1024];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    if let Some(lines) = &mut lines {
                        lines.accept(&buffer[..count])?;
                    }
                    if kept.len() < MAX_SUMMARY_BYTES {
                        kept.extend_from_slice(
                            &buffer[..count.min(MAX_SUMMARY_BYTES - kept.len())],
                        );
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        if let Some(lines) = lines {
            lines.finish()?;
        }
        Ok(kept)
    })
}

fn join_output(stdout: OutputThread, stderr: OutputThread) -> Result<Vec<u8>, StopHookError> {
    // Join both workers even if one failed. Never put child output into error messages.
    let collect = |worker: OutputThread| {
        worker
            .join()
            .map_err(|_| StopHookError::Runner("output collector panicked".into()))?
            .map_err(|_| StopHookError::Runner("output collection failed".into()))
    };
    let (output, error) = (collect(stdout), collect(stderr));
    let mut output = output?;
    let error = error?;
    if output.len() < MAX_SUMMARY_BYTES {
        output.extend_from_slice(&error[..error.len().min(MAX_SUMMARY_BYTES - output.len())]);
    }
    Ok(output)
}

fn summarize_output(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut summary = String::new();
    for line in text.lines() {
        let line = redact_line(line);
        if summary.len().saturating_add(line.len()).saturating_add(1) > MAX_SUMMARY_BYTES {
            break;
        }
        summary.push_str(&line);
        summary.push('\n');
    }
    summary
}

pub fn redact_line(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    if [
        concat!("api_", "key"),
        concat!("api-", "key"),
        concat!("api", "key"),
        concat!("author", "ization"),
        concat!("bear", "er "),
        concat!("pass", "word"),
        concat!("sec", "ret"),
        concat!("crede", "ntial"),
        concat!("acces", "s_key"),
        concat!("privat", "e_key"),
        concat!("coo", "kie"),
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        "[redacted sensitive output]".to_owned()
    } else {
        line.to_owned()
    }
}

#[cfg(windows)]
fn terminate_process_tree(child: &mut Box<dyn process_wrap::std::ChildWrapper>) -> io::Result<()> {
    child.start_kill()?;
    let started = Instant::now();
    while child.try_wait()?.is_none() {
        if started.elapsed() >= Duration::from_secs(2) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "verification job did not drain",
            ));
        }
        thread::sleep(POLL_INTERVAL);
    }
    Ok(())
}

#[cfg(not(windows))]
fn terminate_process_tree(child: &mut std::process::Child) -> io::Result<()> {
    child.kill()?;
    child.wait()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_read_errors_do_not_masquerade_as_eof() {
        struct BrokenReader;
        impl Read for BrokenReader {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("fixture output must not be recorded"))
            }
        }
        let failed = drain_output(Some(BrokenReader), None);
        let other = drain_output(Some(io::empty()), None);
        assert!(
            matches!(join_output(failed, other), Err(StopHookError::Runner(reason)) if reason == "output collection failed")
        );
    }
}
