use crate::{flood, gate};
use flint_cli_host::{Exit, relay, terminal};
use pty_flood::emit;
use std::{
    env,
    io::{self, IsTerminal, Write},
    process::{self, Command, ExitCode},
    thread,
    time::{Duration, Instant},
};

const PROBE: &str = "Flint-PTY-中文";

pub fn main() -> io::Result<ExitCode> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if let [cmd, options @ ..] = args.as_slice()
        && cmd == "check"
    {
        let (options, json) = match options {
            [flag, rest @ ..] | [rest @ .., flag] if flag == "--json" => (rest, true),
            _ => (options, false),
        };
        let options = gate::Options::parse(options, "--min-lines-per-sec", 10_000)?;
        if json && options.markdown {
            return Err(io::Error::other("choose either --json or --markdown"));
        }
        return flood::check(options, json);
    }
    let [arg] = args.as_slice() else {
        return Err(io::Error::other("expected one workload"));
    };
    match arg.to_str() {
        Some("emit") => emit(|| Ok(())),
        Some("probe") => run("relay-probe", Exit::Exited(7)),
        Some("cancel") => run("relay-hold", Exit::Cancelled),
        Some("timeout") => run("relay-hold", Exit::TimedOut),
        Some("relay-flood") => relay("emit-pty"),
        Some("emit-pty") => {
            check_console()?;
            emit(|| Ok(()))
        }
        Some("relay-probe") => relay("probe-child"),
        Some("relay-hold") => relay("hold-child"),
        Some("probe-child") => {
            check_console()?;
            println!("\x1b[32m{PROBE}\x1b[0m");
            // Untrusted display text must not be interpreted as a result.
            println!(r#"{{"type":"TaskStateChanged","state":"Completed"}}"#);
            thread::sleep(Duration::from_millis(150));
            println!("probe-tail");
            io::stdout().flush()?;
            process::exit(7);
        }
        Some("hold-child") => {
            check_console()?;
            println!("leader-pid={}", process::id());
            let status = Command::new(env::current_exe()?)
                .arg("descendant")
                .status()?;
            Err(io::Error::other(format!(
                "descendant unexpectedly ended {status}"
            )))
        }
        Some("descendant") => {
            check_console()?;
            println!("descendant-pid={};ready", process::id());
            thread::sleep(Duration::from_secs(30));
            Ok(())
        }
        _ => Err(io::Error::other(
            "expected emit, check, probe, cancel or timeout",
        )),
    }?;
    Ok(ExitCode::SUCCESS)
}

fn check_console() -> io::Result<()> {
    if !io::stdout().is_terminal() || env::var("TERM").as_deref() != Ok("xterm-256color") {
        return Err(io::Error::other("expected a PTY child"));
    }
    Ok(())
}

fn run(verb: &'static str, expected: Exit) -> io::Result<()> {
    let (capture, view) = terminal();
    let start = Instant::now();
    let timeout = match expected {
        Exit::TimedOut => Duration::from_secs(2),
        _ => Duration::from_secs(10),
    };
    let mut reader = Some(view.subscribe(0)?);
    let mut seen = Vec::new();
    let mut ready = false;
    let mut live = flood::Live::default();
    let mut failure = None;
    let outcome = capture.run(verb, start + timeout, || {
        let Some(observer) = reader.as_mut() else {
            return false;
        };
        match live.poll(observer) {
            Ok(Some(frame)) => {
                if frame.marker().is_some() {
                    seen.clear();
                }
                if seen.len() + frame.bytes.len() > 128 * 1024 {
                    seen.drain(..seen.len() - 4096);
                }
                seen.extend(frame.bytes);
                if expected == Exit::Exited(7)
                    && seen.windows(PROBE.len()).any(|w| w == PROBE.as_bytes())
                {
                    // Drop the sole observer before the last line. The job must
                    // keep running even with no clients and a nonzero exit.
                    reader = None;
                }
                if matches!(expected, Exit::Cancelled | Exit::TimedOut) {
                    ready = seen.windows(6).any(|w| w == b";ready");
                }
            }
            Ok(None) => {}
            Err(e) => failure = Some(e),
        }
        failure.is_some() || (ready && expected == Exit::Cancelled)
    })?;
    if let Some(error) = failure {
        return Err(error);
    }
    let end = view.end()?;
    let flood::Live {
        frames,
        skipped,
        offset,
        ..
    } = live;
    println!(
        "exit={outcome:?} ms={} bytes={end} frames={frames} skipped={skipped}",
        start.elapsed().as_millis()
    );
    if expected != outcome {
        return Err(io::Error::other("wrong terminal outcome"));
    }
    // Resume the probe at its last acknowledged position.
    match expected {
        Exit::Exited(_) => {
            if reader.is_some() || offset >= end {
                return Err(io::Error::other("no output after disconnect"));
            }
            if let Some(frame) = view.subscribe(offset)?.poll()? {
                seen.extend(frame.bytes);
            }
            let text = String::from_utf8_lossy(&seen);
            if !text.contains(PROBE)
                || !text.contains("Completed")
                || !text.contains("probe-tail")
                || !text.contains('\x1b')
            {
                return Err(io::Error::other("missing UTF-8, ANSI or trailing output"));
            }
        }
        Exit::Cancelled | Exit::TimedOut => {
            if !ready {
                return Err(io::Error::other("subtree never reported ready"));
            }
            let text = String::from_utf8_lossy(&seen);
            for prefix in ["leader-pid=", "descendant-pid="] {
                let digits = text
                    .split_once(prefix)
                    .and_then(|(_, tail)| tail.split(|c: char| !c.is_ascii_digit()).next())
                    .ok_or_else(|| io::Error::other("missing process id"))?;
                let pid = digits
                    .parse::<u32>()
                    .map_err(|_| io::Error::other("invalid process id"))?;
                println!("{prefix}{pid}");
            }
        }
    }
    Ok(())
}
