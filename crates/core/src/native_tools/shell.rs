//! Structured, high-risk workspace commands. Approval covers the resolved
//! invocation, not a sandbox: build tools can themselves run project code.
use super::*;

#[path = "shell_policy.rs"]
mod shell_policy;

const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MAX_TIMEOUT_MS: u64 = 120_000;
const DEFAULT_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_OUTPUT_BYTES: usize = 256 * 1024;

pub struct WorkspaceCommand {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub timeout_ms: Option<u64>,
    pub max_output_bytes: Option<usize>,
}

impl WorkspaceCommand {
    // The approval journal accepts 128 fields. Reserve the image, optional SDK
    // entry point, two resource limits and the original program name.
    pub const MAX_ARGS: usize = 128 - 5;

    /// The activity event precedes validation. Only publish a known tool name.
    pub fn program_label(program: &str) -> Option<&'static str> {
        shell_policy::tool_name(program)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Direct,
    Executor,
    ReadOnlyDelegate,
}

impl NativeTools {
    /// The model entry point supports one-shot Ask approvals. Keep the
    /// original native API's stricter Ask behavior intact.
    pub fn run_model_command(
        &mut self,
        context: &NativeToolContext<'_>,
        command: WorkspaceCommand,
        read_only: bool,
    ) -> Result<NativeToolResult, NativeToolError> {
        let source = if read_only {
            Source::ReadOnlyDelegate
        } else {
            Source::Executor
        };
        self.run_command(context, command, source)
    }

    /// Run on a blocking worker. The byte budget covers both captured streams.
    pub fn run_workspace_command(
        &mut self,
        context: &NativeToolContext<'_>,
        program: &str,
        args: Vec<String>,
        cwd_rel: Option<PathBuf>,
        timeout_ms: Option<u64>,
        max_output_bytes: Option<usize>,
    ) -> Result<NativeToolResult, NativeToolError> {
        self.run_command(
            context,
            WorkspaceCommand {
                program: program.to_owned(),
                args,
                cwd: cwd_rel,
                timeout_ms,
                max_output_bytes,
            },
            Source::Direct,
        )
    }

    fn run_command(
        &mut self,
        context: &NativeToolContext<'_>,
        command: WorkspaceCommand,
        source: Source,
    ) -> Result<NativeToolResult, NativeToolError> {
        let WorkspaceCommand {
            program,
            args,
            cwd: cwd_rel,
            timeout_ms,
            max_output_bytes,
        } = command;
        let _workspace = self.guard_mutation(context)?;
        if args.len() > WorkspaceCommand::MAX_ARGS
            || args.iter().map(String::len).sum::<usize>() > 32 * 1024
        {
            return Err(NativeToolError::InvalidInput(
                "command arguments are too large",
            ));
        }
        let timeout_ms = timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);
        let limit = max_output_bytes.unwrap_or(DEFAULT_OUTPUT_BYTES);
        if !(1..=MAX_TIMEOUT_MS).contains(&timeout_ms)
            || !(1..=MAX_OUTPUT_BYTES).contains(&limit)
            || program.trim().is_empty()
            || program.contains('\0')
            || args.iter().any(|arg| arg.contains('\0'))
        {
            return Err(NativeToolError::InvalidInput(
                "invalid command or execution limits",
            ));
        }
        let cwd = match cwd_rel.as_deref() {
            None => self.workspace_root.to_owned(),
            Some(path) if path == Path::new(".") => self.workspace_root.to_owned(),
            Some(path) => self.checked_workspace_path(path)?,
        };
        let _directories = lock_directories(&cwd).map_err(|err| {
            if source != Source::Direct
                && matches!(
                    err.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::NotADirectory
                )
            {
                NativeToolError::InvalidInput("use a workspace directory without links")
            } else {
                err.into()
            }
        })?;
        if !cwd.to_str().is_some_and(shell_policy::display_safe) {
            return Err(NativeToolError::InvalidInput(
                "invalid workspace-relative path",
            ));
        }
        let directory = same_file::Handle::from_path(&cwd)?;
        if !cwd.is_dir() || fs::canonicalize(&cwd)? != cwd {
            return Err(NativeToolError::TargetChanged);
        }
        let Some(invocation) = shell_policy::prepare(self, &cwd, &program, &args, source)? else {
            return Ok(NativeToolResult::Denied {
                reason: PermissionReason::UnknownImpact,
            });
        };
        let kind = NativeToolKind::RunWorkspaceCommand;
        let mut arguments = vec![invocation.image.display().to_string()];
        // Include any host-supplied SDK entry point in the exact disclosure.
        arguments.extend(
            invocation
                .command
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned()),
        );
        arguments.push(format!("timeout_ms={timeout_ms}"));
        arguments.push(format!("max_output_bytes={limit}"));
        let legacy_where = source == Source::Direct
            && (program.eq_ignore_ascii_case("where") || program.eq_ignore_ascii_case("where.exe"));
        if !legacy_where {
            // The resolved image can be a multicall binary such as rustup.
            arguments.push(format!("program={program}"));
        }
        let mut identity = invocation.identity()?;
        // The permission evaluator separately binds the canonical cwd and
        // directory identity. No argument can contain the NUL separator.
        identity.update(program.as_bytes()).update(&[0]);
        identity.update(arguments.join("\0").as_bytes());
        let operation = PermissionOperation::new(
            invocation.class,
            vec![cwd.to_owned()],
            false,
            context.bind(kind, identity.finalize().as_bytes()),
        );
        let decision = self.evaluate(context, &operation)?;
        if decision.resolved_targets != operation.targets {
            return Err(NativeToolError::TargetChanged);
        }
        if decision.action != PermissionAction::Allow {
            return self.handle_decision(context, decision, kind, &cwd, &arguments);
        }
        if context.approval_request_id.is_some() {
            context.check_active()?;
            invocation.verify(&cwd, &directory)?;
            self.consume_approval(context, decision.operation_fingerprint)?;
        }
        context.check_active()?;
        // Consuming a ticket performs I/O. Recheck the handles at launch,
        // especially on platforms without Windows directory share locks.
        invocation.verify(&cwd, &directory)?;
        let deadline = context
            .deadline
            .min(Instant::now() + Duration::from_millis(timeout_ms));
        let output = run_job(
            invocation.command,
            invocation.environment,
            &cwd,
            deadline,
            &context.cancellation,
            limit,
        )?;
        Ok(NativeToolResult::Completed {
            output,
            snapshot_id: None,
        })
    }
}

#[cfg(windows)]
fn simplify_drive_path(path: &Path) -> Option<PathBuf> {
    let raw = path.to_str()?;
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(raw);
    let bytes = stripped.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\' {
        let candidate = PathBuf::from(stripped);
        if same_file::is_same_file(&candidate, path).unwrap_or(false) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(windows)]
pub(super) fn windows_shell_location(
    cwd: &Path,
    deadline: Instant,
    cancellation: &NativeToolCancellationToken,
) -> Result<String, NativeToolError> {
    let image = fs::canonicalize(r"\\?\GLOBALROOT\SystemRoot\System32\cmd.exe")
        .map_err(|_| NativeToolError::InvalidInput("Windows Shell is unavailable."))?;
    let work_dir = simplify_drive_path(cwd).ok_or(NativeToolError::InvalidInput(
        "Workspace location check failed.",
    ))?;
    let mut command = Command::new(image);
    command.args(["/D", "/U", "/C", "cd"]);
    let (exit, _elapsed, stdout, _stderr) = match run_job_raw(
        command,
        vec![],
        &work_dir,
        deadline,
        cancellation,
        16 * 1024,
    ) {
        Ok(output) => output,
        Err(NativeToolError::Cancelled) => return Err(NativeToolError::Cancelled),
        Err(NativeToolError::TimedOut) => return Err(NativeToolError::TimedOut),
        Err(_) => {
            return Err(NativeToolError::InvalidInput(
                "Workspace location query could not start.",
            ));
        }
    };
    if exit != 0 {
        return Err(NativeToolError::InvalidInput(
            "Workspace location check failed.",
        ));
    }
    let (pairs, rem) = stdout.as_chunks::<2>();
    if !rem.is_empty() {
        return Err(NativeToolError::InvalidInput(
            "Workspace location check failed.",
        ));
    }
    let units: Vec<u16> = pairs.iter().map(|&pair| u16::from_le_bytes(pair)).collect();
    let decoded = String::from_utf16(&units)
        .map_err(|_| NativeToolError::InvalidInput("Workspace location check failed."))?;
    let text = decoded
        .trim_start_matches('\u{feff}')
        .trim_end_matches(['\r', '\n']);
    if text.is_empty() || !same_file::is_same_file(Path::new(text), cwd).unwrap_or(false) {
        return Err(NativeToolError::InvalidInput(
            "Workspace location check failed.",
        ));
    }
    Ok(crate::stop_hook::redact_line(text))
}

fn run_job(
    command: Command,
    environment: shell_policy::Environment,
    cwd: &Path,
    deadline: Instant,
    cancellation: &NativeToolCancellationToken,
    limit: usize,
) -> Result<String, NativeToolError> {
    // A small disclosure budget can end in the middle of a sensitive line.
    // Read ahead for classification, bounded by the same hard capture limit.
    let capture = (limit + 4096).min(MAX_OUTPUT_BYTES);
    let (exit, elapsed, stdout, stderr) =
        run_job_raw(command, environment, cwd, deadline, cancellation, capture)?;
    let mut remaining = limit;
    let mut truncated = stdout.len() > limit || stderr.len() > limit;
    let mut render = |bytes: &[u8]| {
        // drain retains one extra byte. If the final line is still incomplete,
        // never publish a prefix we could not classify.
        let bytes = if bytes.len() > capture {
            let end = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
            &bytes[..end]
        } else {
            bytes
        };
        let text = String::from_utf8_lossy(bytes);
        let mut safe = String::new();
        for line in text.split_inclusive('\n') {
            if safe.len() >= remaining {
                truncated = true;
                break;
            }
            let body = line.trim_end_matches('\n');
            let rendered = shell_policy::redact(body);
            if rendered != body && rendered.len() > remaining - safe.len() {
                // Keep the localized redaction marker atomic.
                truncated = true;
                break;
            }
            safe.push_str(&rendered);
            if line.ends_with('\n') {
                safe.push('\n');
            }
        }
        let text = safe;
        let end = text.floor_char_boundary(remaining.min(text.len()));
        truncated |= end < text.len();
        remaining -= end;
        text[..end].to_owned()
    };
    let out = render(&stdout);
    let err = render(&stderr);
    let marker = if truncated { "\n[truncated]" } else { "" };
    Ok(format!(
        "exit_code={exit} elapsed_ms={elapsed}\nstdout:\n{out}\nstderr:\n{err}{marker}"
    ))
}

fn run_job_raw(
    mut command: Command,
    environment: shell_policy::Environment,
    cwd: &Path,
    deadline: Instant,
    cancellation: &NativeToolCancellationToken,
    limit: usize,
) -> Result<(i32, u128, Vec<u8>, Vec<u8>), NativeToolError> {
    command
        .current_dir(cwd)
        .env_clear()
        .envs(environment)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let started = Instant::now();
    let (status, stdout, stderr) = thread::scope(|scope| -> Result<_, NativeToolError> {
        check_running(deadline, cancellation)?;
        // Keep the job inside the scope. Its last handle must close *before*
        // joining readers, including on a failed spawn or a worker panic.
        #[cfg(windows)]
        let mut job = {
            use process_wrap::std::{CommandWrap, CreationFlags, JobObject, KillOnDrop};
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
            CommandWrap::from(command)
                .wrap(CreationFlags(CREATE_NO_WINDOW))
                .wrap(JobObject)
                .wrap(KillOnDrop)
                .spawn()?
        };
        #[cfg(unix)]
        let mut job = unix::Group::spawn(command)?;
        let stdout = job
            .stdout()
            .take()
            .ok_or_else(|| io::Error::other("missing stdout"))?;
        let stderr = job
            .stderr()
            .take()
            .ok_or_else(|| io::Error::other("missing stderr"))?;
        let out = thread::Builder::new().spawn_scoped(scope, move || drain(stdout, limit))?;
        let err = thread::Builder::new().spawn_scoped(scope, move || drain(stderr, limit))?;
        let result = loop {
            let status = job.try_wait()?;
            if let Err(stop) = check_running(deadline, cancellation) {
                if status.is_none() {
                    job.start_kill()?;
                    #[cfg(windows)]
                    {
                        let until = Instant::now() + Duration::from_secs(2);
                        while job.try_wait()?.is_none() {
                            if Instant::now() >= until {
                                return Err(io::Error::other("workspace job did not drain").into());
                            }
                            thread::sleep(Duration::from_millis(5));
                        }
                    }
                }
                break Err(stop);
            }
            if let Some(status) = status {
                break Ok(status);
            }
            thread::sleep(
                Duration::from_millis(5).min(deadline.saturating_duration_since(Instant::now())),
            );
        };
        drop(job);
        let stdout = out
            .join()
            .map_err(|_| io::Error::other("stdout worker failed"))??;
        let stderr = err
            .join()
            .map_err(|_| io::Error::other("stderr worker failed"))??;
        Ok((result?, stdout, stderr))
    })?;
    let exit = status
        .code()
        .ok_or_else(|| io::Error::other("missing process exit code"))?;
    Ok((exit, started.elapsed().as_millis(), stdout, stderr))
}

fn check_running(
    deadline: Instant,
    cancellation: &NativeToolCancellationToken,
) -> Result<(), NativeToolError> {
    if cancellation.is_cancelled() {
        Err(NativeToolError::Cancelled)
    } else if Instant::now() >= deadline {
        Err(NativeToolError::TimedOut)
    } else {
        Ok(())
    }
}

fn drain(mut reader: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    io::copy(&mut reader, &mut io::sink())?;
    Ok(bytes)
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::{
        os::unix::process::CommandExt,
        process::{Child, ChildStderr, ChildStdout, ExitStatus},
    };

    pub(super) struct Group {
        child: Child,
        pgid: i32,
        finished: bool,
    }

    impl Group {
        pub(super) fn spawn(mut command: Command) -> io::Result<Self> {
            // setpgid(0, 0) in the child, before exec. The leader's PID is
            // also our private PGID, never the caller's process group.
            let child = command.process_group(0).spawn()?;
            let pgid = i32::try_from(child.id()).map_err(io::Error::other)?;
            Ok(Self {
                child,
                pgid,
                finished: false,
            })
        }

        pub(super) fn stdout(&mut self) -> &mut Option<ChildStdout> {
            &mut self.child.stdout
        }

        pub(super) fn stderr(&mut self) -> &mut Option<ChildStderr> {
            &mut self.child.stderr
        }

        pub(super) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
            let Some(status) = self.child.try_wait()? else {
                return Ok(None);
            };
            // A leader can exit before a descendant holding a pipe open.
            // Keep polling the group under the same deadline in that case.
            self.finished = !self.signal(0)?;
            Ok(self.finished.then_some(status))
        }

        #[allow(unsafe_code)]
        fn signal(&self, signal: i32) -> io::Result<bool> {
            unsafe extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            // SAFETY: kill takes two integers (pid_t and int on Linux/macOS).
            // Never pass 0 or -1, both of which target unrelated processes.
            if self.pgid <= 1 {
                return Err(io::Error::other("invalid workspace process group"));
            }
            if unsafe { kill(-self.pgid, signal) } == 0 {
                return Ok(true);
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(3) {
                // ESRCH on Linux and macOS
                Ok(false)
            } else {
                Err(error)
            }
        }

        pub(super) fn start_kill(&mut self) -> io::Result<()> {
            const SIGTERM: i32 = 15;
            const SIGKILL: i32 = 9;
            if self.signal(SIGTERM)? {
                thread::sleep(Duration::from_millis(100));
                self.signal(SIGKILL)?;
            }
            self.child.wait()?;
            self.finished = true;
            Ok(())
        }
    }

    impl Drop for Group {
        fn drop(&mut self) {
            if !self.finished {
                let _ = self.start_kill();
            }
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{env, os::windows::fs::OpenOptionsExt};

    type Test = Result<(), Box<dyn std::error::Error>>;
    const NAME: &str = "native_tools::shell::tests::edit_and_shell_owned_job";
    const MARKER: &str = concat!("FLINT_TEST_", "INHERITANCE");

    // Only the test binary can launch this fixture. The public command
    // policy never admits a test executable, sleep or shell.
    fn fixture() -> io::Result<Command> {
        let mut cmd = Command::new(env::current_exe()?);
        cmd.args(["--exact", NAME, "--nocapture"]);
        Ok(cmd)
    }

    fn observe(path: &Path, locked: bool) -> io::Result<()> {
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            match File::open(path) {
                Ok(_) if !locked => return Ok(()),
                Err(e) if e.raw_os_error() == Some(32) && locked => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound && locked => (),
                Err(e) if e.raw_os_error() == Some(32) => (),
                Err(e) => return Err(e),
                Ok(_) => return Err(io::Error::other("descendant already exited")),
            }
            if Instant::now() >= until {
                return Err(io::Error::other("job lock did not change"));
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn edit_and_shell_owned_job() -> Test {
        let here = env::current_dir()?;
        if here.ends_with("job-leaf") {
            let _lock = File::options()
                .write(true)
                .create_new(true)
                .share_mode(0)
                .open("live")?;
            thread::sleep(Duration::from_secs(8));
            return Ok(());
        }
        if here.ends_with("job-leader") {
            // Only a successfully scrubbed leader can start the observed leaf.
            assert!(env::var_os(MARKER).is_none());
            let _leaf = fixture()?.current_dir("job-leaf").spawn()?;
            return Ok(());
        }
        if here.ends_with("job-owner") {
            run_job(
                fixture()?,
                vec![],
                &here.join("job-leader"),
                Instant::now() + Duration::from_secs(6),
                &NativeToolCancellationToken::default(),
                512,
            )?;
            return Err("job owner returned before termination".into());
        }
        for cancel in [false, true] {
            let temp = tempfile::tempdir()?;
            let cwd = temp.path().join("job-leader");
            let leaf = cwd.join("job-leaf");
            fs::create_dir_all(&leaf)?;
            let path = leaf.join("live");
            let stop = NativeToolCancellationToken::default();
            let mut leader = fixture()?;
            leader.env(MARKER, "1");
            let timeout = if cancel { 5_000 } else { 1_200 };
            let deadline = Instant::now() + Duration::from_millis(timeout);
            thread::scope(|scope| -> Test {
                let watcher = scope.spawn(|| -> io::Result<()> {
                    observe(&path, true)?;
                    if cancel {
                        stop.cancel();
                    }
                    Ok(())
                });
                let outcome = run_job(leader, vec![], &cwd, deadline, &stop, 512);
                watcher.join().map_err(|_| "lock observer failed")??;
                if cancel {
                    assert!(matches!(outcome, Err(NativeToolError::Cancelled)));
                } else {
                    assert!(matches!(outcome, Err(NativeToolError::TimedOut)));
                }
                Ok(())
            })?;
            observe(&path, false)?;
        }
        // No destructor runs in an abruptly terminated owner. The kernel
        // must still close its job and release the surviving leaf.
        let temp = tempfile::tempdir()?;
        let owner_dir = temp.path().join("job-owner");
        let leaf = owner_dir.join("job-leader/job-leaf");
        fs::create_dir_all(&leaf)?;
        let path = leaf.join("live");
        let mut owner = fixture()?
            .env(MARKER, "1")
            .current_dir(owner_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let observed = observe(&path, true);
        let terminated = owner.kill();
        let status = owner.wait()?;
        observed?;
        terminated?;
        assert!(!status.success());
        observe(&path, false)?;
        Ok(())
    }

    #[test]
    fn windows_shell_location_handles_verbatim_unicode_path() -> Test {
        let temp = tempfile::tempdir()?;
        let work = temp.path().join("工作区\u{3000}");
        fs::create_dir(&work)?;
        let canonical = fs::canonicalize(&work)?;
        let output = windows_shell_location(
            &canonical,
            Instant::now() + Duration::from_secs(5),
            &NativeToolCancellationToken::default(),
        )?;
        assert_eq!(fs::canonicalize(Path::new(&output))?, canonical);
        assert!(output.ends_with("工作区\u{3000}"));

        let sensitive = temp.path().join(concat!("sec", "ret_workspace"));
        fs::create_dir(&sensitive)?;
        let redacted = windows_shell_location(
            &fs::canonicalize(&sensitive)?,
            Instant::now() + Duration::from_secs(5),
            &NativeToolCancellationToken::default(),
        )?;
        assert_eq!(redacted, "[redacted sensitive output]");
        Ok(())
    }
}
