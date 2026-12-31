//! The workspace command surface accepts complete, read-only invocations.
//! No shell, PATH search, user-specified executable, or project code.
use super::*;

const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MAX_TIMEOUT_MS: u64 = 120_000;
const DEFAULT_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_OUTPUT_BYTES: usize = 256 * 1024;

impl NativeTools {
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
        let _workspace = self.guard_mutation(context)?;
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
        let Some(command) = permitted_command(program, &args)? else {
            return Ok(NativeToolResult::Denied {
                reason: PermissionReason::UnknownImpact,
            });
        };
        let cwd = match cwd_rel.as_deref() {
            None => self.workspace_root.to_owned(),
            Some(path) if path == Path::new(".") => self.workspace_root.to_owned(),
            Some(path) => self.checked_workspace_path(path)?,
        };
        let _directories = lock_directories(&cwd)?;
        if fs::canonicalize(&cwd)? != cwd {
            return Err(NativeToolError::TargetChanged);
        }
        // WHERE only inspects the name. Reject redirected entries just as
        // the native readers do, and pin any existing marker until exit.
        let marker = match args.first().and_then(|arg| arg.strip_prefix(".:")) {
            Some(name) => match self.open_verified_read(&cwd.join(name)) {
                Ok(file) => Some(file),
                Err(NativeToolError::Io(e)) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            },
            None => None,
        };
        let kind = NativeToolKind::RunWorkspaceCommand;
        let mut arguments = vec![program.to_owned()];
        arguments.extend(args);
        arguments.push(format!("timeout_ms={timeout_ms}"));
        arguments.push(format!("max_output_bytes={limit}"));
        // NUL cannot occur in any admitted program name or argument.
        let mut identity = blake3::Hasher::new();
        identity.update(command.get_program().as_encoded_bytes());
        identity.update(&[0]);
        identity.update(arguments.join("\0").as_bytes());
        if let Some(file) = &marker {
            identity.update(&[0]);
            identity.update(&file_identity(file)?);
        }
        let operation = PermissionOperation::new(
            OperationClass::HighRisk,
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
        context.check_active()?;
        self.consume_approval_if_required(context, decision.operation_fingerprint)?;
        context.check_active()?;
        let deadline = context
            .deadline
            .min(Instant::now() + Duration::from_millis(timeout_ms));
        let output = run_job(command, &cwd, deadline, &context.cancellation, limit)?;
        Ok(NativeToolResult::Completed {
            output,
            snapshot_id: None,
        })
    }
}

#[cfg(windows)]
fn permitted_command(program: &str, args: &[String]) -> io::Result<Option<Command>> {
    // The NT system root is independent of mutable environment variables.
    // ".:" gives WHERE an explicit search directory, without PATH fallback.
    let [arg] = args else { return Ok(None) };
    let arg = match (program, arg.as_str()) {
        (
            "where" | "where.exe",
            fixed @ ("/?" | ".:Cargo.toml" | ".:README.md" | ".:pubspec.yaml"),
        ) => fixed,
        _ => return Ok(None),
    };
    let image = fs::canonicalize(r"\\?\GLOBALROOT\SystemRoot\System32\where.exe")?;
    let mut command = Command::new(image);
    command.arg(arg);
    Ok(Some(command))
}

#[cfg(not(windows))]
fn permitted_command(_: &str, _: &[String]) -> io::Result<Option<Command>> {
    Ok(None)
}

#[cfg(not(windows))]
fn run_job(
    _: Command,
    _: &Path,
    _: Instant,
    _: &NativeToolCancellationToken,
    _: usize,
) -> Result<String, NativeToolError> {
    Err(NativeToolError::InvalidInput(
        "Windows job control is required",
    ))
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
    let (exit, _elapsed, stdout, _stderr) =
        match run_job_raw(command, &work_dir, deadline, cancellation, 16 * 1024) {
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

#[cfg(windows)]
fn run_job(
    command: Command,
    cwd: &Path,
    deadline: Instant,
    cancellation: &NativeToolCancellationToken,
    limit: usize,
) -> Result<String, NativeToolError> {
    let (exit, elapsed, stdout, stderr) = run_job_raw(command, cwd, deadline, cancellation, limit)?;
    let mut remaining = limit;
    let mut truncated = false;
    let mut render = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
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

#[cfg(windows)]
fn run_job_raw(
    mut command: Command,
    cwd: &Path,
    deadline: Instant,
    cancellation: &NativeToolCancellationToken,
    limit: usize,
) -> Result<(i32, u128, Vec<u8>, Vec<u8>), NativeToolError> {
    use process_wrap::std::{CommandWrap, CreationFlags, JobObject, KillOnDrop};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    command
        .current_dir(cwd)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut wrapped = CommandWrap::from(command);
    wrapped
        .wrap(CreationFlags(CREATE_NO_WINDOW))
        .wrap(JobObject)
        .wrap(KillOnDrop);
    let started = Instant::now();
    let (status, stdout, stderr) = thread::scope(|scope| -> Result<_, NativeToolError> {
        check_running(deadline, cancellation)?;
        // Keep the job inside the scope. Its last handle must close *before*
        // joining readers, including on a failed spawn or a worker panic.
        let mut job = wrapped.spawn()?;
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
                    let until = Instant::now() + Duration::from_secs(2);
                    while job.try_wait()?.is_none() {
                        if Instant::now() >= until {
                            return Err(io::Error::other("workspace job did not drain").into());
                        }
                        thread::sleep(Duration::from_millis(5));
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

#[cfg(windows)]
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

#[cfg(windows)]
fn drain(mut reader: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    io::copy(&mut reader, &mut io::sink())?;
    Ok(bytes)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{env, os::windows::fs::OpenOptionsExt};

    type Test = Result<(), Box<dyn std::error::Error>>;
    const NAME: &str = "native_tools::shell::tests::edit_and_shell_owned_job";
    const MARKER: &str = concat!("FLINT_TEST_", "INHERITANCE");

    // Only the test binary can launch this fixture. The public command
    // policy never admits a test executable, script, sleep or shell.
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
                let outcome = run_job(leader, &cwd, deadline, &stop, 512);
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

        let sensitive = temp.path().join("secret_workspace");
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
