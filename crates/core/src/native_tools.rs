use crate::path_guard::{lock_directories, lock_parent, open_regular};
use crate::{
    OperationClass, PermissionAction, PermissionContext, PermissionDecision, PermissionOperation,
    PermissionReason, evaluate_permission, permission::file_identity,
};
#[cfg(unix)]
use flint_cli_host::unix_fs;
use flint_protocol::AgentMode;
use flint_storage::{
    History, PermissionRequestRecord, PermissionRequestState, SnapshotFile, SnapshotRecord,
    StoredBytes,
};
use glob::Pattern;
use std::{
    collections::VecDeque,
    fs::{self, File},
    io::{self, BufRead, BufReader, Cursor, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

mod discovery;
mod edit;
mod git_stat;
mod outline;
mod shell;
mod snapshots;
mod undo;

pub use shell::WorkspaceCommand;

const MAX_READ_RANGE: u64 = 1024 * 1024;
const MAX_EDIT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PATCH_BYTES: usize = 1024 * 1024;
const MAX_SEARCH_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SEARCH_LINE_BYTES: usize = 64 * 1024;
const MAX_SEARCH_OUTPUT_BYTES: usize = 1024 * 1024;
const MAX_SEARCH_MATCHES: usize = 500;
const MAX_GLOB_ENTRIES: usize = 100_000;
const MAX_GLOB_MATCHES: usize = 1000;
const MAX_READ_LINES: usize = 500;
const MAX_READ_LINES_BYTES: usize = 256 * 1024;
const MAX_LIST_DIR_DEPTH: usize = 4;
const MAX_LIST_DIR_ENTRIES: usize = 500;
const MAX_GIT_OUTPUT_BYTES: usize = 1024 * 1024;
const APPROVAL_TTL_MS: u64 = 5 * 60 * 1000;
static REQUEST_NONCE: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, thiserror::Error)]
pub enum NativeToolError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    History(#[from] flint_storage::HistoryError),
    #[error(transparent)]
    Walk(#[from] walkdir::Error),
    #[error("invalid native tool input: {0}")]
    InvalidInput(&'static str),
    #[error("invalid native tool input: {0}")]
    PatchMismatch(String),
    #[error("permission request does not match this immutable operation")]
    ApprovalMismatch,
    #[error("native effect requires reconciliation")]
    ReconciliationRequired,
    #[error("target changed after permission or snapshot evaluation")]
    TargetChanged,
    #[error("native tool call was cancelled")]
    Cancelled,
    #[error("native tool call exceeded its deadline")]
    TimedOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeToolKind {
    ReadFile,
    ReadLines,
    Glob,
    Search,
    ListDir,
    GitRead,
    GitDiffStat,
    SymbolOutline,
    WriteFile,
    ReplaceInFile,
    ApplyPatch,
    RunWorkspaceCommand,
    DeleteFile,
}

#[derive(Debug, Clone, Default)]
pub struct NativeToolCancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl NativeToolCancellationToken {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum NativeToolResult {
    Completed {
        output: String,
        snapshot_id: Option<String>,
    },
    AwaitingApproval {
        request: Box<PermissionRequestRecord>,
        reason: PermissionReason,
    },
    Denied {
        reason: PermissionReason,
    },
}

pub struct NativeToolContext<'a> {
    pub session_id: &'a str,
    pub task_id: &'a str,
    pub turn_id: &'a str,
    pub call_id: &'a str,
    pub mode: AgentMode,
    pub plan_approved: bool,
    pub approved_plan_scope: &'a [PathBuf],
    pub can_intercept_effects: bool,
    pub approval_request_id: Option<&'a str>,
    pub now_ms: u64,
    pub deadline: Instant,
    pub cancellation: NativeToolCancellationToken,
}

impl NativeToolContext<'_> {
    // A grant must not transfer between calls, even with identical targets and arguments.
    fn bind(&self, kind: NativeToolKind, args: &[u8]) -> Vec<u8> {
        let mut hash = blake3::Hasher::new_derive_key("Flint native approval context v1");
        for field in [tool_name(kind), self.call_id] {
            hash.update(&(field.len() as u64).to_le_bytes());
            hash.update(field.as_bytes());
        }
        hash.update(&[
            self.mode as u8,
            u8::from(self.plan_approved),
            u8::from(self.can_intercept_effects),
        ]);
        for scope in self.approved_plan_scope {
            let bytes = scope.as_os_str().as_encoded_bytes();
            hash.update(&(bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        }
        hash.update(blake3::hash(args).as_bytes());
        hash.finalize().as_bytes().to_vec()
    }

    fn check_active(&self) -> Result<(), NativeToolError> {
        if self.cancellation.is_cancelled() {
            return Err(NativeToolError::Cancelled);
        }
        if Instant::now() >= self.deadline {
            return Err(NativeToolError::TimedOut);
        }
        Ok(())
    }
}

pub struct NativeTools {
    workspace_root: PathBuf,
    directory: same_file::Handle,
    history: History,
}

#[derive(Default)]
struct FileState {
    exists: bool,
    read_only: bool,
    bytes: Vec<u8>,
    metadata: Option<fs::Metadata>,
    identity: Option<[u8; 32]>,
}

// A linked checkout's .git is a file that controls where Git finds the
// repository. Neither that pointer nor Git's internal files are project data.
fn git_metadata(name: &std::ffi::OsStr) -> bool {
    name.eq_ignore_ascii_case(".git")
}

// Directory junctions and other Windows reparse points need not report
// FileType::is_symlink. Never descend through either kind of indirection.
fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

impl NativeTools {
    /// Synchronous native tools must run on a dedicated blocking worker. `History` uses SQLite
    /// and Blob IO directly and must never be called on a Tokio executor thread.
    pub fn open(workspace_root: &Path, history: History) -> Result<Self, NativeToolError> {
        let workspace_root = fs::canonicalize(workspace_root)?;
        if !workspace_root.is_dir() {
            return Err(NativeToolError::InvalidInput(
                "workspace root is not a directory",
            ));
        }
        if history.schema_version() < 9 {
            return Err(NativeToolError::InvalidInput(
                "history schema does not support native effect auditing",
            ));
        }
        let _locks = lock_directories(&workspace_root)?;
        Ok(Self {
            directory: same_file::Handle::from_path(&workspace_root)?,
            workspace_root,
            history,
        })
    }

    fn guard_workspace(&self) -> Result<Vec<File>, NativeToolError> {
        let locks =
            lock_directories(&self.workspace_root).map_err(|_| NativeToolError::TargetChanged)?;
        if fs::canonicalize(&self.workspace_root)? != self.workspace_root
            || same_file::Handle::from_path(&self.workspace_root)? != self.directory
        {
            return Err(NativeToolError::TargetChanged);
        }
        Ok(locks)
    }

    /// Check the admitted directory handle before handing its path to Git
    /// or another executor. The path alone can name a replacement directory.
    pub fn verify_root(&self, expected: &Path) -> Result<(), NativeToolError> {
        if self.workspace_root != expected {
            return Err(NativeToolError::TargetChanged);
        }
        self.guard_workspace().map(drop)
    }

    fn guard_mutation(
        &self,
        context: &NativeToolContext<'_>,
    ) -> Result<Vec<File>, NativeToolError> {
        context.check_active()?;
        // Check before target capture, snapshots, or one-shot approvals, including
        // on redispatch. This is not a reservation: begin_native_effect still
        // enforces the unique in-flight intent at the final write boundary.
        if self
            .history
            .unconfirmed_native_snapshot(context.session_id, context.task_id)?
            .is_some()
        {
            return Err(NativeToolError::ReconciliationRequired);
        }
        self.guard_workspace()
    }

    pub fn read_file(
        &mut self,
        context: &NativeToolContext<'_>,
        path: &Path,
        offset: u64,
        max_bytes: u64,
    ) -> Result<NativeToolResult, NativeToolError> {
        context.check_active()?;
        let _workspace = self.guard_workspace()?;
        if !(1..=MAX_READ_RANGE).contains(&max_bytes) {
            return Err(NativeToolError::InvalidInput(
                "read range must be between 1 byte and 1 MiB",
            ));
        }
        let path = self.resolve_target(path, false)?;
        let arguments = vec![format!("offset={offset}"), format!("max_bytes={max_bytes}")];
        let identity = format!("read_file:{offset}:{max_bytes}");
        let operation = PermissionOperation::new(
            OperationClass::ReadOnly,
            vec![path.clone()],
            false,
            context.bind(NativeToolKind::ReadFile, identity.as_bytes()),
        );
        let decision = self.evaluate(context, &operation)?;
        if let Some(result) = self.permission_result(
            context,
            decision.clone(),
            NativeToolKind::ReadFile,
            &path,
            &arguments,
        )? {
            return Ok(result);
        }
        let _parent = lock_parent(&path)?;
        let mut file = self.open_verified_read(&path)?;
        let verified = self.evaluate(context, &operation)?;
        if verified.action != PermissionAction::Allow
            || verified.operation_fingerprint != decision.operation_fingerprint
        {
            return Err(NativeToolError::TargetChanged);
        }
        self.consume_approval_if_required(context, verified.operation_fingerprint)?;
        file.seek(SeekFrom::Start(offset))?;
        let available = file.metadata()?.len().saturating_sub(offset);
        let mut bytes = Vec::with_capacity(available.min(max_bytes) as usize);
        // A short read is not EOF and may itself split a UTF-8 scalar.
        file.take(max_bytes).read_to_end(&mut bytes)?;
        context.check_active()?;
        // A byte cap may cut a valid multibyte scalar. Only discard an
        // incomplete suffix at the cap when the file actually continues.
        if available > max_bytes
            && bytes.len() == max_bytes as usize
            && let Err(error) = std::str::from_utf8(&bytes)
            && error.error_len().is_none()
            && error.valid_up_to() > 0
        {
            bytes.truncate(error.valid_up_to());
        }
        let text = String::from_utf8(bytes)
            .map_err(|_| NativeToolError::InvalidInput("requested range is not valid UTF-8"))?;
        Ok(NativeToolResult::Completed {
            output: text,
            snapshot_id: None,
        })
    }

    pub fn read_lines(
        &mut self,
        context: &NativeToolContext<'_>,
        path: &Path,
        start_line: u64,
        max_lines: u64,
    ) -> Result<NativeToolResult, NativeToolError> {
        context.check_active()?;
        let _workspace = self.guard_workspace()?;
        if start_line == 0 || !(1..=MAX_READ_LINES as u64).contains(&max_lines) {
            return Err(NativeToolError::InvalidInput(
                "read_lines requires a 1-based start line and at most 500 lines",
            ));
        }
        self.reject_linked_path(path)?;
        let path = self.resolve_target(path, false)?;
        let arguments = vec![
            format!("start_line={start_line}"),
            format!("max_lines={max_lines}"),
        ];
        let identity = format!("read_lines:{start_line}:{max_lines}");
        let operation = PermissionOperation::new(
            OperationClass::ReadOnly,
            vec![path.clone()],
            false,
            context.bind(NativeToolKind::ReadLines, identity.as_bytes()),
        );
        let decision = self.evaluate(context, &operation)?;
        if let Some(result) = self.permission_result(
            context,
            decision.clone(),
            NativeToolKind::ReadLines,
            &path,
            &arguments,
        )? {
            return Ok(result);
        }
        let _parent = lock_parent(&path)?;
        let file = self.open_verified_read(&path)?;
        let verified = self.evaluate(context, &operation)?;
        if verified.action != PermissionAction::Allow
            || verified.operation_fingerprint != decision.operation_fingerprint
        {
            return Err(NativeToolError::TargetChanged);
        }
        self.consume_approval_if_required(context, verified.operation_fingerprint)?;

        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        let mut line_number = 0_u64;
        let mut total_lines = 0_u64;
        let mut output = String::new();
        let mut truncated = false;
        loop {
            context.check_active()?;
            line.clear();
            let (read, oversized) =
                read_line_limited(&mut reader, &mut line, MAX_READ_LINES_BYTES)?;
            if read == 0 {
                break;
            }
            line_number += 1;
            total_lines = line_number;
            if line_number < start_line {
                continue;
            }
            if line_number >= start_line.saturating_add(max_lines) {
                truncated = true;
                continue;
            }
            if oversized {
                truncated = true;
                continue;
            }
            let text = std::str::from_utf8(&line)
                .map_err(|_| NativeToolError::InvalidInput("requested lines are not valid UTF-8"))?
                .trim_end_matches(['\r', '\n']);
            let item = format!("{line_number:>6}: {text}\n");
            if output.len().saturating_add(item.len()) > MAX_READ_LINES_BYTES {
                truncated = true;
                break;
            }
            output.push_str(&item);
        }
        let requested_end = start_line.saturating_add(max_lines).saturating_sub(1);
        if total_lines > requested_end {
            truncated = true;
        }
        output.push_str(&format!(
            "[read_lines total_lines={total_lines} start_line={start_line} max_lines={max_lines} truncated={truncated}]"
        ));
        Ok(NativeToolResult::Completed {
            output,
            snapshot_id: None,
        })
    }

    pub fn list_dir(
        &mut self,
        context: &NativeToolContext<'_>,
        path: &Path,
        max_depth: u64,
    ) -> Result<NativeToolResult, NativeToolError> {
        context.check_active()?;
        let _workspace = self.guard_workspace()?;
        if max_depth > MAX_LIST_DIR_DEPTH as u64 {
            return Err(NativeToolError::InvalidInput(
                "list_dir depth is limited to 4",
            ));
        }
        self.reject_linked_path(path)?;
        let path = self.resolve_target(path, false)?;
        if !path.is_dir() {
            return Err(NativeToolError::InvalidInput(
                "list_dir target is not a directory",
            ));
        }
        let arguments = vec![format!("max_depth={max_depth}")];
        let identity = format!("list_dir:{max_depth}");
        let operation = PermissionOperation::new(
            OperationClass::ReadOnly,
            vec![path.clone()],
            false,
            context.bind(NativeToolKind::ListDir, identity.as_bytes()),
        );
        let decision = self.evaluate(context, &operation)?;
        if let Some(result) = self.permission_result(
            context,
            decision.clone(),
            NativeToolKind::ListDir,
            &path,
            &arguments,
        )? {
            return Ok(result);
        }
        self.consume_approval_if_required(context, decision.operation_fingerprint)?;
        let mut entries = Vec::new();
        let depth = max_depth.max(1) as usize;
        for entry in self.discover(context, &path, depth)? {
            entries.push(entry?);
            if entries.len() > MAX_LIST_DIR_ENTRIES {
                return Err(NativeToolError::InvalidInput(
                    "list_dir exceeded its 500-entry limit",
                ));
            }
        }
        entries.sort_by(|left, right| left.path.cmp(&right.path));
        let mut output = String::new();
        for entry in entries {
            let relative = entry
                .path
                .strip_prefix(&self.workspace_root)
                .map_err(|_| NativeToolError::TargetChanged)?
                .to_string_lossy()
                .replace('\\', "/");
            let metadata = entry.metadata;
            let kind = if metadata.is_dir() { "dir" } else { "file" };
            output.push_str(&format!("{kind}\t{relative}\t{} bytes\n", metadata.len()));
        }
        Ok(NativeToolResult::Completed {
            output,
            snapshot_id: None,
        })
    }

    pub fn git_read(
        &mut self,
        context: &NativeToolContext<'_>,
        operation_name: &str,
        path: Option<&Path>,
    ) -> Result<NativeToolResult, NativeToolError> {
        context.check_active()?;
        let _workspace = self.guard_workspace()?;
        if !matches!(operation_name, "status" | "diff" | "log_recent") {
            return Err(NativeToolError::InvalidInput(
                "git_read operation must be status, diff, or log_recent",
            ));
        }
        let path = match path {
            Some(path) => Some(self.git_read_path(path)?),
            None => None,
        };
        let mut identity = operation_name.to_owned();
        if let Some(path) = &path {
            identity.push(':');
            identity.push_str(&path.to_string_lossy());
        }
        let target = path.clone().unwrap_or_else(|| self.workspace_root.clone());
        let arguments = path
            .as_ref()
            .map_or_else(Vec::new, |path| vec![path.to_string_lossy().into_owned()]);
        let permission = PermissionOperation::new(
            OperationClass::ReadOnly,
            vec![target.clone()],
            false,
            context.bind(NativeToolKind::GitRead, identity.as_bytes()),
        );
        let decision = self.evaluate(context, &permission)?;
        if let Some(result) = self.permission_result(
            context,
            decision.clone(),
            NativeToolKind::GitRead,
            &target,
            &arguments,
        )? {
            return Ok(result);
        }
        self.consume_approval_if_required(context, decision.operation_fingerprint)?;
        let Some(_git) = self.guard_git_workspace(context)? else {
            return Ok(NativeToolResult::Completed {
                output: "git_read: workspace is not a verified Git worktree; no command was run (read-only).".into(),
                snapshot_id: None,
            });
        };
        let mut args = match operation_name {
            "status" => vec!["status", "--short", "--branch"],
            "diff" => vec!["diff", "--no-ext-diff", "--no-textconv"],
            "log_recent" => vec![
                "log",
                "--no-decorate",
                "--no-color",
                "--no-show-signature",
                "--max-count=20",
                "--format=%h %s",
            ],
            _ => unreachable!(),
        };
        args.push("--");
        if let Some(path) = &path {
            args.push(self.git_relative(path)?);
        }
        let (mut output, truncated) = self.run_git_read(context, &args)?;
        if truncated {
            output.push_str("\n[git_read output truncated at 1 MiB]");
        }
        Ok(NativeToolResult::Completed {
            output,
            snapshot_id: None,
        })
    }

    pub fn glob(
        &mut self,
        context: &NativeToolContext<'_>,
        pattern: &str,
    ) -> Result<NativeToolResult, NativeToolError> {
        context.check_active()?;
        let _workspace = self.guard_workspace()?;
        if pattern.trim().is_empty() || pattern.len() > 4096 {
            return Err(NativeToolError::InvalidInput(
                "glob pattern is empty or too large",
            ));
        }
        let matcher = Pattern::new(pattern)
            .map_err(|_| NativeToolError::InvalidInput("glob pattern is malformed"))?;
        let arguments = vec![pattern.to_owned()];
        let path = self.workspace_root.clone();
        let operation = PermissionOperation::new(
            OperationClass::ReadOnly,
            vec![path.clone()],
            false,
            context.bind(NativeToolKind::Glob, pattern.as_bytes()),
        );
        let decision = self.evaluate(context, &operation)?;
        if let Some(result) = self.permission_result(
            context,
            decision.clone(),
            NativeToolKind::Glob,
            &path,
            &arguments,
        )? {
            return Ok(result);
        }
        self.consume_approval_if_required(context, decision.operation_fingerprint)?;
        let mut matches = Vec::new();
        for entry in self.discover(context, &self.workspace_root, usize::MAX)? {
            let entry = entry?;
            if !entry.metadata.is_file() {
                continue;
            }
            let relative = entry
                .path
                .strip_prefix(&self.workspace_root)
                .map_err(|_| NativeToolError::InvalidInput("glob escaped its workspace"))?;
            let relative = relative.to_string_lossy().replace('\\', "/");
            if matcher.matches(&relative) {
                if fs::canonicalize(&entry.path)? != entry.path {
                    return Err(NativeToolError::TargetChanged);
                }
                matches.push(relative);
                if matches.len() > MAX_GLOB_MATCHES {
                    return Err(NativeToolError::InvalidInput(
                        "glob exceeded its result limit",
                    ));
                }
            }
        }
        matches.sort_unstable();
        Ok(NativeToolResult::Completed {
            output: matches.join("\n"),
            snapshot_id: None,
        })
    }

    pub fn search(
        &mut self,
        context: &NativeToolContext<'_>,
        root: &Path,
        needle: &str,
    ) -> Result<NativeToolResult, NativeToolError> {
        context.check_active()?;
        let _workspace = self.guard_workspace()?;
        if needle.is_empty() || needle.len() > 4096 {
            return Err(NativeToolError::InvalidInput(
                "search text is empty or too large",
            ));
        }
        self.reject_linked_path(root)?;
        let path = self.resolve_target(root, false)?;
        let arguments = vec![needle.to_owned()];
        let operation = PermissionOperation::new(
            OperationClass::ReadOnly,
            vec![path.clone()],
            false,
            context.bind(NativeToolKind::Search, needle.as_bytes()),
        );
        let decision = self.evaluate(context, &operation)?;
        if let Some(result) = self.permission_result(
            context,
            decision.clone(),
            NativeToolKind::Search,
            &path,
            &arguments,
        )? {
            return Ok(result);
        }
        self.consume_approval_if_required(context, decision.operation_fingerprint)?;
        let mut output = String::new();
        let mut count = 0;
        let mut truncated = false;
        if !(path.is_file() || path.is_dir()) {
            return Err(NativeToolError::InvalidInput(
                "search target is not a file or directory",
            ));
        }
        for entry in self.discover(context, &path, usize::MAX)? {
            let entry = entry?;
            if entry.metadata.is_file() {
                self.search_file(
                    context,
                    &entry.path,
                    needle,
                    &mut output,
                    &mut count,
                    &mut truncated,
                )?;
                if count >= MAX_SEARCH_MATCHES {
                    truncated = true;
                    break;
                }
            }
        }
        if truncated {
            output.push_str("[search results truncated by size or match limits]\n");
        }
        Ok(NativeToolResult::Completed {
            output,
            snapshot_id: None,
        })
    }

    pub fn shell_location(
        &mut self,
        context: &NativeToolContext<'_>,
        operation: &str,
    ) -> Result<NativeToolResult, NativeToolError> {
        if operation != "location" {
            return Ok(NativeToolResult::Denied {
                reason: PermissionReason::UnknownImpact,
            });
        }
        context.check_active()?;
        let _workspace = self.guard_workspace()?;
        let decision = self.evaluate(
            context,
            &PermissionOperation::new(
                OperationClass::ReadOnly,
                vec![self.workspace_root.clone()],
                false,
                b"shell:location".to_vec(),
            ),
        )?;
        if decision.action != PermissionAction::Allow {
            return Ok(NativeToolResult::Denied {
                reason: decision.reason,
            });
        }
        #[cfg(windows)]
        {
            let deadline = context
                .deadline
                .min(Instant::now() + std::time::Duration::from_secs(15));
            let output = shell::windows_shell_location(
                &self.workspace_root,
                deadline,
                &context.cancellation,
            )?;
            Ok(NativeToolResult::Completed {
                output,
                snapshot_id: None,
            })
        }
        #[cfg(not(windows))]
        {
            use crate::stop_hook::{CheckCommand, run_process};
            // The wire name predates Unix support. No shell or caller-supplied
            // arguments are needed to report the physical working directory.
            let mut command = std::process::Command::new("/bin/pwd");
            command.env_clear().current_dir(&self.workspace_root);
            let location = CheckCommand::new("workspace-location", "/bin/pwd", vec!["-P".into()]);
            let result = run_process(
                command,
                &location,
                context
                    .deadline
                    .saturating_duration_since(Instant::now())
                    .min(std::time::Duration::from_secs(15)),
                &context.cancellation,
            )
            .map_err(|_| {
                NativeToolError::InvalidInput("Workspace location query could not start.")
            })?;
            if result.cancelled {
                return Err(NativeToolError::Cancelled);
            }
            if result.timed_out {
                return Err(NativeToolError::TimedOut);
            }
            if result.exit_code != Some(0) {
                return Err(NativeToolError::InvalidInput(
                    "Workspace location check failed.",
                ));
            }
            Ok(NativeToolResult::Completed {
                output: result.summary,
                snapshot_id: None,
            })
        }
    }

    pub fn apply_patch(
        &mut self,
        context: &NativeToolContext<'_>,
        path: &Path,
        patch: &str,
    ) -> Result<NativeToolResult, NativeToolError> {
        let _workspace = self.guard_mutation(context)?;
        if patch.len() > MAX_PATCH_BYTES {
            return Err(NativeToolError::InvalidInput("patch exceeds 1 MiB"));
        }
        let Some(edit) = self.edit_target(path)? else {
            return Ok(NativeToolResult::Denied {
                reason: PermissionReason::OutsideWorkspace,
            });
        };
        let baseline = edit.capture(self)?;
        if !baseline.exists {
            return Err(NativeToolError::InvalidInput(
                "apply_patch requires an existing file",
            ));
        }
        let original = std::str::from_utf8(&baseline.bytes)
            .map_err(|_| NativeToolError::InvalidInput("apply_patch target is not UTF-8"))?;
        let updated = apply_unified_patch(original, patch)?;
        if updated.len() as u64 > MAX_EDIT_BYTES {
            return Err(NativeToolError::InvalidInput(
                "native writes are limited to 16 MiB",
            ));
        }
        self.write_captured(
            context,
            &edit,
            baseline,
            updated.as_bytes(),
            NativeToolKind::ApplyPatch,
            patch.as_bytes(),
        )
    }

    pub fn delete_file(
        &mut self,
        context: &NativeToolContext<'_>,
        path: &Path,
    ) -> Result<NativeToolResult, NativeToolError> {
        let _workspace = self.guard_mutation(context)?;
        let target = self.resolve_target(path, true)?;
        if !target.starts_with(&self.workspace_root) {
            return Ok(NativeToolResult::Denied {
                reason: PermissionReason::OutsideWorkspace,
            });
        }
        let _parent = lock_parent(&target)?;
        let baseline = self.capture_file(&target)?;
        if !baseline.exists
            || baseline
                .metadata
                .as_ref()
                .is_none_or(|metadata| !metadata.is_file())
        {
            return Err(NativeToolError::InvalidInput(
                "delete_file requires an existing regular file",
            ));
        }
        let mut identity = Vec::new();
        identity.extend_from_slice(b"delete_file");
        // Bind the captured object itself as well as the permission evaluator's
        // subsequent path lookup, even for two files with identical bytes.
        identity.extend_from_slice(&baseline.identity.ok_or(NativeToolError::TargetChanged)?);
        identity.extend_from_slice(blake3::hash(&baseline.bytes).as_bytes());
        self.delete_captured(context, &target, baseline, &identity)
    }

    fn write_captured(
        &mut self,
        context: &NativeToolContext<'_>,
        edit: &edit::EditTarget,
        baseline: FileState,
        new_bytes: &[u8],
        kind: NativeToolKind,
        identity: &[u8],
    ) -> Result<NativeToolResult, NativeToolError> {
        context.check_active()?;
        let target = &edit.path;
        let arguments = [format!(
            "{} content_bytes={}; operation_id={}",
            tool_name(kind),
            new_bytes.len(),
            &blake3::hash(identity).to_hex()[..8]
        )];
        // Storage admits three mutation names. A replacement is a patch, but
        // its approval must never be reusable for a different patch format.
        let journal_kind = match kind {
            NativeToolKind::ReplaceInFile => NativeToolKind::ApplyPatch,
            _ => kind,
        };
        let mut material = self.operation_identity(identity, &baseline);
        if !baseline.exists {
            edit.bind_parent(&mut material)?;
        }
        let operation = PermissionOperation::new(
            OperationClass::Write,
            vec![target.to_owned()],
            true,
            context.bind(kind, &material),
        );
        let covered = self.plan_covers_edit(context, target)?;
        let decision = self.evaluate(context, &operation)?;
        if decision.resolved_targets != operation.targets {
            return Err(NativeToolError::TargetChanged);
        }
        if let Some(result) =
            self.permission_result(context, decision.clone(), journal_kind, target, &arguments)?
        {
            return Ok(result);
        }
        if baseline.read_only {
            return Err(NativeToolError::InvalidInput("edit target is read-only"));
        }
        // Keep the lexical bound even if a different plan entry changes
        // during evaluation. A valid out-of-scope grant is still one-shot.
        if !covered && context.approval_request_id.is_none() {
            return Ok(NativeToolResult::Denied {
                reason: PermissionReason::InvalidPlanScope,
            });
        }
        if context.approval_request_id.is_some()
            && self.approved_fingerprint(context)? != decision.operation_fingerprint
        {
            return Err(NativeToolError::ApprovalMismatch);
        }
        let (snapshot_id, decision) = if decision.action == PermissionAction::RequireSnapshot {
            let fingerprint = decision
                .operation_fingerprint
                .ok_or(NativeToolError::TargetChanged)?;
            context.check_active()?;
            let snapshot_id = self.persist_snapshot(context, fingerprint, target, &baseline)?;
            let mut context_with_snapshot = self.permission_context(context);
            let approved = self.approved_fingerprint(context)?;
            context_with_snapshot.approved_operation_fingerprint = approved;
            context_with_snapshot.snapshot_fingerprint = Some(fingerprint);
            let decision = evaluate_permission(&context_with_snapshot, &operation);
            (Some(snapshot_id), decision)
        } else {
            (None, decision)
        };
        if decision.action != PermissionAction::Allow {
            return self.handle_decision(context, decision, journal_kind, target, &arguments);
        }
        context.check_active()?;
        let locked = edit.verify(self, &baseline)?;
        let change =
            self.prepare_change(snapshot_id.as_deref(), target, &baseline, Some(new_bytes))?;
        self.consume_approval_if_required(context, decision.operation_fingerprint)?;
        context.check_active()?;
        let effect = self.history.begin_native_effect(
            snapshot_id
                .as_deref()
                .ok_or(NativeToolError::TargetChanged)?,
            context.call_id,
            tool_name(journal_kind),
            context.approval_request_id,
        )?;
        context.check_active()?;
        let installed = edit.publish(&|| context.check_active(), &baseline, new_bytes, locked)?;
        effect.complete_change(change, Some(installed.stamp))?;
        Ok(NativeToolResult::Completed {
            output: format!("Wrote {} bytes to {}", new_bytes.len(), target.display()),
            snapshot_id,
        })
    }

    fn delete_captured(
        &mut self,
        context: &NativeToolContext<'_>,
        target: &Path,
        baseline: FileState,
        identity: &[u8],
    ) -> Result<NativeToolResult, NativeToolError> {
        context.check_active()?;
        let operation = PermissionOperation::new(
            OperationClass::Delete,
            vec![target.to_owned()],
            true,
            context.bind(
                NativeToolKind::DeleteFile,
                &self.operation_identity(identity, &baseline),
            ),
        );
        let decision = self.evaluate(context, &operation)?;
        if let Some(result) = self.permission_result(
            context,
            decision.clone(),
            NativeToolKind::DeleteFile,
            target,
            &[],
        )? {
            return Ok(result);
        }
        let (snapshot_id, decision) = if decision.action == PermissionAction::RequireSnapshot {
            let fingerprint = decision
                .operation_fingerprint
                .ok_or(NativeToolError::TargetChanged)?;
            let snapshot_id = self.persist_snapshot(context, fingerprint, target, &baseline)?;
            let mut context_with_snapshot = self.permission_context(context);
            context_with_snapshot.approved_operation_fingerprint =
                self.approved_fingerprint(context)?;
            context_with_snapshot.snapshot_fingerprint = Some(fingerprint);
            let decision = evaluate_permission(&context_with_snapshot, &operation);
            (Some(snapshot_id), decision)
        } else {
            (None, decision)
        };
        if decision.action != PermissionAction::Allow {
            return self.handle_decision(
                context,
                decision,
                NativeToolKind::DeleteFile,
                target,
                &[],
            );
        }
        context.check_active()?;
        #[cfg(windows)]
        let mut leaf = {
            let mut file = crate::path_guard::open_for_delete(target)?;
            verify_edit_handle(&mut file, &baseline)?;
            file
        };
        #[cfg(not(windows))]
        self.verify_current_file(target, &baseline)?;
        context.check_active()?;
        let change = self.prepare_change(snapshot_id.as_deref(), target, &baseline, None)?;
        self.consume_approval(context, decision.operation_fingerprint)?;
        context.check_active()?;
        // Record only a consumed, snapshot-backed operation. Any subsequent
        // error leaves the same task blocked for reconciliation, not a retry.
        let effect = self.history.begin_native_effect(
            snapshot_id
                .as_deref()
                .ok_or(NativeToolError::TargetChanged)?,
            context.call_id,
            tool_name(NativeToolKind::DeleteFile),
            context.approval_request_id,
        )?;
        #[cfg(windows)]
        {
            // Keep the same exclusive handle across the durable one-shot consume.
            // Never reopen by name, including on a failed disposition.
            verify_edit_handle(&mut leaf, &baseline)?;
            context.check_active()?;
            arcforge_platform_fs::discard_open_file(&leaf)?;
            drop(leaf);
        }
        #[cfg(not(windows))]
        {
            self.verify_current_file(target, &baseline)?;
            context.check_active()?;
            fs::remove_file(target)?;
        }
        effect.complete_change(change, None)?;
        Ok(NativeToolResult::Completed {
            output: format!("Deleted {}", target.display()),
            snapshot_id,
        })
    }

    fn permission_result(
        &mut self,
        context: &NativeToolContext<'_>,
        decision: PermissionDecision,
        kind: NativeToolKind,
        target: &Path,
        arguments: &[String],
    ) -> Result<Option<NativeToolResult>, NativeToolError> {
        match decision.action {
            PermissionAction::Allow | PermissionAction::RequireSnapshot => Ok(None),
            PermissionAction::Deny => Ok(Some(NativeToolResult::Denied {
                reason: decision.reason,
            })),
            PermissionAction::RequireApproval => {
                let fingerprint = decision
                    .operation_fingerprint
                    .ok_or(NativeToolError::TargetChanged)?;
                let request = self.create_or_load_request(
                    context,
                    kind,
                    target,
                    arguments,
                    decision.reason,
                    fingerprint,
                )?;
                Ok(Some(NativeToolResult::AwaitingApproval {
                    request: Box::new(request),
                    reason: decision.reason,
                }))
            }
        }
    }

    fn handle_decision(
        &mut self,
        context: &NativeToolContext<'_>,
        decision: PermissionDecision,
        kind: NativeToolKind,
        target: &Path,
        arguments: &[String],
    ) -> Result<NativeToolResult, NativeToolError> {
        match self.permission_result(context, decision, kind, target, arguments)? {
            Some(result) => Ok(result),
            None => Err(NativeToolError::InvalidInput(
                "permission evaluator returned an incomplete decision",
            )),
        }
    }

    fn create_or_load_request(
        &mut self,
        context: &NativeToolContext<'_>,
        kind: NativeToolKind,
        target: &Path,
        arguments: &[String],
        reason: PermissionReason,
        fingerprint: [u8; 32],
    ) -> Result<PermissionRequestRecord, NativeToolError> {
        if let Some(request_id) = context.approval_request_id {
            let request = self
                .history
                .permission_request(request_id)?
                .ok_or(NativeToolError::ApprovalMismatch)?;
            if request.session_id != context.session_id
                || request.task_id != context.task_id
                || request.turn_id != context.turn_id
                || request.operation_fingerprint != fingerprint
                || context.now_ms >= request.expires_at_ms
            {
                return Err(NativeToolError::ApprovalMismatch);
            }
            return Ok(request);
        }
        let mut hash = blake3::Hasher::new();
        hash.update(&context.now_ms.to_le_bytes());
        hash.update(b"flint-approval-request-v1\0");
        hash.update(context.session_id.as_bytes());
        hash.update(context.task_id.as_bytes());
        hash.update(context.turn_id.as_bytes());
        hash.update(context.call_id.as_bytes());
        hash.update(&fingerprint);
        hash.update(&REQUEST_NONCE.fetch_add(1, Ordering::Relaxed).to_le_bytes());
        let request_id = format!("approval-{}", hash.finalize().to_hex());
        let created_at_ms = context.now_ms;
        let expires_at_ms = created_at_ms.saturating_add(APPROVAL_TTL_MS);
        let record = PermissionRequestRecord {
            request_id,
            session_id: context.session_id.to_owned(),
            task_id: context.task_id.to_owned(),
            turn_id: context.turn_id.to_owned(),
            operation_fingerprint: fingerprint,
            operation: tool_name(kind).to_owned(),
            target: target.display().to_string(),
            arguments: arguments.to_vec(),
            impact: if kind == NativeToolKind::RunWorkspaceCommand {
                "在指定工作目录运行本地程序。".into()
            } else {
                permission_impact(reason).to_owned()
            },
            risk: if kind == NativeToolKind::RunWorkspaceCommand {
                "程序可能执行项目代码、修改文件或访问网络。仅在信任此项目时允许。".into()
            } else {
                permission_risk(reason).to_owned()
            },
            created_at_ms,
            expires_at_ms,
            state: PermissionRequestState::Pending,
            resolved_at_ms: None,
            consumed_at_ms: None,
        };
        self.history
            .register_permission_request(&record)
            .map_err(Into::into)
    }

    fn approved_fingerprint(
        &self,
        context: &NativeToolContext<'_>,
    ) -> Result<Option<[u8; 32]>, NativeToolError> {
        let Some(request_id) = context.approval_request_id else {
            return Ok(None);
        };
        let request = self
            .history
            .permission_request(request_id)?
            .ok_or(NativeToolError::ApprovalMismatch)?;
        if request.session_id != context.session_id
            || request.task_id != context.task_id
            || request.turn_id != context.turn_id
        {
            return Err(NativeToolError::ApprovalMismatch);
        }
        match request.state {
            PermissionRequestState::Approved if context.now_ms < request.expires_at_ms => {
                Ok(Some(request.operation_fingerprint))
            }
            PermissionRequestState::Denied | PermissionRequestState::Consumed => {
                Err(NativeToolError::ApprovalMismatch)
            }
            _ => Ok(None),
        }
    }

    fn consume_approval_if_required(
        &mut self,
        context: &NativeToolContext<'_>,
        expected_fingerprint: Option<[u8; 32]>,
    ) -> Result<(), NativeToolError> {
        if context.approval_request_id.is_none() {
            return Ok(());
        }
        self.consume_approval(context, expected_fingerprint)
    }

    // Deletion always takes this path. A supplied ticket that stopped being
    // valid is not equivalent to an operation that never needed an approval.
    fn consume_approval(
        &mut self,
        context: &NativeToolContext<'_>,
        expected_fingerprint: Option<[u8; 32]>,
    ) -> Result<(), NativeToolError> {
        let request_id = context
            .approval_request_id
            .ok_or(NativeToolError::ApprovalMismatch)?;
        let fingerprint = self
            .approved_fingerprint(context)?
            .ok_or(NativeToolError::ApprovalMismatch)?;
        if Some(fingerprint) != expected_fingerprint
            || !self.history.consume_permission_request(
                request_id,
                context.session_id,
                context.task_id,
                fingerprint,
                context.now_ms,
            )?
        {
            return Err(NativeToolError::ApprovalMismatch);
        }
        Ok(())
    }

    fn evaluate(
        &self,
        context: &NativeToolContext<'_>,
        operation: &PermissionOperation,
    ) -> Result<PermissionDecision, NativeToolError> {
        let permission_context = self.permission_context(context);
        let mut decision = evaluate_permission(&permission_context, operation);
        if decision.action == PermissionAction::RequireApproval
            && let Some(request_id) = context.approval_request_id
        {
            let request = self
                .history
                .permission_request(request_id)?
                .ok_or(NativeToolError::ApprovalMismatch)?;
            if request.session_id != context.session_id
                || request.task_id != context.task_id
                || request.turn_id != context.turn_id
                || Some(request.operation_fingerprint) != decision.operation_fingerprint
                || context.now_ms >= request.expires_at_ms
            {
                return Err(NativeToolError::ApprovalMismatch);
            }
            match request.state {
                PermissionRequestState::Approved if context.now_ms < request.expires_at_ms => {
                    if request.operation_fingerprint
                        != decision
                            .operation_fingerprint
                            .ok_or(NativeToolError::TargetChanged)?
                    {
                        return Err(NativeToolError::ApprovalMismatch);
                    }
                    let retry_context = PermissionContext {
                        approved_operation_fingerprint: Some(request.operation_fingerprint),
                        ..permission_context
                    };
                    decision = evaluate_permission(&retry_context, operation);
                }
                PermissionRequestState::Denied | PermissionRequestState::Consumed => {
                    return Ok(PermissionDecision {
                        action: PermissionAction::Deny,
                        reason: PermissionReason::ApprovalRejected,
                        snapshot_required: decision.snapshot_required,
                        operation_fingerprint: decision.operation_fingerprint,
                        resolved_targets: decision.resolved_targets,
                    });
                }
                PermissionRequestState::Pending | PermissionRequestState::Approved => (),
            }
        }
        Ok(decision)
    }

    fn permission_context<'a>(
        &'a self,
        context: &'a NativeToolContext<'a>,
    ) -> PermissionContext<'a> {
        PermissionContext {
            mode: context.mode,
            workspace_root: &self.workspace_root,
            plan_approved: context.plan_approved,
            approved_plan_scope: context.approved_plan_scope,
            can_intercept_effects: context.can_intercept_effects,
            approved_operation_fingerprint: None,
            snapshot_fingerprint: None,
        }
    }

    fn persist_snapshot(
        &mut self,
        context: &NativeToolContext<'_>,
        fingerprint: [u8; 32],
        target: &Path,
        state: &FileState,
    ) -> Result<String, NativeToolError> {
        let mut hash = blake3::Hasher::new();
        hash.update(b"flint-operation-snapshot-v1\0");
        hash.update(context.task_id.as_bytes());
        hash.update(context.call_id.as_bytes());
        hash.update(&fingerprint);
        let snapshot_id = format!("snapshot-{}", hash.finalize().to_hex());
        if let Some(existing) = self.history.snapshot(&snapshot_id)? {
            if existing.operation_fingerprint != fingerprint
                || existing.session_id != context.session_id
                || existing.task_id != context.task_id
                || existing.turn_id != context.turn_id
            {
                return Err(NativeToolError::TargetChanged);
            }
            return Ok(snapshot_id);
        }
        let snapshot = SnapshotRecord {
            snapshot_id: snapshot_id.clone(),
            session_id: context.session_id.to_owned(),
            task_id: context.task_id.to_owned(),
            turn_id: context.turn_id.to_owned(),
            operation_fingerprint: fingerprint,
            created_at_ms: context.now_ms,
            files: vec![self.snapshot_file(target, state)?],
        };
        let tx = self.history.begin()?;
        tx.add_snapshot(&snapshot)?;
        tx.commit()?;
        Ok(snapshot_id)
    }

    fn snapshot_file(
        &self,
        target: &Path,
        state: &FileState,
    ) -> Result<SnapshotFile, NativeToolError> {
        Ok(SnapshotFile {
            path: target.display().to_string(),
            existed: state.exists,
            read_only: state.read_only,
            content: if state.exists {
                self.history.blobs().put_reader(Cursor::new(&state.bytes))?
            } else {
                StoredBytes::Inline(Vec::new())
            },
        })
    }

    fn operation_identity(&self, material: &[u8], state: &FileState) -> Vec<u8> {
        let mut hash = blake3::Hasher::new();
        hash.update(b"flint-native-tool-input-v1\0");
        hash.update(material);
        hash.update(&[u8::from(state.exists), u8::from(state.read_only)]);
        hash.update(blake3::hash(&state.bytes).as_bytes());
        hash.finalize().as_bytes().to_vec()
    }

    fn capture_file(&self, target: &Path) -> Result<FileState, NativeToolError> {
        let metadata = match fs::symlink_metadata(target) {
            Ok(metadata) => {
                if is_link(&metadata) || !metadata.is_file() {
                    return Err(NativeToolError::InvalidInput(
                        "native edit requires a regular non-link file",
                    ));
                }
                Some(metadata)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let Some(metadata) = metadata else {
            return Ok(FileState::default());
        };
        if metadata.len() > MAX_EDIT_BYTES {
            return Err(NativeToolError::InvalidInput(
                "native edits are limited to 16 MiB files",
            ));
        }
        #[cfg(unix)]
        let mut file = {
            let parent = unix_fs::pin(target.parent().ok_or(NativeToolError::TargetChanged)?)?;
            unix_fs::open_file(
                &parent,
                target.file_name().ok_or(NativeToolError::TargetChanged)?,
                false,
            )?
        };
        #[cfg(not(unix))]
        let mut file = open_regular(File::options().read(true), target)?;
        require_single_link(&file)?;
        let opened = file.metadata()?;
        if !same_metadata_identity(&metadata, &opened) || !same_file_path(target, &file)? {
            return Err(NativeToolError::TargetChanged);
        }
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        (&mut file)
            .take(MAX_EDIT_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_EDIT_BYTES {
            return Err(NativeToolError::InvalidInput(
                "native edits are limited to 16 MiB files",
            ));
        }
        require_single_link(&file)?;
        if !same_metadata_identity(&opened, &file.metadata()?) || !same_file_path(target, &file)? {
            return Err(NativeToolError::TargetChanged);
        }
        Ok(FileState {
            exists: true,
            read_only: metadata.permissions().readonly(),
            bytes,
            metadata: Some(metadata),
            identity: Some(file_identity(&file)?),
        })
    }

    fn verify_current_file(
        &self,
        target: &Path,
        baseline: &FileState,
    ) -> Result<(), NativeToolError> {
        let current = self.capture_file(target)?;
        if current.exists != baseline.exists
            || current.read_only != baseline.read_only
            || current.bytes != baseline.bytes
            || current.identity != baseline.identity
            || match (&current.metadata, &baseline.metadata) {
                (Some(current), Some(baseline)) => !same_metadata_identity(current, baseline),
                (None, None) => false,
                _ => true,
            }
        {
            return Err(NativeToolError::TargetChanged);
        }
        Ok(())
    }

    fn resolve_target(
        &self,
        input: &Path,
        allow_missing_file: bool,
    ) -> Result<PathBuf, NativeToolError> {
        if input
            .components()
            .any(|component| component == Component::ParentDir)
        {
            return Err(NativeToolError::InvalidInput(
                "parent path traversal is not allowed",
            ));
        }
        let candidate = if input.is_absolute() {
            input.to_owned()
        } else {
            self.workspace_root.join(input)
        };
        let target = match fs::canonicalize(&candidate) {
            Ok(target) => target,
            Err(error) if error.kind() == io::ErrorKind::NotFound && allow_missing_file => {
                let parent = candidate
                    .parent()
                    .ok_or(NativeToolError::InvalidInput("target has no parent"))?;
                let parent = fs::canonicalize(parent)?;
                parent.join(
                    candidate
                        .file_name()
                        .ok_or(NativeToolError::InvalidInput("target has no file name"))?,
                )
            }
            Err(error) => return Err(error.into()),
        };
        if candidate
            .components()
            .chain(target.components())
            .any(|part| git_metadata(part.as_os_str()))
        {
            return Err(NativeToolError::InvalidInput(
                "Git metadata is reserved for the host",
            ));
        }
        Ok(target)
    }

    fn open_verified_read(&self, path: &Path) -> Result<File, NativeToolError> {
        let before = fs::symlink_metadata(path)?;
        if is_link(&before) || !before.is_file() {
            return Err(NativeToolError::InvalidInput(
                "native read requires a regular non-link file",
            ));
        }
        let file = open_regular(File::options().read(true), path)?;
        require_single_link(&file)?;
        let opened = file.metadata()?;
        if !same_metadata_identity(&before, &opened) || !same_file_path(path, &file)? {
            return Err(NativeToolError::TargetChanged);
        }
        Ok(file)
    }

    fn search_file(
        &self,
        context: &NativeToolContext<'_>,
        path: &Path,
        needle: &str,
        output: &mut String,
        count: &mut usize,
        truncated: &mut bool,
    ) -> Result<(), NativeToolError> {
        let metadata = fs::symlink_metadata(path)?;
        if is_link(&metadata) || metadata.len() > MAX_SEARCH_FILE_BYTES {
            *truncated = true;
            return Ok(());
        }
        let _parent = lock_parent(path)?;
        let file = self.open_verified_read(path)?;
        if fs::canonicalize(path)? != path {
            return Err(NativeToolError::TargetChanged);
        }
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        let mut line_number = 0_u64;
        loop {
            context.check_active()?;
            line.clear();
            let (read, oversized) =
                read_line_limited(&mut reader, &mut line, MAX_SEARCH_LINE_BYTES)?;
            if read == 0 {
                break;
            }
            line_number += 1;
            if oversized {
                *truncated = true;
                continue;
            }
            let Ok(text) = std::str::from_utf8(&line) else {
                *truncated = true;
                continue;
            };
            if text.contains(needle) {
                let relative = path
                    .strip_prefix(&self.workspace_root)
                    .unwrap_or(path)
                    .display();
                let item = format!(
                    "{relative}:{line_number}: {}",
                    text.trim_end_matches(['\r', '\n'])
                );
                if output.len().saturating_add(item.len()).saturating_add(1)
                    > MAX_SEARCH_OUTPUT_BYTES
                {
                    *truncated = true;
                    return Ok(());
                }
                output.push_str(&item);
                output.push('\n');
                *count += 1;
                if *count >= MAX_SEARCH_MATCHES {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    // Workspace-only inspections never promote a path to an outside read.
    // Reject device/stream syntax before any filesystem probes.
    fn inspection_path(
        &self,
        input: &Path,
        allow_missing: bool,
    ) -> Result<PathBuf, NativeToolError> {
        if input.as_os_str().is_empty()
            || input.as_os_str().len() > 4096
            || input
                .to_str()
                .is_none_or(|s| s.contains(':') || s.chars().any(char::is_control))
            || input.components().any(|component| {
                !matches!(component, Component::Normal(_))
                    || git_metadata(component.as_os_str())
                    || (cfg!(windows)
                        && component
                            .as_os_str()
                            .to_str()
                            .is_some_and(|name| name.ends_with(['.', ' '])))
            })
        {
            return Err(NativeToolError::InvalidInput(
                "expected a workspace-relative path outside Git metadata",
            ));
        }
        let candidate = self.workspace_root.join(input);
        self.reject_linked_path(&candidate)?;
        let target = self.resolve_target(&candidate, allow_missing)?;
        if !target.starts_with(&self.workspace_root) {
            return Err(NativeToolError::InvalidInput(
                "inspection path must remain inside the workspace",
            ));
        }
        Ok(target)
    }

    fn git_read_path(&self, input: &Path) -> Result<PathBuf, NativeToolError> {
        let target = self.inspection_path(input, true)?;
        if target.try_exists()? && !target.is_file() {
            return Err(NativeToolError::InvalidInput(
                "git_read path must identify one regular file",
            ));
        }
        Ok(target)
    }

    fn reject_linked_path(&self, input: &Path) -> Result<(), NativeToolError> {
        if input.components().any(|c| c == Component::ParentDir) {
            return Err(NativeToolError::InvalidInput(
                "parent path traversal is not allowed",
            ));
        }
        let candidate = if input.is_absolute() {
            input.to_owned()
        } else {
            self.workspace_root.join(input)
        };
        let parts: Vec<_> = candidate.ancestors().take(257).collect();
        if !candidate.is_absolute() || parts.len() > 256 {
            return Err(NativeToolError::InvalidInput("invalid or too deep path"));
        }
        for part in parts.into_iter().rev() {
            match fs::symlink_metadata(part) {
                Ok(metadata) if is_link(&metadata) => return Err(NativeToolError::TargetChanged),
                Ok(_) => (),
                Err(err) if err.kind() == io::ErrorKind::NotFound && part == candidate => (),
                Err(err) => return Err(err.into()),
            }
        }
        Ok(())
    }

    fn git_pointer(
        &self,
        path: &Path,
        prefix: &str,
        guards: &mut Vec<File>,
    ) -> Result<PathBuf, NativeToolError> {
        let mut file = self.open_verified_read(path)?;
        let mut text = String::new();
        (&mut file).take(65537).read_to_string(&mut text)?;
        let value = text
            .strip_prefix(prefix)
            .filter(|_| text.len() <= 65536)
            .map(|s| s.trim_end_matches(['\r', '\n']))
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
            .ok_or(NativeToolError::TargetChanged)?;
        guards.push(file);
        Ok(path
            .parent()
            .ok_or(NativeToolError::TargetChanged)?
            .join(value))
    }

    fn guard_git_workspace(
        &self,
        context: &NativeToolContext<'_>,
    ) -> Result<Option<Vec<File>>, NativeToolError> {
        let marker = self.workspace_root.join(".git");
        let metadata = match fs::symlink_metadata(&marker) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if is_link(&metadata) || !(metadata.is_dir() || metadata.is_file()) {
            return Err(NativeToolError::TargetChanged);
        }
        // A gitfile pointing at another repository can still pass --show-toplevel.
        // Accept only a linked checkout registered back to this exact marker.
        let mut guards = Vec::new();
        let common = if metadata.is_dir() {
            guards.extend(lock_directories(&marker)?);
            marker
        } else {
            let admin = self.git_pointer(&marker, "gitdir: ", &mut guards)?;
            if !admin
                .parent()
                .is_some_and(|p| p.ends_with(".git/worktrees"))
            {
                return Err(NativeToolError::TargetChanged);
            }
            let admin = fs::canonicalize(admin)?;
            guards.extend(lock_directories(&admin)?);
            let registry = admin
                .parent()
                .filter(|p| p.ends_with(".git/worktrees"))
                .ok_or(NativeToolError::TargetChanged)?;
            let common = registry.parent().ok_or(NativeToolError::TargetChanged)?;
            let back = self.git_pointer(&admin.join("gitdir"), "", &mut guards)?;
            let shared = self.git_pointer(&admin.join("commondir"), "", &mut guards)?;
            if fs::canonicalize(back)? != marker || fs::canonicalize(shared)? != common {
                return Err(NativeToolError::TargetChanged);
            }
            common.to_owned()
        };
        match fs::symlink_metadata(common.join("commondir")) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => (),
            Err(err) => return Err(err.into()),
            Ok(_) => return Err(NativeToolError::TargetChanged),
        }
        guards.push(self.open_verified_read(&common.join("config"))?);
        // Even --no-ext-diff does not disable clean filters on working files.
        // Check keys only, without expanding includes or returning config values.
        let (ok, keys, truncated) = self.run_git_process(
            context,
            &["config", "--no-includes", "--null", "--name-only", "--list"],
        )?;
        if !ok
            || truncated
            || keys.split('\0').any(|key| {
                matches!(
                    key.split('.').next(),
                    Some("filter" | "include" | "includeif")
                ) || matches!(
                    key,
                    "core.worktree"
                        | "core.attributesfile"
                        | "core.excludesfile"
                        | "diff.orderfile"
                        | "extensions.worktreeconfig"
                )
            })
        {
            return Err(NativeToolError::InvalidInput(
                "unsafe or unreadable Git configuration",
            ));
        }
        let (ok, output, truncated) = self.run_git_process(
            context,
            &["rev-parse", "--show-toplevel", "--is-inside-work-tree"],
        )?;
        let mut lines = output.lines();
        if ok
            && !truncated
            && let Some(root) = lines.next()
            && lines.next() == Some("true")
            && lines.next().is_none()
            && fs::canonicalize(root)? == self.workspace_root
        {
            return Ok(Some(guards));
        }
        Ok(None)
    }

    fn git_relative<'a>(&self, path: &'a Path) -> Result<&'a str, NativeToolError> {
        path.strip_prefix(&self.workspace_root)
            .ok()
            .and_then(Path::to_str)
            .ok_or(NativeToolError::TargetChanged)
    }

    fn run_git_read(
        &self,
        context: &NativeToolContext<'_>,
        args: &[&str],
    ) -> Result<(String, bool), NativeToolError> {
        let (success, output, truncated) = self.run_git_process(context, args)?;
        if !success {
            return Err(NativeToolError::InvalidInput("git_read command failed"));
        }
        Ok((output, truncated))
    }

    fn run_git_process(
        &self,
        context: &NativeToolContext<'_>,
        args: &[&str],
    ) -> Result<(bool, String, bool), NativeToolError> {
        context.check_active()?;
        let mut command = Command::new("git");
        for (name, _) in std::env::vars_os() {
            if name
                .as_encoded_bytes()
                .get(..4)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"GIT_"))
            {
                command.env_remove(name);
            }
        }
        let global_config = if cfg!(windows) { "NUL" } else { "/dev/null" };
        command
            .current_dir(&self.workspace_root)
            .args([
                "--no-pager",
                "--no-optional-locks",
                "--literal-pathspecs",
                "--no-lazy-fetch",
                "--no-replace-objects",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "submodule.recurse=false",
                "-c",
                "maintenance.auto=false",
            ])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_COUNT", "0")
            .env("GIT_CONFIG_GLOBAL", global_config)
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "");
        #[cfg(windows)]
        let mut command = {
            use process_wrap::std::{CommandWrap, JobObject, KillOnDrop};
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
            let mut wrapped = CommandWrap::from(command);
            wrapped.wrap(JobObject).wrap(KillOnDrop);
            wrapped
        };
        let mut child = command.spawn()?;
        #[cfg(windows)]
        let stdout = child.stdout().take();
        #[cfg(not(windows))]
        let stdout = child.stdout.take();
        let mut stdout = stdout.ok_or(NativeToolError::InvalidInput(
            "git_read did not provide stdout",
        ))?;
        let reader = thread::spawn(move || -> io::Result<_> {
            let mut output = Vec::new();
            stdout
                .by_ref()
                .take(MAX_GIT_OUTPUT_BYTES as u64 + 1)
                .read_to_end(&mut output)?;
            io::copy(&mut stdout, &mut io::sink())?;
            Ok(output)
        });
        let status = loop {
            match context.check_active().and_then(|()| Ok(child.try_wait()?)) {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => thread::sleep(Duration::from_millis(5)),
                Err(error) => {
                    #[cfg(windows)]
                    child.start_kill()?;
                    #[cfg(not(windows))]
                    child.kill()?;
                    child.wait()?;
                    break Err(error);
                }
            }
        };
        let bytes = reader
            .join()
            .map_err(|_| NativeToolError::InvalidInput("git_read output worker failed"))??;
        let status = status?;
        context.check_active()?;
        let output = String::from_utf8_lossy(&bytes);
        let end = output.floor_char_boundary(MAX_GIT_OUTPUT_BYTES.min(output.len()));
        Ok((
            status.success(),
            output[..end].to_owned(),
            end < output.len(),
        ))
    }
}

fn read_line_limited<R: BufRead>(
    reader: &mut R,
    line: &mut Vec<u8>,
    limit: usize,
) -> io::Result<(usize, bool)> {
    let mut total = 0_usize;
    let mut oversized = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            break;
        }
        let take = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |position| position + 1);
        let found_newline = available[..take].contains(&b'\n');
        total = total.saturating_add(take);
        if !oversized {
            let remaining = limit.saturating_add(1).saturating_sub(line.len());
            line.extend_from_slice(&available[..take.min(remaining)]);
            if line.len() > limit {
                oversized = true;
            }
        }
        reader.consume(take);
        if found_newline {
            break;
        }
    }
    Ok((total, oversized))
}

// Verify through the handle that will actually mutate the file. In particular,
// a Windows delete handle is exclusive: opening a second reader is not an option.
fn verify_edit_handle(file: &mut File, baseline: &FileState) -> Result<(), NativeToolError> {
    require_single_link(file)?;
    let opened = file.metadata()?;
    if !baseline
        .metadata
        .as_ref()
        .is_some_and(|metadata| same_metadata_identity(metadata, &opened))
        || baseline.read_only != opened.permissions().readonly()
        || baseline.identity != Some(file_identity(file)?)
    {
        return Err(NativeToolError::TargetChanged);
    }
    let mut current = Vec::with_capacity(baseline.bytes.len());
    file.rewind()?;
    file.take(MAX_EDIT_BYTES + 1).read_to_end(&mut current)?;
    if current != baseline.bytes {
        return Err(NativeToolError::TargetChanged);
    }
    require_single_link(file)
}

// A canonical path alone cannot establish that writes to its file object are local.
// Query the opened handle, not a second lookup that could name a different object.
fn require_single_link(file: &File) -> Result<(), NativeToolError> {
    #[cfg(windows)]
    let links = winapi_util::file::information(file)?.number_of_links();
    #[cfg(unix)]
    let links = std::os::unix::fs::MetadataExt::nlink(&file.metadata()?);
    #[cfg(not(any(windows, unix)))]
    let links = 0;
    if links != 1 {
        return Err(NativeToolError::TargetChanged);
    }
    Ok(())
}

fn same_metadata_identity(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    if left.len() != right.len() || left.is_file() != right.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if left.dev() != right.dev() || left.ino() != right.ino() {
            return false;
        }
    }
    left.modified().ok() == right.modified().ok() && left.created().ok() == right.created().ok()
}

fn same_file_path(path: &Path, file: &File) -> io::Result<bool> {
    let path_handle = same_file::Handle::from_path(path)?;
    let file_handle = same_file::Handle::from_file(file.try_clone()?)?;
    Ok(path_handle == file_handle)
}

fn tool_name(kind: NativeToolKind) -> &'static str {
    match kind {
        NativeToolKind::ReadFile => "read_file",
        NativeToolKind::ReadLines => "read_lines",
        NativeToolKind::Glob => "glob",
        NativeToolKind::Search => "grep-searcher",
        NativeToolKind::ListDir => "list_dir",
        NativeToolKind::GitRead => "git_read",
        NativeToolKind::GitDiffStat => "git_diff_stat",
        NativeToolKind::SymbolOutline => "symbol_outline",
        NativeToolKind::WriteFile => "write_file",
        NativeToolKind::ReplaceInFile => "replace_in_file",
        NativeToolKind::ApplyPatch => "apply_patch",
        NativeToolKind::RunWorkspaceCommand => "run_workspace_command",
        NativeToolKind::DeleteFile => "delete_file",
    }
}

fn permission_impact(reason: PermissionReason) -> &'static str {
    match reason {
        PermissionReason::OutsideWorkspace => "target resolves outside the task workspace",
        PermissionReason::OutsideApprovedPlan => "target is outside the approved plan scope",
        PermissionReason::PlanApprovalRequired => "the task plan requires approval",
        PermissionReason::ApprovalRejected => "the approval request was denied or consumed",
        PermissionReason::DestructiveOperation => "the operation deletes a file",
        PermissionReason::HighRiskOperation => "the operation has high system impact",
        _ => "the permission policy requires human approval",
    }
}

fn permission_risk(reason: PermissionReason) -> &'static str {
    match reason {
        PermissionReason::DestructiveOperation => "irreversible deletion, with a durable snapshot",
        PermissionReason::OutsideWorkspace => "access or mutation outside the workspace",
        PermissionReason::OutsideApprovedPlan => "workspace mutation outside the approved plan",
        PermissionReason::HighRiskOperation => "high-risk system operation",
        PermissionReason::PlanApprovalRequired => "unapproved task plan",
        PermissionReason::ApprovalRejected => "approval was denied, expired, or already used",
        _ => "review the exact target and operation",
    }
}

fn patch_preview(line: &str) -> String {
    let safe = crate::stop_hook::redact_line(line);
    let end = safe.floor_char_boundary(120);
    let suffix = if end < safe.len() { "…" } else { "" };
    format!("{:?}{suffix}", &safe[..end])
}

fn patch_mismatch(
    original: &str,
    hunk: usize,
    line: usize,
    reason: &str,
    first: Option<&str>,
    expected: Option<&str>,
) -> NativeToolError {
    // Matching precedes write authorization. Only quote the supplied patch.
    // Reading actual target lines must still go through read_lines and its guards.
    let mut message = format!("patch hunk #{hunk}: {reason} at target line {line}");
    if let Some(first) = first {
        message.push_str(&format!("; expected first line {}", patch_preview(first)));
    }
    if let Some(expected) = expected.filter(|text| Some(*text) != first) {
        message.push_str(&format!("; expected here {}", patch_preview(expected)));
    }
    let total = original.lines().count();
    if total == 0 {
        message.push_str("; empty target");
    } else {
        let center = line.min(total);
        let start = center.saturating_sub(2).max(1);
        let end = (center + 2).min(total);
        message.push_str(&format!(
            "; target lines {start}-{end} of {total} (read_lines start_line={start} max_lines={})",
            end - start + 1
        ));
    }
    NativeToolError::PatchMismatch(message)
}

fn line_ending(raw: &str) -> &'static str {
    if raw.ends_with("\r\n") {
        "\r\n"
    } else if raw.ends_with('\n') {
        "\n"
    } else {
        ""
    }
}

fn take_patch_target_line<'a>(remaining: &mut &'a str) -> Option<&'a str> {
    let line = remaining.split_inclusive('\n').next()?;
    *remaining = &remaining[line.len()..];
    Some(line)
}

fn apply_unified_patch(original: &str, patch: &str) -> Result<String, NativeToolError> {
    if patch.is_empty() || !patch.lines().any(|line| line.starts_with("@@ ")) {
        return Err(NativeToolError::InvalidInput(
            "patch must contain at least one unified hunk",
        ));
    }
    // Keep raw slices for context and untouched lines, even in mixed-EOL files.
    let mut remaining = original;
    let mut newline = match original.split_inclusive('\n').next() {
        Some(first) if first.ends_with("\r\n") => "\r\n",
        _ => "\n",
    };
    let mut output = String::with_capacity(original.len() + patch.len());
    let mut source = 0_usize;
    let mut hunk_lines = patch.lines().peekable();
    let mut hunk = 0;
    let mut removed_endings = VecDeque::new();
    while let Some(line) = hunk_lines.next() {
        if line.starts_with("--- ") || line.starts_with("+++ ") {
            continue;
        }
        if !line.starts_with("@@ ") {
            return Err(NativeToolError::InvalidInput(
                "unexpected content outside a unified hunk",
            ));
        }
        let (old_start, old_count) = parse_hunk_header(line)?;
        hunk += 1;
        let first = hunk_lines
            .clone()
            .take_while(|s| !s.starts_with("@@ "))
            .find_map(|s| s.strip_prefix([' ', '-']));
        let mismatch =
            |line, reason, expected| patch_mismatch(original, hunk, line, reason, first, expected);
        // A zero-length old range inserts *after* the numbered line.
        let start = if old_count == 0 {
            old_start
        } else {
            old_start.saturating_sub(1)
        };
        if start < source {
            return Err(mismatch(old_start, "overlapping hunks", None));
        }
        for _ in source..start {
            let Some(raw) = take_patch_target_line(&mut remaining) else {
                return Err(mismatch(old_start, "start past EOF", None));
            };
            if raw.ends_with('\n') {
                newline = line_ending(raw);
            }
            output.push_str(raw);
        }
        source = start;
        removed_endings.clear();
        while let Some(next) = hunk_lines.peek().copied() {
            if next.starts_with("@@ ") {
                break;
            }
            let line = hunk_lines
                .next()
                .ok_or(NativeToolError::InvalidInput("patch hunk is incomplete"))?;
            if line == r"\ No newline at end of file" {
                continue;
            }
            let (kind, content) = line
                .split_at_checked(1)
                .ok_or(NativeToolError::InvalidInput("patch line is empty"))?;
            match kind {
                " " | "-" => {
                    let Some(raw) = take_patch_target_line(&mut remaining) else {
                        return Err(mismatch(source + 1, "unexpected EOF", Some(content)));
                    };
                    let ending = line_ending(raw);
                    if &raw[..raw.len() - ending.len()] != content {
                        let reason = if kind == " " {
                            "context mismatch"
                        } else {
                            "removal mismatch"
                        };
                        return Err(mismatch(source + 1, reason, Some(content)));
                    }
                    if !ending.is_empty() {
                        newline = ending;
                    }
                    if kind == " " {
                        removed_endings.clear();
                        output.push_str(raw);
                    } else {
                        removed_endings.push_back(newline);
                    }
                    source += 1;
                }
                "+" => {
                    // Appending after an unterminated final context line needs a separator.
                    if !output.is_empty() && !output.ends_with('\n') {
                        output.push_str(newline);
                    }
                    output.push_str(content);
                    output.push_str(removed_endings.pop_front().unwrap_or(newline));
                }
                _ => {
                    return Err(NativeToolError::InvalidInput(
                        "unsupported unified patch line",
                    ));
                }
            }
        }
        if source - start != old_count {
            return Err(NativeToolError::InvalidInput(
                "patch hunk line count is inconsistent",
            ));
        }
    }
    output.push_str(remaining);
    if !original.ends_with('\n') {
        output.truncate(output.len() - line_ending(&output).len());
    }
    Ok(output)
}

fn parse_hunk_header(line: &str) -> Result<(usize, usize), NativeToolError> {
    let body = line
        .strip_prefix("@@ -")
        .and_then(|body| body.split_once(" +").map(|(old, _)| old))
        .ok_or(NativeToolError::InvalidInput(
            "unified patch hunk header is malformed",
        ))?;
    let (start, count) = match body.split_once(',') {
        Some((start, count)) => (start, count),
        None => (body, "1"),
    };
    let start = start
        .parse()
        .map_err(|_| NativeToolError::InvalidInput("unified patch line number is invalid"))?;
    let count = count
        .split_once(" @@")
        .map_or(count, |(count, _)| count)
        .parse()
        .map_err(|_| NativeToolError::InvalidInput("unified patch line count is invalid"))?;
    Ok((start, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_admin_files_are_never_native_tool_targets() -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let work = temp.path().join("work");
        fs::create_dir_all(work.join("nested/.git"))?;
        fs::write(work.join(".git"), "gitdir: fixture")?;
        fs::write(work.join("nested/.git/config"), "fixture")?;
        fs::write(work.join(".gitignore"), "build/")?;
        let mut tools = NativeTools::open(&work, History::open(&temp.path().join("history"))?)?;
        let context = NativeToolContext {
            session_id: "session",
            task_id: "task",
            turn_id: "turn",
            call_id: "metadata",
            mode: AgentMode::SandboxAuto,
            plan_approved: false,
            approved_plan_scope: &[],
            can_intercept_effects: true,
            approval_request_id: None,
            now_ms: 100,
            deadline: Instant::now() + std::time::Duration::from_secs(5),
            cancellation: NativeToolCancellationToken::default(),
        };
        for target in [".git", "nested/.git/config"] {
            let path = Path::new(target);
            assert!(matches!(
                tools.read_file(&context, path, 0, 100),
                Err(NativeToolError::InvalidInput(_))
            ));
            assert!(matches!(
                tools.write_file(&context, path, b"changed"),
                Err(NativeToolError::InvalidInput(_))
            ));
            assert!(matches!(
                tools.delete_file(&context, path),
                Err(NativeToolError::InvalidInput(_))
            ));
        }
        assert!(matches!(
            tools.create_file(&context, Path::new("nested/.git/new"), b"new"),
            Err(NativeToolError::InvalidInput(_))
        ));
        assert!(
            matches!(tools.glob(&context, "**/*")?, NativeToolResult::Completed{output,..} if output==".gitignore")
        );
        assert!(
            matches!(tools.search(&context, Path::new("."), "fixture")?, NativeToolResult::Completed{output,..} if output.is_empty())
        );
        Ok(())
    }

    #[test]
    fn final_consume_must_not_skip_pending_or_expired_tickets()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let work = root.path().join("work");
        fs::create_dir(&work)?;
        let target = work.join("item");
        fs::write(&target, b"original")?;
        let mut tools = NativeTools::open(&work, History::open(&root.path().join("history"))?)?;
        let mut context = NativeToolContext {
            session_id: "session",
            task_id: "task",
            turn_id: "turn",
            call_id: "call",
            mode: AgentMode::SandboxAuto,
            plan_approved: false,
            approved_plan_scope: &[],
            can_intercept_effects: true,
            approval_request_id: None,
            now_ms: 100,
            deadline: Instant::now() + std::time::Duration::from_secs(5),
            cancellation: NativeToolCancellationToken::default(),
        };
        let NativeToolResult::AwaitingApproval { request, .. } =
            tools.delete_file(&context, &target)?
        else {
            return Err("expected approval".into());
        };
        let fingerprint = Some(request.operation_fingerprint);
        assert!(matches!(
            tools.consume_approval(&context, fingerprint),
            Err(NativeToolError::ApprovalMismatch)
        ));
        context.approval_request_id = Some(&request.request_id);
        assert!(matches!(
            tools.consume_approval_if_required(&context, fingerprint),
            Err(NativeToolError::ApprovalMismatch)
        ));
        assert!(tools.history.reply_permission_request(
            &request.request_id,
            "session",
            "task",
            true,
            101
        )?);
        context.now_ms = request.expires_at_ms;
        assert!(matches!(
            tools.consume_approval_if_required(&context, fingerprint),
            Err(NativeToolError::ApprovalMismatch)
        ));
        assert_eq!(fs::read(target)?, b"original");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn verified_delete_leaf_excludes_replacement_and_close_alone_is_inert()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let work = root.path().join("工作区");
        fs::create_dir(&work)?;
        let tools = NativeTools::open(&work, History::open(&root.path().join("history"))?)?;
        let target = tools.workspace_root.join("记录.txt");
        let other = tools.workspace_root.join("替换.txt");
        let prior = tools.workspace_root.join("原件.txt");
        fs::write(&target, b"same bytes")?;
        fs::write(&other, b"same bytes")?;
        let _parents = lock_parent(&target)?;
        let baseline = tools.capture_file(&target)?;
        let mut leaf = crate::path_guard::open_for_delete(&target)?;
        verify_edit_handle(&mut leaf, &baseline)?;
        assert!(fs::rename(&target, &prior).is_err());
        assert!(fs::rename(&other, &target).is_err());
        assert!(fs::write(&target, b"changed").is_err());
        drop(leaf);
        fs::rename(&target, &prior)?;
        fs::rename(&other, &target)?;
        let mut replacement = crate::path_guard::open_for_delete(&target)?;
        assert!(matches!(
            verify_edit_handle(&mut replacement, &baseline),
            Err(NativeToolError::TargetChanged)
        ));
        drop(replacement);
        assert_eq!(fs::read(prior)?, b"same bytes");
        assert_eq!(fs::read(target)?, b"same bytes");
        Ok(())
    }

    #[test]
    fn unified_patch_is_exact_and_preserves_line_ending_style()
    -> Result<(), Box<dyn std::error::Error>> {
        let original = "fn main() {\r\n    println!(\"old\");\r\n}\r\n";
        let patch = "--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1,3 +1,3 @@\n fn main() {\n-    println!(\"old\");\n+    println!(\"new\");\n }";
        assert_eq!(
            apply_unified_patch(original, patch)?,
            "fn main() {\r\n    println!(\"new\");\r\n}\r\n"
        );
        assert!(apply_unified_patch(original, patch.replace("old", "other").as_str()).is_err());
        Ok(())
    }

    #[test]
    fn unified_patch_preserves_each_line_ending_and_unterminated_tail()
    -> Result<(), NativeToolError> {
        let patch = "@@ -1,3 +1,4 @@\n 首\n-甲\n-乙\n+壹\n+贰\n+新增\n@@ -5 +6 @@\n-末\n+终\n";
        for (original, expected) in [
            (
                "首\r\n甲\r\n乙\r\n保留\r\n末\r\n",
                "首\r\n壹\r\n贰\r\n新增\r\n保留\r\n终\r\n",
            ),
            ("首\n甲\n乙\n保留\n末", "首\n壹\n贰\n新增\n保留\n终"),
            ("首\n甲\r\n乙\n保留\r\n末", "首\n壹\r\n贰\n新增\n保留\r\n终"),
        ] {
            for diff in [patch.to_owned(), patch.replace('\n', "\r\n")] {
                assert_eq!(apply_unified_patch(original, &diff)?, expected);
            }
        }
        Ok(())
    }

    #[test]
    fn unified_patch_handles_insertions_and_empty_output() -> Result<(), NativeToolError> {
        assert_eq!(
            apply_unified_patch("前\r\n后", "@@ -1,0 +2 @@\n+中\n@@ -2,0 +4 @@\n+尾")?,
            "前\r\n中\r\n后\r\n尾"
        );
        assert_eq!(apply_unified_patch("删\r\n", "@@ -1 +0,0 @@\n-删")?, "");
        assert_eq!(apply_unified_patch("", "@@ -0,0 +1 @@\n+初")?, "初");
        assert_eq!(
            apply_unified_patch("旧\r\n末\r", "@@ -1 +1 @@\n-旧\n+新")?,
            "新\r\n末\r"
        );
        Ok(())
    }

    #[test]
    fn unified_patch_mismatch_is_bounded_and_never_echoes_target_data() {
        let original = "目录\r\n未公开的内容\r\n尾行\r\n";
        for (patch, reason) in [
            ("@@ -1,2 +1,2 @@\r\n 目录\r\n 旧值\r\n", "context"),
            ("@@ -1,2 +1,2 @@\n 目录\n-旧值\n+新值", "removal"),
        ] {
            let error = apply_unified_patch(original, patch)
                .expect_err("stale patch")
                .to_string();
            for detail in [
                "hunk #1",
                reason,
                "target line 2",
                "expected first line \"目录\"",
                "旧值",
                "target lines 1-3",
            ] {
                assert!(error.contains(detail), "{error}");
            }
            assert!(!error.contains("未公开的内容"));
        }
        let long = format!("@@ -1 +1 @@\n-{}\n+新", "词".repeat(20000));
        let error = apply_unified_patch(original, &long)
            .expect_err("long mismatch")
            .to_string();
        assert!(error.contains("词词") && error.contains('…') && error.len() < 1024);
        let hidden = apply_unified_patch(
            original,
            concat!("@@ -1 +1 @@\n-", "pass", "word=fixture\n+新"),
        )
        .expect_err("sensitive mismatch")
        .to_string();
        assert!(hidden.contains("redacted") && !hidden.contains("fixture"));
        for (target, patch, expected) in [
            (original, "@@ -99 +99 @@\n-远\n+新", "target lines 1-3"),
            ("", "@@ -1 +1 @@\n-旧\n+新", "empty target"),
        ] {
            let error = apply_unified_patch(target, patch)
                .expect_err("past EOF")
                .to_string();
            assert!(
                error.contains("hunk #1") && error.contains(expected),
                "{error}"
            );
        }
    }

    #[test]
    fn bounded_line_reader_does_not_retain_an_oversized_line()
    -> Result<(), Box<dyn std::error::Error>> {
        let bytes = vec![b'x'; MAX_SEARCH_LINE_BYTES * 8];
        let mut reader = BufReader::new(Cursor::new(bytes));
        let mut line = Vec::new();
        let (read, oversized) = read_line_limited(&mut reader, &mut line, MAX_SEARCH_LINE_BYTES)?;
        assert_eq!(read, MAX_SEARCH_LINE_BYTES * 8);
        assert!(oversized);
        assert_eq!(line.len(), MAX_SEARCH_LINE_BYTES + 1);
        Ok(())
    }
}
