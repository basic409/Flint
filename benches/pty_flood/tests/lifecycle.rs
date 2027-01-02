#![cfg(any(windows, unix))]

use std::{io, process::Command};

fn run(mode: &str) -> io::Result<String> {
    let result = Command::new(env!("CARGO_BIN_EXE_pty_flood"))
        .arg(mode)
        .output()?;
    assert!(result.status.success(), "{mode}: {result:?}");
    Ok(String::from_utf8_lossy(&result.stdout).into_owned())
}

#[test]
fn observer_detach_keeps_real_console_alive_and_terminal_text_cannot_report_success()
-> io::Result<()> {
    assert!(run("probe")?.contains("exit=Exited(7)"));
    Ok(())
}

#[test]
fn cancel_stops_the_whole_job() -> io::Result<()> {
    let output = run("cancel")?;
    assert!(output.contains("exit=Cancelled"));
    assert!(output.contains("descendant-pid="));
    Ok(())
}

#[test]
fn deadline_stops_the_whole_job() -> io::Result<()> {
    let output = run("timeout")?;
    assert!(output.contains("exit=TimedOut"));
    assert!(output.contains("descendant-pid="));
    Ok(())
}

#[test]
fn unknown_commands_and_extra_arguments_are_rejected() -> io::Result<()> {
    for args in [
        vec!["unknown"],
        vec!["probe", "unexpected"],
        vec!["emit-pty"], // a pipe must not qualify as the measured terminal
        vec!["check", "--min-lines-per-sec", "0"],
        vec!["check", "--json", "--markdown"],
        vec!["check", "--json", "--json"],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_pty_flood"))
            .args(args)
            .output()?;
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
    }
    Ok(())
}

#[test]
fn producer_emits_exactly_the_declared_ansi_rows() -> io::Result<()> {
    let result = Command::new(env!("CARGO_BIN_EXE_pty_flood"))
        .arg("emit")
        .output()?;
    assert!(result.status.success());
    let text = std::str::from_utf8(&result.stdout).map_err(io::Error::other)?;
    let mut rows = text.lines();
    for n in 0..100_000 {
        let row = rows.next().expect("missing ANSI row");
        let label = if n == 99_999 { "end" } else { "row" };
        assert_eq!(
            row,
            format!(
                "\x1b[3{}m{label}-{n:06} Flint ANSI 0123456789abcdefghijklmnopqrstuvwxyz 中文日志 0123456789abcdefghijklmnopqrstuvwxyz\x1b[0m",
                n % 8
            )
        );
    }
    assert!(rows.next().is_none() && text.ends_with('\n'));
    Ok(())
}

#[test]
fn flood_reports_validated_metrics_even_when_below_the_requested_rate() -> io::Result<()> {
    let result = Command::new(env!("CARGO_BIN_EXE_pty_flood"))
        .args(["check", "--min-lines-per-sec", "1000000000", "--markdown"])
        .output()?;
    assert_eq!(
        result.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let table = String::from_utf8_lossy(&result.stdout);
    assert!(table.contains("33 ms") && table.contains("| 100000 |") && table.contains("| FAIL |"));
    let counts = table
        .trim_end()
        .lines()
        .last()
        .ok_or_else(|| io::Error::other("missing summary"))?;
    let numbers: Vec<_> = counts
        .split('|')
        .filter_map(|s| s.trim().parse::<u64>().ok())
        .collect();
    assert_eq!(numbers.len(), 6);
    assert_eq!(numbers[1], 5_000_000);
    assert_eq!(numbers[0], numbers[1] + numbers[2]);
    assert!(numbers[2] > 0 && numbers[4] > 1);
    Ok(())
}
