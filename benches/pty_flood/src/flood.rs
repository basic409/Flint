use crate::{gate, verify};
use flint_cli_host::{Exit, FRAME_INTERVAL, Frame, RETAINED_BYTES, Reader, Terminal, terminal};
use pty_flood::{LINES, timing::MIN_BYTES};
use std::{
    io,
    process::ExitCode,
    time::{Duration, Instant},
};

const INTERVAL: Duration = Duration::from_millis(33);
const WINDOW: u64 = 5_000_000;
// Allow a busy ConPTY host to finish and report a measured throughput miss.
// This is a hang guard, independent of the 10,000 lines/s release budget.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(180);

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
    for _ in 0..3 {
        let mut reader = view.subscribe(0)?;
        let start = Instant::now();
        if reader.poll()?.is_none() {
            return Err(io::Error::other("missing initial PTY frame"));
        }
        let immediate = reader.poll()?;
        if start.elapsed() >= INTERVAL {
            // The scheduler may have suspended us between the two polls.
            continue;
        }
        if immediate.is_some() {
            return Err(io::Error::other("PTY frame before the 33 ms interval"));
        }
        std::thread::sleep(INTERVAL);
        if reader.poll()?.is_none() {
            return Err(io::Error::other("no PTY frame after the 33 ms interval"));
        }
        return Ok(());
    }
    Err(io::Error::other("could not sample two polls within 33 ms"))
}

fn check_boundary(view: &Terminal, first: &Frame) -> io::Result<()> {
    let start = first.dropped;
    for offset in [start - 1, start, start + 1] {
        let page = view
            .subscribe(offset)?
            .poll()?
            .ok_or_else(|| io::Error::other("missing retained PTY prefix"))?;
        let skip = usize::from(offset > start);
        if page.dropped != start.saturating_sub(offset)
            || page.marker().is_some() != (offset < start)
            || page.published != first.published
            || page.next != start.max(offset) + page.bytes.len() as u64
            || first.bytes.len() <= skip
            || !page.bytes.starts_with(&first.bytes[skip..])
        {
            return Err(io::Error::other("incorrect PTY truncation boundary"));
        }
    }
    Ok(())
}

// Reconnect from zero after EOF. Every retained byte, including the first
// page after eviction, must be accounted for exactly once.
fn backlog(view: &Terminal, recording: &[u8]) -> io::Result<(u64, usize)> {
    let end = recording.len() as u64;
    let mut reader = view.subscribe(0)?;
    let mut frame = reader
        .poll()?
        .ok_or_else(|| io::Error::other("no output"))?;
    let dropped = frame.dropped;
    if end < MIN_BYTES
        || dropped == 0
        || frame.marker().is_none()
        || end.checked_sub(dropped) != Some(WINDOW)
    {
        return Err(io::Error::other("short flood or incorrect retained window"));
    }
    check_boundary(view, &frame)?;
    let mut next = dropped;
    let mut pages = 0;
    loop {
        if frame.published != end
            || (pages > 0 && frame.dropped != 0)
            || frame.bytes.is_empty()
            || next + frame.bytes.len() as u64 != frame.next
            || recording.get(next as usize..frame.next as usize) != Some(frame.bytes.as_slice())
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
    // Independently resume within the last page, even when the final row
    // straddles two drain pages.
    let tail = view
        .subscribe(end - 4096)?
        .poll()?
        .ok_or_else(|| io::Error::other("no tail"))?;
    if next != end || tail.next != end || tail.bytes != recording[recording.len() - 4096..] {
        return Err(io::Error::other("incomplete backlog or incorrect PTY tail"));
    }
    Ok((dropped, pages))
}

pub fn check(options: gate::Options, json: bool) -> io::Result<ExitCode> {
    if FRAME_INTERVAL != INTERVAL || RETAINED_BYTES as u64 != WINDOW || LINES != 100_000 {
        return Err(io::Error::other("unexpected flood parameters"));
    }
    let (capture, view) = terminal();
    let mut reader = view.subscribe(0)?;
    let mut live = Live::default();
    let mut recording = Vec::with_capacity(12_000_000);
    let mut failure = None;
    let start = Instant::now();
    let outcome = capture.run("relay-flood", start + CAPTURE_TIMEOUT, || {
        failure = live
            .poll(&mut reader)
            .and_then(|_| verify::record(&view, &mut recording))
            .err();
        failure.is_some()
    })?;
    let elapsed = start.elapsed();
    if let Some(error) = failure {
        return Err(error);
    }
    if outcome != Exit::Exited(0) || live.frames == 0 || elapsed.is_zero() {
        return Err(io::Error::other(format!(
            "expected live PTY output and exit 0, got {outcome:?}"
        )));
    }

    let end = view.end()?;
    verify::record(&view, &mut recording)?;
    if recording.len() as u64 != end {
        return Err(io::Error::other("missing PTY output after relay exit"));
    }
    verify::rows(&recording)?;
    check_interval(&view)?;
    let drain = Instant::now();
    let (dropped, pages) = backlog(&view, &recording)?;
    let drain_us = drain.elapsed().as_micros();
    let ms = elapsed.as_secs_f64() * 1000.0;
    let rate = LINES as f64 / elapsed.as_secs_f64();
    let mb_s = end as f64 / 1e6 / elapsed.as_secs_f64();
    let limit = options.limit;
    let (status, code) = gate::verdict(rate >= limit as f64);
    let Live {
        frames, skipped, ..
    } = live;
    if json {
        // Only finite numbers and the fixed PASS/FAIL token enter this JSON.
        // Never interpolate subprocess output or VT data.
        println!(
            "{{\"lines\":{LINES},\"ms\":{ms:.3},\"bytes\":{end},\"frame_ms\":33,\
             \"frames\":{frames},\"skipped\":{skipped},\"retained\":{WINDOW},\"dropped\":{dropped},\
             \"drain_pages\":{pages},\"drain_bytes\":{WINDOW},\"after_capture_us\":{drain_us},\
             \"lines_per_sec\":{rate:.3},\"min_lines_per_sec\":{limit},\"mb_per_sec\":{mb_s:.3},\
             \"result\":\"{status}\"}}"
        );
    } else if options.markdown {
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
