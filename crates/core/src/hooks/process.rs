//! One request, EOF, one response. The deadline includes both pipe directions.
use super::{
    Context,
    config::{Handler, overlaps},
    invalid,
};
use crate::{lock_directories, mcp::Image, path_guard::lock_parent};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const OUTPUT_LIMIT: u64 = 64 * 1024;

fn create_data_directory(path: &Path) -> io::Result<Vec<fs::File>> {
    let _parent = lock_parent(path)?;
    #[cfg(unix)]
    let result = flint_cli_host::unix_fs::create_directory(
        &flint_cli_host::unix_fs::pin(path.parent().ok_or_else(invalid)?)?,
        path.file_name().ok_or_else(invalid)?,
    )
    .map(drop);
    #[cfg(windows)]
    let result = fs::create_dir(path);
    if let Err(error) = result
        && error.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(error);
    }
    lock_directories(path)
}

impl Handler {
    pub fn run(&self, root: &Path, ctx: &Context<'_>, input: Vec<u8>) -> io::Result<Vec<u8>> {
        let deadline = ctx.deadline.min(Instant::now() + self.timeout);
        let stopped = || Instant::now() >= deadline || (ctx.cancelled)();
        if stopped() || input.len() > 4 * 1024 * 1024 {
            return Err(invalid());
        }
        let _project = lock_directories(root)?;
        let _cwd = lock_directories(ctx.cwd)?;
        let _locks = lock_parent(&self.program)?;
        #[cfg(windows)]
        let _file = crate::path_guard::open_regular(fs::File::options().read(true), &self.program)?;
        if !fs::symlink_metadata(&self.program)?.is_file() {
            return Err(invalid());
        }
        let path = fs::canonicalize(&self.program)?;
        if overlaps(root, &path) || overlaps(ctx.cwd, &path) {
            return Err(invalid());
        }
        let _image = Image::pin(&path, &stopped)?;
        let mut command = Command::new(&path);
        // Never start an interpreter in the project (implicit module / DLL lookup).
        command
            .current_dir(path.parent().ok_or_else(invalid)?)
            .args(&self.args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        command.env(
            "SystemRoot",
            std::env::var_os("SystemRoot").ok_or_else(invalid)?,
        );
        let _dirs = if let Some((plugin, data)) = &self.plugin {
            let plugin_guard = lock_directories(plugin)?;
            let base_guard = create_data_directory(data.parent().ok_or_else(invalid)?)?;
            let data_guard = create_data_directory(data)?;
            command.env("PLUGIN_ROOT", plugin).env("PLUGIN_DATA", data);
            Some((plugin_guard, base_guard, data_guard))
        } else {
            None
        };
        exchange(command, input, stopped)
    }
}

fn exchange(command: Command, input: Vec<u8>, stopped: impl Fn() -> bool) -> io::Result<Vec<u8>> {
    if stopped() {
        return Err(io::ErrorKind::TimedOut.into());
    }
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
    let mut job = Group::spawn(command)?;

    let mut stdin = job.stdin().take().ok_or_else(invalid)?;
    let stdout = job.stdout().take().ok_or_else(invalid)?;
    let writer = thread::Builder::new().spawn(move || stdin.write_all(&input))?;
    let reader = thread::Builder::new().spawn(move || {
        let mut output = Vec::new();
        stdout.take(OUTPUT_LIMIT + 1).read_to_end(&mut output)?;
        if output.len() as u64 > OUTPUT_LIMIT {
            return Err(invalid());
        }
        Ok(output)
    })?;
    loop {
        if stopped() {
            job.start_kill()?;
            #[cfg(windows)]
            {
                let end = Instant::now() + Duration::from_secs(2);
                while job.try_wait()?.is_none() && Instant::now() < end {
                    thread::sleep(Duration::from_millis(5));
                }
            }
            return Err(io::ErrorKind::TimedOut.into());
        }
        // Keep the group leader waitable while descendants could hold a pipe.
        // Never join a worker that might be stuck on a detached descendant.
        if reader.is_finished()
            && writer.is_finished()
            && let Some(status) = job.try_wait()?
        {
            if !status.success() {
                return Err(invalid());
            }
            writer.join().map_err(|_| invalid())??;
            return reader.join().map_err(|_| invalid())?;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(unix)]
struct Group {
    child: std::process::Child,
    reaped: bool,
}

#[cfg(unix)]
impl Group {
    fn spawn(mut command: Command) -> io::Result<Self> {
        use std::os::unix::process::CommandExt;
        Ok(Self {
            child: command.process_group(0).spawn()?,
            reaped: false,
        })
    }

    fn stdin(&mut self) -> &mut Option<std::process::ChildStdin> {
        &mut self.child.stdin
    }

    fn stdout(&mut self) -> &mut Option<std::process::ChildStdout> {
        &mut self.child.stdout
    }

    fn try_wait(&mut self) -> io::Result<Option<std::process::ExitStatus>> {
        let status = self.child.try_wait()?;
        self.reaped = status.is_some();
        Ok(status)
    }

    #[allow(unsafe_code)]
    fn start_kill(&mut self) -> io::Result<()> {
        unsafe extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        let pid = i32::try_from(self.child.id()).map_err(io::Error::other)?;
        if pid <= 1 || self.reaped {
            return Err(invalid());
        }
        // SAFETY: same ABI as native_tools/shell. The private leader has
        // not been reaped, so the group ID cannot have been recycled.
        if unsafe { kill(-pid, 9) } != 0 {
            return Err(io::Error::last_os_error());
        }
        self.child.wait()?;
        self.reaped = true;
        Ok(())
    }
}

#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.start_kill();
        }
    }
}
