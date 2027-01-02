//! The owner supervises the process tree and drains bounded display bytes.
//! The platform relay returns its status out of band, never via the PTY.
use super::Capture;
#[cfg(unix)]
use super::posix::PosixPty as Platform;
#[cfg(windows)]
use super::windows::ConPty as Platform;
use process_wrap::std::{ChildWrapper, CommandWrap};
use std::{
    env,
    io::{self, Read, Write},
    ops::ControlFlow,
    process::{ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(super) trait ProcessHost {
    fn own(command: Command) -> CommandWrap;
    fn console(verb: &'static str) -> io::Result<u32>;
}

pub(super) struct Job {
    // All waits must go through this owner so a caller cannot reap the leader
    // while the group is still armed.
    child: Box<dyn ChildWrapper>,
    #[cfg(unix)]
    group: crate::process_group::Group,
}

impl Job {
    pub(super) fn spawn(command: Command) -> io::Result<Self> {
        let child = Platform::own(command).spawn()?;
        Ok(Self {
            #[cfg(unix)]
            group: crate::process_group::Group::new(child.id())?,
            child,
        })
    }

    pub(super) fn take_stdin(&mut self) -> io::Result<ChildStdin> {
        self.child
            .stdin()
            .take()
            .ok_or_else(|| io::ErrorKind::BrokenPipe.into())
    }

    pub(super) fn take_stdout(&mut self) -> io::Result<ChildStdout> {
        self.child
            .stdout()
            .take()
            .ok_or_else(|| io::ErrorKind::BrokenPipe.into())
    }

    fn take_stderr(&mut self) -> io::Result<ChildStderr> {
        self.child
            .stderr()
            .take()
            .ok_or_else(|| io::ErrorKind::BrokenPipe.into())
    }

    pub(super) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        #[cfg(unix)]
        {
            // The only Unix wrapper is ProcessGroup. Wait on its leader
            // directly, leaving all group operations to our owner.
            self.group.try_wait(self.child.inner_mut())
        }
        #[cfg(windows)]
        self.child.try_wait()
    }

    pub(super) fn stop(&mut self, timeout: Duration) -> io::Result<()> {
        #[cfg(unix)]
        self.group.terminate()?;
        #[cfg(windows)]
        self.child.start_kill()?;
        let until = Instant::now() + timeout;
        while self.try_wait()?.is_none() {
            if Instant::now() >= until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            thread::sleep(POLL);
        }
        Ok(())
    }
}

#[cfg(unix)]
impl Drop for Job {
    fn drop(&mut self) {
        // Covers errors while setting up pipes or starting the reader thread.
        if self.group.needs_cleanup() {
            let _ = self.stop(Duration::from_millis(250));
        }
    }
}

#[cfg(all(test, unix))]
#[test]
fn stop_finishes_reaping_after_the_group_has_been_signalled() -> io::Result<()> {
    use nix::unistd::{Pid, getpgid, getsid};
    use std::os::unix::process::ExitStatusExt;

    let mut command = Command::new("/bin/sleep");
    command.arg("10");
    let mut job = Job::spawn(command)?;
    let leader = Pid::from_raw(job.child.id() as i32);
    assert_eq!(getpgid(Some(leader))?, leader);
    assert_eq!(getsid(Some(leader))?, getsid(None)?);
    assert!(job.try_wait()?.is_none());
    job.group.terminate()?;
    assert!(job.group.needs_cleanup());
    job.stop(Duration::from_secs(2))?;
    assert!(!job.group.needs_cleanup());
    let status = job.try_wait()?.expect("reaped leader");
    assert_eq!(status.signal(), Some(nix::libc::SIGTERM));
    Ok(())
}

const POLL: Duration = Duration::from_millis(5);

#[derive(Debug, PartialEq, Eq)]
pub enum Exit {
    Exited(u32),
    Cancelled,
    TimedOut,
}

impl Capture {
    /// Blocking task-owner entry point. Only the running application image
    /// and a compiled-in relay verb are accepted. Never forward wire input.
    /// The relay must call `relay` before doing any other IO.
    pub fn run(
        self,
        verb: &'static str,
        deadline: Instant,
        mut cancelled: impl FnMut() -> bool,
    ) -> io::Result<Exit> {
        let image = env::current_exe()?;
        let mut cmd = Command::new(&image);
        cmd.arg(verb)
            .env_clear()
            .current_dir(
                image
                    .parent()
                    .ok_or_else(|| io::Error::other("missing image path"))?,
            )
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if cancelled() {
            return Ok(Exit::Cancelled);
        }
        if Instant::now() >= deadline {
            return Ok(Exit::TimedOut);
        }
        let mut job = Job::spawn(cmd)?;
        let mut output = job.take_stdout()?;
        let mut result = job.take_stderr()?;
        let mut pump = Some(
            thread::Builder::new()
                .name("flint-pty-capture".into())
                .spawn(move || copy_chunks(&mut output, |data| self.push(data)))?,
        );
        let outcome = supervise(&mut job, deadline, &mut cancelled, &mut pump);
        // Release the process tree before joining a potentially blocked reader.
        drop(job);
        let drained = join_pump(pump);
        let status = outcome?;
        drained?;
        match status {
            ControlFlow::Break(reason) => return Ok(reason),
            ControlFlow::Continue(status) if !status.success() => {
                return Err(io::Error::other("PTY relay failed"));
            }
            ControlFlow::Continue(_) => {}
        }
        // Only the relay has this pipe. Never parse status out of the VT stream.
        let mut code = [0; 4];
        result.read_exact(&mut code)?;
        if result.read(&mut [0])? != 0 {
            return Err(io::Error::other("invalid PTY status"));
        }
        Ok(Exit::Exited(u32::from_le_bytes(code)))
    }
}

fn join_pump(pump: Option<thread::JoinHandle<io::Result<()>>>) -> io::Result<()> {
    if let Some(handle) = pump {
        handle
            .join()
            .map_err(|_| io::Error::other("PTY capture panicked"))??;
    }
    Ok(())
}

fn supervise(
    job: &mut Job,
    deadline: Instant,
    cancelled: &mut impl FnMut() -> bool,
    pump: &mut Option<thread::JoinHandle<io::Result<()>>>,
) -> io::Result<ControlFlow<Exit, ExitStatus>> {
    loop {
        // Attribute the deadline to the poll, excluding the Unix grace period.
        let remaining = deadline.saturating_duration_since(Instant::now());
        let status = job.try_wait()?;
        let stop = cancelled();
        if stop || remaining.is_zero() {
            if status.is_none() {
                job.stop(Duration::from_secs(2))?;
            }
            return Ok(ControlFlow::Break(if stop {
                Exit::Cancelled
            } else {
                Exit::TimedOut
            }));
        }
        if let Some(status) = status {
            return Ok(ControlFlow::Continue(status));
        }
        if pump.as_ref().is_some_and(thread::JoinHandle::is_finished) {
            join_pump(pump.take())?;
        }
        thread::sleep(POLL.min(remaining));
    }
}

pub(super) fn copy_chunks(
    reader: &mut dyn Read,
    mut sink: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut buf = [0; 16 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => sink(&buf[..n])?,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

// A worker can exit while a descendant still owns any of the three pipes.
// Observe the leader independently of pipe EOF and the wrapper's group wait.
#[cfg(windows)]
fn poll_leader(job: &mut dyn ChildWrapper) -> io::Result<Option<ExitStatus>> {
    // ConPty::own wraps the child in JobObject, then KillOnDrop. The
    // JobObject wrapper itself waits for *all* descendants.
    let status = job.inner_mut().inner_mut().try_wait()?;
    if status.is_some() {
        // The job handle still names the whole tree after the leader exits.
        job.start_kill()?;
    }
    Ok(status)
}

/// Run one already verified headless command. Only the owner invokes the
/// decoder, so SQLite writes and event ordering never depend on reader threads.
pub fn stream(
    mut command: Command,
    input: &[u8],
    deadline: Instant,
    cancelled: impl Fn() -> bool,
    mut output: impl FnMut(bool, &[u8]) -> io::Result<()>,
) -> io::Result<ExitStatus> {
    use std::sync::mpsc::{self, RecvTimeoutError};
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    if Instant::now() >= deadline {
        return Err(io::ErrorKind::TimedOut.into());
    }
    let mut job = Job::spawn(command)?;
    let stdin = job.take_stdin()?;
    let stdout = job.take_stdout()?;
    let stderr = job.take_stderr()?;
    #[cfg(unix)]
    let closing = std::sync::atomic::AtomicBool::new(false);
    #[cfg(unix)]
    let (stdin, stdout, stderr) = {
        let stopped =
            || closing.load(std::sync::atomic::Ordering::Relaxed) || Instant::now() >= deadline;
        (
            crate::posix::Pipe::new(stdin, stopped)?,
            crate::posix::Pipe::new(stdout, stopped)?,
            crate::posix::Pipe::new(stderr, stopped)?,
        )
    };
    thread::scope(|scope| {
        let (send, receive) = mpsc::sync_channel::<(bool, Vec<u8>)>(8);
        let mut status = None;
        let result = (|| {
            let mut stdin = stdin;
            let writer =
                thread::Builder::new().spawn_scoped(scope, move || stdin.write_all(input))?;
            let mut readers = Vec::new();
            for (error, mut pipe) in [
                (false, Box::new(stdout) as Box<dyn Read + Send + '_>),
                (true, Box::new(stderr)),
            ] {
                let sender = send.clone();
                readers.push(thread::Builder::new().spawn_scoped(scope, move || {
                    copy_chunks(&mut pipe, |bytes| {
                        sender
                            .send((error, bytes.to_vec()))
                            .map_err(|_| io::ErrorKind::BrokenPipe.into())
                    })
                })?);
            }
            drop(send);
            let mut drained = false;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if cancelled() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                if remaining.is_zero() {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                if status.is_none() {
                    // On Unix Job observes the leader without reaping it until
                    // the final group signal. A descendant may still own a pipe.
                    #[cfg(unix)]
                    {
                        status = job.try_wait()?;
                    }
                    #[cfg(windows)]
                    {
                        status = poll_leader(&mut *job.child)?;
                    }
                }
                if drained {
                    if let Some(code) = status
                        && writer.is_finished()
                    {
                        let failed = |_| io::Error::other("CLI pipe failed");
                        writer.join().map_err(failed)??;
                        for reader in readers {
                            reader.join().map_err(failed)??;
                        }
                        return Ok(code);
                    }
                    thread::sleep(POLL.min(remaining));
                } else {
                    match receive.recv_timeout(POLL.min(remaining)) {
                        Ok((error, bytes)) => output(error, &bytes)?,
                        Err(RecvTimeoutError::Timeout) => (),
                        Err(RecvTimeoutError::Disconnected) => drained = true,
                    }
                }
            }
        })();
        // Unblock both a full channel and a blocked OS pipe before joining.
        drop(receive);
        #[cfg(unix)]
        closing.store(true, std::sync::atomic::Ordering::Relaxed);
        if status.is_none() {
            job.stop(Duration::from_secs(2))?;
        }
        drop(job);
        result
    })
}

/// Run in the owned relay. Only a compiled-in verb of this binary is allowed.
pub fn relay(verb: &'static str) -> io::Result<()> {
    let code = Platform::console(verb)?;
    io::stderr().write_all(&code.to_le_bytes())
}
