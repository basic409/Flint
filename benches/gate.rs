//! Common CLI contract for the two standalone performance checks.
use std::{ffi::OsString, io, process::ExitCode};

pub struct Options {
    pub markdown: bool,
    pub limit: u64,
}

impl Options {
    pub fn parse(args: &[OsString], flag: &str, default: u64) -> io::Result<Self> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("expected [--markdown] [{flag} POSITIVE_INTEGER]"),
            )
        };
        let mut markdown = false;
        let mut limit = None;
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if arg == "--markdown" && !markdown {
                markdown = true;
            } else if arg == flag && limit.is_none() {
                let value = args.next().and_then(|v| v.to_str()).ok_or_else(invalid)?;
                limit = Some(
                    value
                        .parse::<u64>()
                        .ok()
                        .filter(|&n| n > 0)
                        .ok_or_else(invalid)?,
                );
            } else {
                return Err(invalid());
            }
        }
        Ok(Self {
            markdown,
            limit: limit.unwrap_or(default),
        })
    }
}

/// Exit 1 is reserved for invalid input, runtime errors and broken invariants.
pub fn verdict(passed: bool) -> (&'static str, ExitCode) {
    if passed {
        ("PASS", ExitCode::SUCCESS)
    } else {
        ("FAIL", ExitCode::from(2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_reject_ambiguous_or_disabled_limits() -> io::Result<()> {
        let parse = |s: &str| {
            let args = s.split_whitespace().map(OsString::from).collect::<Vec<_>>();
            Options::parse(&args, "--limit", 3)
        };
        assert_eq!(parse("")?.limit, 3);
        assert_eq!(parse("--markdown --limit 7")?.limit, 7);
        assert!(parse("--limit 7 --markdown")?.markdown);
        for invalid in [
            "--limit",
            "--limit 0",
            "--limit -1",
            "--limit NaN",
            "--limit 1 --limit 2",
            "--markdown --markdown",
            "--unknown",
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
        Ok(())
    }
}
