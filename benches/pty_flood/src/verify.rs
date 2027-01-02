use flint_cli_host::Terminal;
use pty_flood::{BODY, LINES};
use std::io;

// This independent observer snapshots the stream before eviction. The live
// reader keeps its own cursor and 33 ms throttle. Bound the scratch space
// even if a broken producer never stops writing.
const MAX_CAPTURE: usize = 20_000_000;

pub fn record(view: &Terminal, bytes: &mut Vec<u8>) -> io::Result<()> {
    let mut snapshot = view.subscribe(bytes.len() as u64)?;
    let mut page = snapshot.poll()?;
    while let Some(frame) = page {
        if frame.dropped != 0
            || frame.bytes.is_empty()
            || frame.next != (bytes.len() + frame.bytes.len()) as u64
            || frame.next > MAX_CAPTURE as u64
        {
            return Err(io::Error::other("incomplete or oversized PTY recording"));
        }
        bytes.extend_from_slice(&frame.bytes);
        page = snapshot.drain_published()?;
    }
    Ok(())
}

// ConPTY can insert CSI sequences even inside a row, move a color change
// before the previous newline, and prefix an OSC title. Never print VT data.
pub fn rows(bytes: &[u8]) -> io::Result<()> {
    check_rows(bytes, LINES)
}

fn check_rows(bytes: &[u8], expected: usize) -> io::Result<()> {
    let mut input = bytes.iter().copied();
    let mut line = Vec::with_capacity(128);
    let mut count = 0;
    let mut foreground = None;
    let invalid = || io::Error::other("unexpected PTY control sequence");
    while let Some(byte) = input.next() {
        match byte {
            0x1b => match input.next() {
                Some(b'[') => {
                    let start = bytes.len() - input.len();
                    let end = input
                        .find(|c| (0x40..=0x7e).contains(c))
                        .ok_or_else(invalid)?;
                    if end == b'm' {
                        let params = &bytes[start..bytes.len() - input.len() - 1];
                        for param in params.split(|&b| b == b';') {
                            match param {
                                [b'3', n @ b'0'..=b'7'] => foreground = Some(n - b'0'),
                                [] | [b'0'] | [b'3', b'9'] => foreground = None,
                                _ => {}
                            }
                        }
                    }
                }
                Some(b']') => {
                    let end = input.find(|&c| matches!(c, 7 | 0x1b)).ok_or_else(invalid)?;
                    if end == 0x1b && input.next() != Some(b'\\') {
                        return Err(invalid());
                    }
                }
                _ => return Err(invalid()),
            },
            b'\r' => {}
            b'\n' => {
                let label = if count + 1 == expected { "end" } else { "row" };
                if line != format!("{label}-{count:06}{BODY}").as_bytes() {
                    return Err(io::Error::other(format!("invalid PTY row {count}")));
                }
                count += 1;
                line.clear();
            }
            _ if line.is_empty() && foreground != Some((count % 8) as u8) => {
                return Err(io::Error::other(format!(
                    "incorrect color for PTY row {count}"
                )));
            }
            _ => line.push(byte),
        }
    }
    if count != expected || !line.is_empty() {
        return Err(io::Error::other("incorrect number of ANSI rows"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_the_whole_stream_across_terminal_control_sequences() -> io::Result<()> {
        let text =
            format!("\x1b]0;title\x07\x1b[30mrow-000000{BODY}\x1b[31m\r\nend-000\x1b[m001{BODY}\n");
        check_rows(text.as_bytes(), 2)?;
        for broken in [
            text.replace("000000", "000001"),
            text.replacen(BODY, "", 1),
            text.replace("\x1b[30m", ""),
            text.replace("\x1b[31m", "\x1b[30m\x1b[30m"),
            text.replace("end-", "row-"),
            text.trim_end().to_owned(),
            format!("{text}extra"),
        ] {
            assert!(check_rows(broken.as_bytes(), 2).is_err());
        }
        Ok(())
    }
}
