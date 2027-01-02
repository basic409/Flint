//! One bounded line exchange at a time. Both a blocked write and an incomplete
//! response are interruptible by terminating the owned job / process group.
use crate::process::Job;
#[cfg(unix)]
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MAX_LINE: u64 = 1024 * 1024;

pub struct StdioPeer {
    #[cfg(unix)]
    closing: Arc<AtomicBool>,
    job: Option<Job>,
    send: Option<SyncSender<Vec<u8>>>,
    receive: Receiver<Vec<u8>>,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl StdioPeer {
    /// The caller must pin the approved executable and its fixed argv before launch.
    pub fn start(mut command: Command) -> io::Result<Self> {
        command
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // Winsock provider initialization requires the Windows system directory.
        #[cfg(windows)]
        command.env(
            "SystemRoot",
            std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?,
        );
        let mut job = Job::spawn(command)?;
        let input = job.take_stdin()?;
        let output = job.take_stdout()?;
        #[cfg(unix)]
        let closing = Arc::new(AtomicBool::new(false));
        #[cfg(unix)]
        let (input, output) = {
            let stop = Arc::clone(&closing);
            let stopped = move || stop.load(Ordering::Relaxed);
            (
                crate::posix::Pipe::new(input, stopped.clone())?,
                crate::posix::Pipe::new(output, stopped)?,
            )
        };
        let mut input = input;
        let mut output = BufReader::new(output);
        let (send, requests) = mpsc::sync_channel::<Vec<u8>>(1);
        let (responses, receive) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("flint-stdio".into())
            .spawn(move || {
                for request in requests {
                    if !request.is_empty() {
                        input.write_all(&request)?;
                        input.flush()?;
                    }
                    let mut line = Vec::new();
                    (&mut output)
                        .take(MAX_LINE + 1)
                        .read_until(b'\n', &mut line)?;
                    if line.len() as u64 > MAX_LINE || line.last() != Some(&b'\n') {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    responses
                        .try_send(line)
                        .map_err(|_| io::ErrorKind::BrokenPipe)?;
                }
                Ok(())
            })?;
        Ok(Self {
            #[cfg(unix)]
            closing,
            job: Some(job),
            send: Some(send),
            receive,
            worker: Some(worker),
        })
    }

    /// An empty request asks for another line, e.g. after an MCP notification.
    pub fn exchange(
        &mut self,
        request: Vec<u8>,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Vec<u8>> {
        if request.len() > 65536 || cancelled() || Instant::now() >= deadline {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.send
            .as_ref()
            .ok_or(io::ErrorKind::BrokenPipe)?
            .try_send(request)
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if cancelled() || remaining.is_zero() {
                // An abandoned response must never satisfy another request.
                self.close()?;
                return Err(io::ErrorKind::TimedOut.into());
            }
            match self
                .receive
                .recv_timeout(remaining.min(Duration::from_millis(10)))
            {
                Ok(line) => return Ok(line),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
            }
        }
    }

    pub fn close(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        self.closing.store(true, Ordering::Relaxed);
        let Some(mut job) = self.job.take() else {
            return Ok(());
        };
        // Keep the idle worker (and stdin) alive through group termination.
        // Otherwise EOF can race the first signal as the leader exits on Darwin.
        let stopped = job.stop(Duration::from_secs(2));
        self.send.take();
        drop(job);
        if let Some(worker) = self.worker.take() {
            match worker
                .join()
                .map_err(|_| io::Error::other("stdio worker panicked"))?
            {
                // A killed job closes the two handles under any in-flight exchange.
                Err(e)
                    if !matches!(
                        e.kind(),
                        io::ErrorKind::BrokenPipe | io::ErrorKind::InvalidData
                    ) =>
                {
                    return Err(e);
                }
                _ => {}
            }
        }
        stopped
    }
}

impl Drop for StdioPeer {
    fn drop(&mut self) {
        if self.close().is_err() {
            eprintln!("stdio process cleanup failed");
        }
    }
}

#[cfg(all(unix, test))]
mod tests {
    use super::*;

    #[test]
    fn incomplete_line_times_out_and_closes_the_group() -> io::Result<()> {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "printf 'ready\\npartial'; sleep 20 & wait"]);
        let mut peer = StdioPeer::start(cmd)?;
        let until = Instant::now() + Duration::from_secs(3);
        assert_eq!(peer.exchange(Vec::new(), until, &|| false)?, b"ready\n");
        let end = Instant::now() + Duration::from_millis(50);
        assert_eq!(
            peer.exchange(Vec::new(), end, &|| false)
                .expect_err("partial line")
                .kind(),
            io::ErrorKind::TimedOut
        );
        assert!(Instant::now() < until);
        assert_eq!(
            peer.exchange(Vec::new(), until, &|| false)
                .expect_err("closed peer")
                .kind(),
            io::ErrorKind::BrokenPipe
        );
        peer.close()
    }
}
