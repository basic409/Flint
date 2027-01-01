//! Local sandbox capabilities and ownership of Unix process groups.
use serde::{Deserialize, Serialize};

// Never search the project directory or a caller-supplied PATH.
pub(crate) const BWRAP: &str = "/usr/bin/bwrap";

/// A snapshot for planning. A version check cannot establish that the kernel
/// will permit a particular namespace or mount.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxCapability {
    pub os: String,
    pub bwrap_available: bool,
    pub bwrap_version: Option<String>,
    pub has_lib64: bool,
}

impl SandboxCapability {
    pub fn probe() -> Self {
        #[cfg(target_os = "linux")]
        let (version, has_lib64) = (bwrap_version(), std::path::Path::new("/lib64").is_dir());
        #[cfg(not(target_os = "linux"))]
        let (version, has_lib64) = (None, false);
        Self {
            os: std::env::consts::OS.to_owned(),
            bwrap_available: version.is_some(),
            bwrap_version: version,
            has_lib64,
        }
    }
}

#[cfg(target_os = "linux")]
fn bwrap_version() -> Option<String> {
    use std::{
        process::Command,
        time::{Duration, Instant},
    };

    let mut command = Command::new(BWRAP);
    command.arg("--version").env_clear();
    let deadline = Instant::now() + Duration::from_secs(1);
    let output = crate::posix::piped(command, &[], deadline).ok()?;
    let version = std::str::from_utf8(&output).ok()?.trim();
    (!version.is_empty() && !version.chars().any(char::is_control)).then(|| version.to_owned())
}

#[cfg(unix)]
pub(crate) use unix::Group;

#[cfg(unix)]
mod unix {
    use nix::{
        errno::Errno,
        libc,
        sys::signal::{Signal, killpg},
        unistd::Pid,
    };
    use std::{io, thread, time::Duration};

    /// Only the owner may wait on this child. Keep the leader waitable until
    /// the last signal, even if it exits while descendants still hold pipes.
    pub(crate) struct Group(Option<Pid>);

    impl Group {
        pub(crate) fn new(id: u32) -> io::Result<Self> {
            let pid = i32::try_from(id).map_err(|_| io::ErrorKind::InvalidInput)?;
            if pid <= 1 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            Ok(Self(Some(Pid::from_raw(pid))))
        }

        pub(crate) fn exited(&mut self) -> io::Result<bool> {
            let Some(pid) = self.0 else {
                return Ok(true);
            };
            loop {
                match waitable(pid) {
                    Err(Errno::EINTR) => continue,
                    Err(Errno::ECHILD) => {
                        self.0 = None;
                        return Err(Errno::ECHILD.into());
                    }
                    result => return result.map_err(Into::into),
                }
            }
        }

        pub(crate) fn terminate(&mut self) -> io::Result<()> {
            let Some(pid) = self.0 else {
                return Ok(());
            };
            // Also check ownership on cancellation, before the first poll.
            self.exited()?;
            match killpg(pid, Signal::SIGTERM) {
                Ok(()) => thread::sleep(Duration::from_millis(50)),
                Err(Errno::ESRCH) => (),
                Err(error) => return Err(error.into()),
            }
            match killpg(pid, Signal::SIGKILL) {
                Ok(()) | Err(Errno::ESRCH) => {
                    self.0 = None;
                    Ok(())
                }
                Err(error) => Err(error.into()),
            }
        }

        pub(crate) fn armed(&self) -> bool {
            self.0.is_some()
        }
    }

    // The portable Child::try_wait reaps immediately. Use the same POSIX
    // WNOWAIT operation on Linux and macOS, where nix's waitid API differs.
    #[allow(unsafe_code)]
    fn waitable(pid: Pid) -> nix::Result<bool> {
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        // SAFETY: waitid writes one aligned siginfo_t and retains no pointers.
        // POSIX leaves si_signo zero when WNOHANG finds no exit to report.
        unsafe {
            Errno::result(libc::waitid(
                libc::P_PID,
                pid.as_raw() as libc::id_t,
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            ))?;
            Ok((*info.as_ptr()).si_signo != 0)
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::Group;
    use crate::{posix::Pipe, process::Job};
    use std::{
        io::{self, Read},
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn rejects_special_signal_targets() {
        for id in [0, 1, u32::MAX] {
            assert!(Group::new(id).is_err());
        }
    }

    // Each script writes one byte once the descendant has inherited stdout.
    // A bounded read of EOF checks cleanup without relying on orphan reaping
    // by the system's init process.
    fn ready(script: &'static str) -> io::Result<(Job, impl Read)> {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]).stdout(Stdio::piped());
        let mut job = Job::spawn(command)?;
        let end = Instant::now() + Duration::from_secs(3);
        let mut output = Pipe::new(job.take_stdout()?, move || Instant::now() >= end)?;
        let mut byte = [0];
        output.read_exact(&mut byte)?;
        assert_eq!(byte, [b'x']);
        Ok((job, output))
    }

    #[test]
    fn normal_exit_preserves_status_and_closes_descendant_pipe() -> io::Result<()> {
        let (mut job, mut output) = ready("trap '' TERM; sleep 10 & printf x; exit 23")?;
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(status) = job.try_wait()? {
                assert_eq!(status.code(), Some(23));
                break;
            }
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(output.read(&mut [0])?, 0);
        Ok(())
    }

    #[test]
    fn stop_escalates_for_a_group_ignoring_term() -> io::Result<()> {
        let (mut job, mut output) = ready("trap '' TERM; sleep 10 & printf x; wait")?;
        let start = Instant::now();
        job.stop(Duration::from_secs(2))?;
        assert!(start.elapsed() >= Duration::from_millis(50));
        assert_eq!(output.read(&mut [0])?, 0);
        Ok(())
    }

    #[test]
    fn dropping_owner_during_setup_also_closes_descendant_pipe() -> io::Result<()> {
        let (job, mut output) = ready("sleep 10 & printf x; wait")?;
        drop(job);
        assert_eq!(output.read(&mut [0])?, 0);
        Ok(())
    }
}
