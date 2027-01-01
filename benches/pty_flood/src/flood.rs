use crate::gate;
use flint_cli_host::{Exit, FRAME_INTERVAL, Frame, RETAINED_BYTES, Reader, Terminal, terminal};
use pty_flood::{LINES, timing::MIN_BYTES};
use std::{
    io,
    process::ExitCode,
    time::{Duration, Instant},
};

const INTERVAL: Duration = Duration::from_millis(33);
const WINDOW: u64 = 5_000_000;

#[derive(Default)]
pub(super) struct Live {
    pub(super) frames: usize,
    previous: Option<Instant>,
    pub(super) offset: u64,
    pub(super) skipped: u64,
}

impl Live {
    pub(super) fn poll(&mut self, reader: &mut Reader) -> io::Result<Option<Frame>> {
        // Reader timestamps inside poll(), before taking the ring lock. Two
        // completion times can be closer than 33 ms even for valid frames.
        let before = Instant::now();
        let result = reader.poll()?;
        if let Some(frame) = &result {
            if self.previous.is_some_and(|t| t.elapsed() < INTERVAL) {
                return Err(io::Error::other("live PTY frames less than 33 ms apart"));
            }
            if frame.bytes.is_empty()
                || self.offset + frame.dropped + frame.bytes.len() as u64 != frame.next
                || frame.next > frame.published
            {
                return Err(io::Error::other("discontinuous live frames"));
            }
            self.previous = Some(before);
            self.frames += 1;
            self.skipped += frame.dropped;
            self.offset = frame.next;
        }
        Ok(result)
    }
}

// A fast run may span just one publication. Use the now-stable backlog to
// exercise both sides of the throttle without counting this wait as capture.
fn check_interval(view: &Terminal) -> io::Result<()> {
    let mut reader = view.subscribe(0)?;
    let mut probe = Live::default();
    probe.poll(&mut reader)?;
    probe.poll(&mut reader)?;
    std::thread::sleep(INTERVAL);
    let previous = probe.frames;
    probe.poll(&mut reader)?;
    if previous == 0 || probe.frames == previous {
        return Err(io::Error::other("no PTY frame after the 33 ms interval"));
    }
    Ok(())
}

// Reconnect from zero after EOF. Every retained byte, including the first
// page after eviction, must be accounted for exactly once.
fn backlog(view: &Terminal, end: u64) -> io::Result<(u64, usize)> {
    let mut reader = view.subscribe(0)?;
    let mut frame = reader
        .poll()?
        .ok_or_else(|| io::Error::other("no output"))?;
    let dropped = frame.dropped;
    if end < MIN_BYTES || frame.marker().is_none() || end.checked_sub(dropped) != Some(WINDOW) {
        return Err(io::Error::other("short flood or incorrect retained window"));
    }
    let mut next = dropped;
    let mut pages = 0;
    loop {
        if frame.published != end
            || (pages > 0 && frame.dropped != 0)
            || frame.bytes.is_empty()
            || next + frame.bytes.len() as u64 != frame.next
        {
            return Err(io::Error::other("discontinuous backlog"));
        }
        next = frame.next;
        pages += 1;
        let Some(more) = reader.drain_published()? else {
            break;
        };
        frame = more;
    }
    // The end marker can straddle two drain pages. Read an independent suffix.
    let tail = view
        .subscribe(end - 4096)?
        .poll()?
        .ok_or_else(|| io::Error::other("no tail"))?;
    let text = String::from_utf8_lossy(&tail.bytes);
    if next != end || tail.next != end || !text.contains("end-099999") || !text.contains("\x1b[") {
        return Err(io::Error::other("incomplete backlog or missing ANSI tail"));
    }
    Ok((dropped, pages))
}

pub fn check(options: gate::Options) -> io::Result<ExitCode> {
    if FRAME_INTERVAL != INTERVAL || RETAINED_BYTES as u64 != WINDOW || LINES != 100_000 {
        return Err(io::Error::other("unexpected flood parameters"));
    }
    let (capture, view) = terminal();
    let mut reader = view.subscribe(0)?;
    let mut live = Live::default();
    let mut failure = None;
    let start = Instant::now();
    let outcome = capture.run("relay-flood", start + Duration::from_secs(60), || {
        failure = live.poll(&mut reader).err();
        failure.is_some()
    })?;
    let elapsed = start.elapsed();
    if let Some(error) = failure {
        return Err(error);
    }
    if outcome != Exit::Exited(0) || live.frames == 0 {
        return Err(io::Error::other(format!(
            "expected live PTY output and exit 0, got {outcome:?}"
        )));
    }

    let end = view.end()?;
    check_interval(&view)?;
    let drain = Instant::now();
    let (dropped, pages) = backlog(&view, end)?;
    let drain_us = drain.elapsed().as_micros();
    let ms = elapsed.as_secs_f64() * 1000.0;
    let rate = LINES as f64 / elapsed.as_secs_f64();
    let mb_s = end as f64 / 1e6 / elapsed.as_secs_f64();
    let limit = options.limit;
    let (status, code) = gate::verdict(rate >= limit as f64);
    let Live {
        frames, skipped, ..
    } = live;
    if options.markdown {
        println!("### PTY flood · 33 ms coalescing\n");
        println!("| Lines | Capture ms | Lines/s | Min lines/s | VT MB/s | Frames | Result |");
        println!("| ---: | ---: | ---: | ---: | ---: | ---: | --- |");
        println!("| {LINES} | {ms:.3} | {rate:.3} | {limit} | {mb_s:.3} | {frames} | {status} |\n");
        println!(
            "| VT bytes | Retained bytes | Dropped bytes | Live skipped bytes | Drain pages | Drain µs |"
        );
        println!("| ---: | ---: | ---: | ---: | ---: | ---: |");
        println!("| {end} | {WINDOW} | {dropped} | {skipped} | {pages} | {drain_us} |\n");
    } else {
        println!(
            "exit={outcome:?} ms={ms:.3} bytes={end} frames={frames} skipped={skipped} frame_ms=33"
        );
        println!("drain_pages={pages} drain_bytes={WINDOW} after_capture_us={drain_us}");
        println!(
            "lines={LINES} retained={WINDOW} dropped={dropped} lines_per_sec={rate:.3} min_lines_per_sec={limit} mb_per_sec={mb_s:.3} result={status}"
        );
    }
    Ok(code)
}
