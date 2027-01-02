//! Display-only terminal transport and a separate headless answer channel.
//! Terminal offsets are not journal cursors.
//! No PTY bytes (including apparent approval prompts) are control messages.

use std::{
    collections::VecDeque,
    io,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub mod ask;
pub mod codex;
pub mod process_group;
pub mod sandbox;
pub use process_group::SandboxCapability;
pub use sandbox::{SandboxConfig, SandboxMode, SandboxPlan};

#[cfg(unix)]
mod posix;
#[cfg(unix)]
pub mod unix_fs;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use posix::keyring_io;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{ReviewConsoleReport, review_console, review_console_report};

#[cfg(any(unix, windows))]
mod process;
#[cfg(any(unix, windows))]
pub use process::{Exit, relay, stream};
mod stdio;
pub use stdio::{StdioPeer, run_hook};

#[cfg(test)]
mod tests;

/// Decimal MB, as specified by SPEC §15. No subscriber has a pending queue.
pub const RETAINED_BYTES: usize = 5_000_000;
pub const FRAME_INTERVAL: Duration = Duration::from_millis(33);
pub const FRAME_BYTES: usize = 64 * 1024;

/// A single producer, owned by the task, and a detachable view of its output.
pub fn terminal() -> (Capture, Terminal) {
    let ring = Arc::new(Mutex::new(Ring::default()));
    (Capture(Arc::clone(&ring)), Terminal(ring))
}

pub struct Capture(Arc<Mutex<Ring>>);

#[derive(Clone)]
pub struct Terminal(Arc<Mutex<Ring>>);

#[derive(Default)]
struct Ring {
    bytes: VecDeque<u8>,
    end: u64,
    published: Option<(Instant, u64)>,
    partial_line: bool,
}

impl Capture {
    /// Append one complete, already sanitized line from a headless adapter.
    /// Stdout and stderr can finish a line concurrently.
    pub fn line(&self, text: &str) -> io::Result<()> {
        if text.len() > 4096 || text.contains(['\n', '\r']) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid display line",
            ));
        }
        self.push(format!("{text}\n").as_bytes())
    }

    fn push(&self, bytes: &[u8]) -> io::Result<()> {
        let mut ring = self
            .0
            .lock()
            .map_err(|_| io::Error::other("PTY capture failed"))?;
        let end = ring
            .end
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| io::Error::other("PTY offset exhausted"))?;
        let tail = &bytes[bytes.len().saturating_sub(RETAINED_BYTES)..];
        let discard = (ring.bytes.len() + tail.len()).saturating_sub(RETAINED_BYTES);
        if bytes.len() > tail.len() {
            ring.partial_line = bytes[bytes.len() - tail.len() - 1] != b'\n';
        } else if discard > 0 {
            ring.partial_line = ring.bytes[discard - 1] != b'\n';
        }
        ring.bytes.drain(..discard);
        let len = ring.bytes.len();
        if ring.bytes.capacity() < len + tail.len() {
            let target = (len + tail.len()).next_power_of_two().min(RETAINED_BYTES);
            ring.bytes
                .try_reserve_exact(target - len)
                .map_err(io::Error::other)?;
        }
        ring.bytes.extend(tail);
        ring.end = end;
        Ok(())
    }
}

/// A bounded slice of the original VT byte stream. Decode UTF-8 and ANSI
/// incrementally, resetting both decoders when a gap is reported.
pub struct Frame {
    /// High-water mark captured under the same lock as the frame.
    pub published: u64,
    pub dropped: u64,
    pub bytes: Vec<u8>,
    pub next: u64,
}

impl Frame {
    pub fn marker(&self) -> Option<&'static str> {
        (self.dropped != 0).then_some("… 终端输出已截断 …")
    }
}

pub struct Reader {
    terminal: Terminal,
    after: u64,
    last: Option<Instant>,
    published: u64,
}

impl Terminal {
    /// Stateless IPC read for a line-only capture. Publish a common high-water
    /// mark for all clients, so reconnects cannot accelerate the live feed.
    pub fn lines(&self, after: u64) -> io::Result<Frame> {
        self.read_lines(after, false)
    }

    /// The task owner has joined both pipes. No more live output can arrive.
    pub fn final_lines(&self, after: u64) -> io::Result<Frame> {
        self.read_lines(after, true)
    }

    fn read_lines(&self, after: u64, finished: bool) -> io::Result<Frame> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid terminal cursor");
        let mut ring = self
            .0
            .lock()
            .map_err(|_| io::Error::other("PTY capture failed"))?;
        if after > ring.end {
            return Err(invalid());
        }
        let now = Instant::now();
        let head = match ring.published {
            Some((at, head)) if !finished && now.duration_since(at) < FRAME_INTERVAL => head,
            _ => {
                ring.published = Some((now, ring.end));
                ring.end
            }
        };
        let first = ring.end - ring.bytes.len() as u64;
        if head <= after.max(first) {
            return Ok(Frame {
                published: head,
                dropped: 0,
                bytes: Vec::new(),
                next: after,
            });
        }
        let mut start = after.saturating_sub(first) as usize;
        if start == 0 && ring.partial_line {
            // Never disclose a suffix of a line cut by eviction.
            start = ring
                .bytes
                .iter()
                .take(4097)
                .position(|&b| b == b'\n')
                .ok_or_else(invalid)?
                + 1;
        } else if start > 0 && ring.bytes[start - 1] != b'\n' {
            return Err(invalid());
        }
        let limit = (start + 16 * 1024).min((head - first) as usize);
        // Bound the UI's per-page line splitting even for newline-only output.
        let end = (start..limit)
            .filter(|&i| ring.bytes[i] == b'\n')
            .take(512)
            .last()
            .map_or(start, |i| i + 1);
        let bytes = ring.bytes.range(start..end).copied().collect();
        Ok(Frame {
            published: head,
            dropped: first + start as u64 - after,
            bytes,
            next: first + end as u64,
        })
    }

    /// End offset, including overwritten bytes. Stable after the owner returns.
    pub fn end(&self) -> io::Result<u64> {
        self.0
            .lock()
            .map(|r| r.end)
            .map_err(|_| io::Error::other("PTY capture failed"))
    }

    /// Resume from the last consumed byte. A late reader learns exactly how
    /// much it missed in its next frame. Never silently accept a future cursor.
    pub fn subscribe(&self, after: u64) -> io::Result<Reader> {
        if after > self.end()? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "future PTY offset",
            ));
        }
        Ok(Reader {
            terminal: self.clone(),
            after,
            last: None,
            published: after,
        })
    }
}

impl Reader {
    /// Poll on demand. A slow or absent view never blocks the output pump.
    pub fn poll(&mut self) -> io::Result<Option<Frame>> {
        self.poll_at(Instant::now())
    }

    fn poll_at(&mut self, now: Instant) -> io::Result<Option<Frame>> {
        if self
            .last
            .is_some_and(|t| now.duration_since(t) < FRAME_INTERVAL)
        {
            return Ok(None);
        }
        let ring = self
            .terminal
            .0
            .lock()
            .map_err(|_| io::Error::other("PTY capture failed"))?;
        if self.after == ring.end {
            return Ok(None);
        }
        self.last = Some(now);
        self.published = ring.end;
        Ok(ring.read_frame(&mut self.after, self.published))
    }

    /// Page through the last publication without exposing newer live writes.
    pub fn drain_published(&mut self) -> io::Result<Option<Frame>> {
        let ring = self
            .terminal
            .0
            .lock()
            .map_err(|_| io::Error::other("PTY capture failed"))?;
        Ok(ring.read_frame(&mut self.after, self.published))
    }
}

impl Ring {
    fn read_frame(&self, after: &mut u64, published: u64) -> Option<Frame> {
        let first = self.end - self.bytes.len() as u64;
        if published <= first.max(*after) {
            return None;
        }
        let dropped = first.saturating_sub(*after);
        let start = after.saturating_sub(first) as usize;
        let end = (start + FRAME_BYTES).min((published - first) as usize);
        let bytes = self.bytes.range(start..end).copied().collect();
        *after = first + end as u64;
        Some(Frame {
            published,
            dropped,
            bytes,
            next: *after,
        })
    }
}
