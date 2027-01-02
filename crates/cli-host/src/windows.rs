//! Start the relay suspended under a Job Object so that even its first
//! descendant is accounted for before it runs.
use super::process::{ProcessHost, copy_chunks};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use process_wrap::std::{CommandWrap, CreationFlags, JobObject, KillOnDrop};
use std::{
    env,
    io::{self, Write},
    process::Command,
    thread,
    time::SystemTime,
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub(super) struct ConPty;

impl ProcessHost for ConPty {
    fn own(command: Command) -> CommandWrap {
        let mut wrapped = CommandWrap::from(command);
        wrapped
            .wrap(CreationFlags(CREATE_NO_WINDOW))
            .wrap(JobObject)
            .wrap(KillOnDrop);
        wrapped
    }

    fn console(verb: &'static str) -> io::Result<u32> {
        let mut cmd = self_command()?;
        cmd.arg(verb);
        Ok(console(cmd, io::stdout())?.exit_code)
    }
}

/// Optional adapter-side relay. The daemon has already launched this reviewed
/// image suspended into its kill-on-close job and holds the image and checkout
/// locks. Run only that same image with a fixed verb and the sole approved
/// argument. Its entire console is diagnostic stderr, never the answer pipe.
pub fn review_console() -> io::Result<u32> {
    Ok(review_console_report()?.exit_code)
}

/// Observations from the relay, independent of any terminal text or client.
pub struct ReviewConsoleReport {
    pub exit_code: u32,
    pub child_pid: Option<u32>,
    pub vt_bytes: u64,
    /// UTC clock sample on the reader thread immediately after raw EOF.
    pub eof: SystemTime,
}

/// Run the same fixed review command, also returning the raw drain boundary.
pub fn review_console_report() -> io::Result<ReviewConsoleReport> {
    let mut args = env::args_os().skip(1);
    let Some(root) = args.next().map(std::path::PathBuf::from) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    if args.next().is_some() || !root.is_absolute() || !root.join(".git").is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut cmd = self_command()?;
    cmd.arg("--flint-review-console");
    cmd.arg(root);
    console(cmd, io::stderr())
}

fn self_command() -> io::Result<CommandBuilder> {
    let image = env::current_exe()?;
    let mut cmd = CommandBuilder::new(&image);
    cmd.env_clear();
    cmd.env("TERM", "xterm-256color");
    cmd.cwd(
        image
            .parent()
            .ok_or_else(|| io::Error::other("missing image path"))?,
    );
    Ok(cmd)
}

fn console(
    cmd: CommandBuilder,
    mut output: impl Write + Send + 'static,
) -> io::Result<ReviewConsoleReport> {
    let failed = |_| io::Error::other("ConPTY unavailable");
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 32,
            cols: 160,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(failed)?;
    let mut reader = pair.master.try_clone_reader().map_err(failed)?;
    // portable-pty requests the inherited cursor on Windows. Answer just
    // that initial handshake. Never forward text or expose writable stdin.
    let mut input = pair.master.take_writer().map_err(failed)?;
    input.write_all(b"\x1b[1;1R")?;
    let drain = thread::Builder::new()
        .name("flint-conpty-output".into())
        .spawn(move || -> io::Result<_> {
            let mut bytes = 0_u64;
            copy_chunks(&mut reader, |data| {
                output.write_all(data)?;
                bytes += data.len() as u64;
                output.flush()
            })?;
            Ok((bytes, SystemTime::now()))
        })?;
    let child = pair.slave.spawn_command(cmd).map_err(failed);
    drop(pair.slave);
    let status = child.and_then(|mut child| {
        let pid = child.process_id();
        child.wait().map(|status| (status, pid))
    });
    // ClosePseudoConsole may flush trailing output synchronously. Keep the
    // reader draining on a different thread until the console closes its end.
    drop(pair.master);
    drop(input);
    let (vt_bytes, eof) = drain
        .join()
        .map_err(|_| io::Error::other("ConPTY reader panicked"))??;
    let (status, child_pid) = status?;
    Ok(ReviewConsoleReport {
        exit_code: status.exit_code(),
        child_pid,
        vt_bytes,
        eof,
    })
}
