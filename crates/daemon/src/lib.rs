//! Exclusive execution owner, isolated worktrees and local session transport.
pub mod acceptance;
pub mod byok;
mod code;
mod desktop;
#[cfg(windows)]
pub use desktop::updater::{
    CURRENT as RELEASE_VERSION, cleanup_updater, recover_update, run_updater, uninstall_updates,
};
mod history;
mod reports;
pub use reports::{LocalReport, ReportChange, ReportPage, ReportTurn};
mod ipc;
pub use history::SessionHistory;
pub use ipc::{LocalHistoryClient, LocalHistoryEndpoint, LocalHistoryServer, LocalIpcError};
// Local plugin commands share the host's store and filesystem guards without
// acquiring a second execution owner.
#[cfg(unix)]
pub use flint_cli_host::unix_fs;
#[cfg(windows)]
pub use flint_core::lock_directories;
pub use flint_core::plugins;
pub use flint_storage as storage;
pub use private_fs::PrivateDir;
mod tools;
mod worktree;
pub use tools::{ApprovalPort, ApprovalPrompt, ToolCall};
pub use worktree::Worktree;

use flint_core::{
    HookLimits, HookOutcome, SandboxCheck, SandboxHook, StopHookError, StopHookRunContext,
    StopHookRunIdentity,
};
use flint_protocol::TaskState;
use flint_storage::{History, HistoryError};
use std::{
    fs::{self, File},
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, thiserror::Error)]
pub enum ExecutionError {
    #[error("another execution owner is active")]
    Busy,
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    History(#[from] HistoryError),
    #[error(transparent)]
    Hook(#[from] StopHookError),
    #[error(transparent)]
    Byok(#[from] flint_core::ByokError),
    #[error(transparent)]
    Accounting(#[from] flint_core::AccountingError),
    #[error(transparent)]
    Native(#[from] flint_core::NativeToolError),
    #[error("unresolved, invalid or expired tool approval")]
    Approval,
    #[error("invalid or overlapping workspace and private history roots")]
    Workspace,
    #[error("the execution worker stopped unexpectedly")]
    Worker,
    #[error("execution worker stopped and interruption recovery failed: {0}")]
    WorkerRecovery(#[source] HistoryError),
    #[error("unexpected persisted task state")]
    State,
}

type Result<T> = std::result::Result<T, ExecutionError>;

fn now_ms() -> Result<u64> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| StopHookError::Clock)?;
    u64::try_from(elapsed.as_millis()).map_err(|_| StopHookError::Clock.into())
}

/// Synchronous host entry point, not for use on an async executor. A single scoped worker
/// owns SQLite, subprocesses and the lifetime of the OS lock, including during recovery.
pub fn run_headless<T: Send>(
    store: &Path,
    work: impl FnOnce(&mut ExecutionWorker) -> Result<T> + Send,
) -> Result<T> {
    thread::scope(|scope| {
        thread::Builder::new()
            .name("flint-execution".into())
            .spawn_scoped(scope, || {
                let mut worker = ExecutionWorker::acquire(store)?;
                // Unwinding drops the callback's tasks and transaction guards. Never
                // resume dispatch or expose this worker again after a panic. Only run
                // the exclusive recovery transaction, still holding the owner lock.
                let result = catch_unwind(AssertUnwindSafe(|| work(&mut worker)));
                match result {
                    Ok(outcome) => {
                        worker.history.disconnect_execution_approvals(now_ms()?)?;
                        outcome
                    }
                    Err(_) => {
                        worker
                            .history
                            .recover_incomplete_stop_hook_runs(now_ms()?)
                            .map_err(ExecutionError::WorkerRecovery)?;
                        Err(ExecutionError::Worker)
                    }
                }
            })?
            .join()
            .map_err(|_| ExecutionError::Worker)?
    })
}

pub struct ExecutionWorker {
    store: PathBuf,
    history: History,
    interrupted: u64,
    // Drop last. Never unlink the locked file: another owner could lock a new inode.
    _owner: std::sync::Arc<ExecutionLock>,
}

struct ExecutionLock(File);

impl Drop for ExecutionLock {
    fn drop(&mut self) {
        // All chat writers share this guard. Explicit unlock on the last drop
        // avoids a fork on another thread keeping the lock until exec.
        if self.0.unlock().is_err() {
            eprintln!("execution lock release failed");
        }
    }
}

impl ExecutionWorker {
    fn acquire(store: &Path) -> Result<Self> {
        fs::create_dir_all(store)?;
        let store = fs::canonicalize(store)?;
        let owner = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(store.join("execution.lock"))?;
        owner.try_lock().map_err(|err| match err {
            fs::TryLockError::WouldBlock => ExecutionError::Busy,
            fs::TryLockError::Error(err) => ExecutionError::Io(err),
        })?;
        let mut history = History::open(&store)?;
        let interrupted = history.recover_incomplete_stop_hook_runs(now_ms()?)?;
        Ok(Self {
            store,
            history,
            interrupted,
            _owner: std::sync::Arc::new(ExecutionLock(owner)),
        })
    }

    pub fn interrupted_runs(&self) -> u64 {
        self.interrupted
    }

    pub fn state(&self, run_id: &str) -> Result<Option<TaskState>> {
        Ok(self.history.execution_state(run_id)?)
    }

    /// Trusted host admission only: the preset contains the complete plan + required checks,
    /// reviewed for read-only effects and free of credentials. Never accept command text or
    /// classifications from a model, a tool result, or the completion request.
    pub fn start_sandbox_task(
        &mut self,
        workspace: &Path,
        id: StopHookRunIdentity,
        checks: Vec<SandboxCheck>,
        limits: HookLimits,
    ) -> Result<RunningTask<'_>> {
        let workspace = fs::canonicalize(workspace)?;
        if !workspace.is_dir()
            || workspace.starts_with(&self.store)
            || self.store.starts_with(&workspace)
        {
            return Err(ExecutionError::Workspace);
        }
        let hook = SandboxHook::new(&workspace, checks, limits)?;
        let tools = tools::TaskTools::open(&workspace, &self.store)?;
        self.history.start_execution(
            &id.session_id,
            &id.task_id,
            &id.turn_id,
            &id.run_id,
            now_ms()?,
        )?;
        Ok(RunningTask {
            worker: self,
            id,
            hook,
            tools,
        })
    }
}

/// A non-cloneable, one-use capability. Only admission chooses the checklist.
pub struct RunningTask<'a> {
    worker: &'a mut ExecutionWorker,
    id: StopHookRunIdentity,
    hook: SandboxHook,
    tools: tools::TaskTools,
}

#[derive(Debug)]
pub struct Verification {
    pub state: TaskState,
    pub evidence: HookOutcome,
}

impl RunningTask<'_> {
    /// A model's completion claim is just a trigger. This slice stops on failure instead of
    /// scheduling repairs. Counters and estimates belong to the backend, not model output.
    pub fn request_completion(self, context: StopHookRunContext<'_>) -> Result<Verification> {
        if !self.tools.ready() || self.worker.state(&self.id.run_id)? != Some(TaskState::Running) {
            return Err(ExecutionError::Approval);
        }
        let evidence = self
            .hook
            .run_persisted(&mut self.worker.history, &self.id, context)?;
        let expected = match &evidence {
            HookOutcome::Passed { .. } => TaskState::Completed,
            HookOutcome::FailedCheck { .. } | HookOutcome::TimedOut { .. } => TaskState::Failed,
            HookOutcome::Cancelled { .. } => TaskState::Cancelled,
            HookOutcome::BudgetExceeded { .. } => TaskState::BudgetExceeded,
        };
        let state = self
            .worker
            .state(&self.id.run_id)?
            .ok_or(ExecutionError::State)?;
        if state != expected {
            return Err(ExecutionError::State);
        }
        Ok(Verification { state, evidence })
    }
}
