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
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(super) trait ProcessHost {
    fn own(command: Command) -> CommandWrap;
    fn console(verb: &'static str) -> io::Result<u32>;
    fn release(job: Box<dyn ChildWrapper>, reaped: bool);
}

pub(super) fn owned(command: Command) -> CommandWrap {
    Platform::own(command)
}

pub(super) fn release(job: Box<dyn ChildWrapper>, reaped: bool) {
    Platform::release(job, reaped)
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
        let mut wrapped = Platform::own(cmd);
        if cancelled() {
            return Ok(Exit::Cancelled);
        }
        if Instant::now() >= deadline {
            return Ok(Exit::TimedOut);
        }
        let mut job = wrapped.spawn()?;
        let mut output = job
            .stdout()
            .take()
            .ok_or_else(|| io::Error::other("no PTY output"))?;
        let mut result = job
            .stderr()
            .take()
            .ok_or_else(|| io::Error::other("no PTY status"))?;
        let mut pump = Some(
            thread::Builder::new()
                .name("flint-pty-capture".into())
                .spawn(move || copy_chunks(&mut output, |data| self.push(data)))?,
        );
        let outcome = supervise(&mut *job, deadline, &mut cancelled, &mut pump);
        // Release the process tree before joining a potentially blocked reader.
        Platform::release(job, outcome.is_ok());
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
    job: &mut dyn ChildWrapper,
    deadline: Instant,
    cancelled: &mut impl FnMut() -> bool,
    pump: &mut Option<thread::JoinHandle<io::Result<()>>>,
) -> io::Result<ControlFlow<Exit, ExitStatus>> {
    loop {
        let status = job.try_wait()?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let stop = cancelled();
        if stop || remaining.is_zero() {
            if status.is_none() {
                job.start_kill()?;
                let until = Instant::now() + Duration::from_secs(2);
                while job.try_wait()?.is_none() {
                    if Instant::now() >= until {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "PTY job did not drain",
                        ));
                    }
                    thread::sleep(POLL);
                }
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

#[cfg(any(target_os = "linux", target_os = "android"))]
fn leader_exited(pid: u32) -> io::Result<bool> {
    use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid};
    use nix::unistd::Pid;
    let pid = Pid::from_raw(pid as i32);
    // Keep the zombie until after signalling its group. This prevents
    // accidentally targeting a recycled process group identifier.
    let flags = WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT;
    match waitid(Id::Pid(pid), flags) {
        Ok(WaitStatus::StillAlive) | Err(nix::errno::Errno::EINTR) => Ok(false),
        Ok(_) => Ok(true),
        Err(error) => Err(error.into()),
    }
}

#[cfg(target_os = "macos")]
fn watch_leader(pid: u32) -> io::Result<impl Fn() -> io::Result<bool>> {
    use nix::libc::timespec;
    use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};
    // NOTE_EXIT observes the leader without releasing its PID. A fast
    // command may already have exited before the filter is installed.
    let queue = Kqueue::new()?;
    let event = KEvent::new(
        pid as usize,
        EventFilter::EVFILT_PROC,
        EvFlags::EV_ADD | EvFlags::EV_ONESHOT,
        FilterFlag::NOTE_EXIT,
        0,
        0,
    );
    let exited = match queue.kevent(&[event], &mut [], None) {
        Ok(_) => false,
        Err(nix::errno::Errno::ESRCH) => true,
        Err(error) => return Err(error.into()),
    };
    Ok(move || {
        if exited {
            return Ok(true);
        }
        let timeout = timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        match queue.kevent(&[], &mut [event], Some(timeout)) {
            Ok(n) => Ok(n != 0),
            Err(nix::errno::Errno::EINTR) => Ok(false),
            Err(error) => Err(error.into()),
        }
    })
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
    let mut job = owned(command).spawn()?;
    #[cfg(target_os = "macos")]
    let exited = watch_leader(job.id())?;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let exited = {
        let pid = job.id();
        move || leader_exited(pid)
    };
    let missing = || io::Error::other("missing CLI pipe");
    let stdin = job.stdin().take().ok_or_else(missing)?;
    let stdout = job.stdout().take().ok_or_else(missing)?;
    let stderr = job.stderr().take().ok_or_else(missing)?;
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
        let mut reaped = false;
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
            let mut status = None;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if cancelled() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                if remaining.is_zero() {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                if !reaped {
                    #[cfg(windows)]
                    {
                        status = poll_leader(&mut *job)?;
                    }
                    #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
                    if exited()? {
                        job.start_kill()?;
                        status = job.inner_mut().inner_mut().try_wait()?;
                    }
                    // On other Unix platforms retain the group identity
                    // until no descendant can block a pipe on cancellation.
                    #[cfg(not(any(
                        windows,
                        target_os = "linux",
                        target_os = "android",
                        target_os = "macos"
                    )))]
                    if drained && writer.is_finished() {
                        status = job.try_wait()?;
                    }
                    reaped = status.is_some();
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
        if !reaped && job.start_kill().is_ok() {
            let until = Instant::now() + Duration::from_secs(2);
            while Instant::now() < until {
                if let Ok(Some(_)) = job.try_wait() {
                    reaped = true;
                    break;
                }
                thread::sleep(POLL);
            }
        }
        release(job, reaped);
        result
    })
}

/// Run in the owned relay. Only a compiled-in verb of this binary is allowed.
pub fn relay(verb: &'static str) -> io::Result<()> {
    let code = Platform::console(verb)?;
    io::stderr().write_all(&code.to_le_bytes())
}
