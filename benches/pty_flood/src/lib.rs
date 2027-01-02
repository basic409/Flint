//! Fixed ANSI workload shared by the standalone probe and the isolated
//! worktree review adapter. Neither the prompt nor the client sets its size.
use std::io::{self, Write};

pub mod timing;

pub const LINES: usize = 100_000;
pub const BODY: &str = " Flint ANSI 0123456789abcdefghijklmnopqrstuvwxyz 中文日志 0123456789abcdefghijklmnopqrstuvwxyz";

/// Report the midpoint after flushing the first half. Never wait for a reader.
pub fn emit(halfway: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    let mut write_rows = |rows: std::ops::Range<usize>| {
        for n in rows {
            let label = if n + 1 == LINES { "end" } else { "row" };
            writeln!(out, "\x1b[3{}m{label}-{n:06}{BODY}\x1b[0m", n % 8)?;
        }
        out.flush()
    };
    write_rows(0..LINES / 2)?;
    halfway()?;
    write_rows(LINES / 2..LINES)
}
