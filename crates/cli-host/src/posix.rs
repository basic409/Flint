//! The relay and its PTY child inherit one group. The child must not start
//! another session, which would detach it from cancellation by the owner.
use super::process::{Job, ProcessHost, copy_chunks};
use nix::{
    errno::Errno,
    fcntl::{FcntlArg, FdFlag, OFlag, fcntl},
    pty::{Winsize, openpty},
};
use process_wrap::std::{CommandWrap, ProcessGroup};
use std::{
    env,
    fs::File,
    io::{self, Read, Write},
    os::{fd::AsFd, unix::process::ExitStatusExt},
    process::{Command, Stdio},
    thread,
    time::Duration,
};

/// One bounded request to a system keyring helper. Neither the terminal
/// capture nor a diagnostic stream may see its input or output.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn keyring_io(
    command: Command,
    input: &[u8],
    deadline: std::time::Instant,
) -> io::Result<Vec<u8>> {
    #[cfg(target_os = "linux")]
    let program = "/usr/bin/secret-tool";
    #[cfg(target_os = "macos")]
    let program = "/usr/bin/security";
    if command.get_program() != program {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    piped(command, input, deadline)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn piped(
    mut command: Command,
    input: &[u8],
    deadline: std::time::Instant,
) -> io::Result<Vec<u8>> {
    let expired = || std::time::Instant::now() >= deadline;
    if expired() || input.len() > 4096 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut job = Job::spawn(command)?;
    let mut reaped = false;
    let result = (|| {
        // Drain only after closing stdin. These helpers read one item to EOF.
        Pipe::new(job.take_stdin()?, expired)?.write_all(input)?;
        let stdout = Pipe::new(job.take_stdout()?, expired)?;
        let mut bytes = Vec::new();
        stdout.take(4098).read_to_end(&mut bytes)?;
        if bytes.len() > 4097 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        while !expired() {
            if let Some(status) = job.try_wait()? {
                reaped = true;
                return if status.success() {
                    Ok(bytes)
                } else {
                    Err(io::ErrorKind::PermissionDenied.into())
                };
            }
            thread::sleep(Duration::from_millis(2));
        }
        Err(io::ErrorKind::TimedOut.into())
    })();
    if !reaped {
        job.stop(Duration::from_millis(250))?;
    }
    result
}

// A descendant can retain a pipe after the process group exits. Keep only
// the parent's ends nonblocking, so joining the worker never depends on EOF.
pub(super) struct Pipe<T, F> {
    inner: T,
    stopped: F,
}

impl<T: AsFd, F: Fn() -> bool> Pipe<T, F> {
    pub(super) fn new(inner: T, stopped: F) -> io::Result<Self> {
        let flags = OFlag::from_bits_retain(fcntl(&inner, FcntlArg::F_GETFL)?);
        fcntl(&inner, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
        Ok(Self { inner, stopped })
    }

    fn retry(&mut self, mut op: impl FnMut(&mut T) -> io::Result<usize>) -> io::Result<usize> {
        while !(self.stopped)() {
            match op(&mut self.inner) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                result => return result,
            }
        }
        Err(io::ErrorKind::BrokenPipe.into())
    }
}

impl<T: AsFd + Read, F: Fn() -> bool> Read for Pipe<T, F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.retry(|io| io.read(buf))
    }
}

impl<T: AsFd + Write, F: Fn() -> bool> Write for Pipe<T, F> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.retry(|io| io.write(buf))
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

pub(super) struct PosixPty;

impl ProcessHost for PosixPty {
    fn own(command: Command) -> CommandWrap {
        let mut wrapped = CommandWrap::from(command);
        // ProcessGroup sets CommandExt::process_group(0) once before exec.
        // Stay in the parent's session. A session leader cannot change groups.
        wrapped.wrap(ProcessGroup::leader());
        wrapped
    }

    fn console(verb: &'static str) -> io::Result<u32> {
        let size = Winsize {
            ws_row: 32,
            ws_col: 160,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let pair = openpty(Some(&size), None)?;
        for fd in [&pair.master, &pair.slave] {
            fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
        }
        let image = env::current_exe()?;
        let mut child = Command::new(&image)
            .arg(verb)
            .current_dir(
                image
                    .parent()
                    .ok_or_else(|| io::Error::other("missing image path"))?,
            )
            .env_clear()
            .env("TERM", "xterm-256color")
            .stdin(Stdio::null())
            .stdout(Stdio::from(pair.slave.try_clone()?))
            .stderr(Stdio::from(pair.slave))
            .spawn()?;
        let mut output = io::stdout().lock();
        let copied = copy_chunks(&mut Master(pair.master.into()), |bytes| {
            output.write_all(bytes)?;
            output.flush()
        });
        if copied.is_err() {
            child.kill()?;
        }
        let status = child.wait()?;
        copied?;
        match (status.code(), status.signal()) {
            (Some(code), _) => Ok(code as u32),
            (_, Some(signal)) => Ok(128 + signal as u32),
            _ => Err(io::Error::other("missing PTY status")),
        }
    }
}

struct Master(File);

impl Read for Master {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buf) {
            // Linux reports EIO after the last slave descriptor closes.
            Err(e) if e.raw_os_error() == Some(Errno::EIO as i32) => Ok(0),
            result => result,
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn helper_needs_success_eof_and_bounded_io() -> io::Result<()> {
        let end = Instant::now() + Duration::from_secs(4);
        let cat = || Command::new("/bin/cat");
        assert!(keyring_io(cat(), b"", end).is_err());
        assert_eq!(piped(cat(), &[42; 4096], end)?, vec![42; 4096]);
        assert!(piped(cat(), &[42; 4097], end).is_err());
        let shell = |script: &str| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]);
            command
        };
        assert!(piped(shell("printf partial; exit 1"), b"", end).is_err());
        assert!(piped(shell("printf '%05000d' 1"), b"", end).is_err());
        assert!(
            piped(
                shell("sleep 20"),
                b"",
                Instant::now() + Duration::from_millis(50)
            )
            .is_err()
        );
        assert!(Instant::now() < end);
        Ok(())
    }
}
