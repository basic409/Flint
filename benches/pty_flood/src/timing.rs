//! Producer and ConPTY observations in Unix microseconds. The end timestamp
//! follows the flush of end-099999, not its eventual presentation on screen.
use crate::{BODY, LINES};
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

pub const ROWS_HEADER: &str = "pid,emit_start_us,half_us,emit_end_us";
pub const CONPTY_HEADER: &str = "pid,child_pid,vt_bytes,eof_us,marker_us";
// ConPTY may add control sequences and CRs. Count only the UTF-8 row and LF.
pub const MIN_BYTES: u64 = (LINES * ("row-000000".len() + BODY.len() + 1)) as u64;

#[derive(Debug)]
pub struct Timing {
    pub producer_pid: u32,
    pub relay_pid: u32,
    pub vt_bytes: u64,
    pub emit_start_us: u64,
    pub half_us: u64,
    pub emit_end_us: u64,
    pub eof_us: u64,
    pub marker_us: u64,
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn record<const N: usize>(path: &Path, header: &str) -> io::Result<[u64; N]> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(invalid("expected a regular timing file"));
    }
    let mut text = String::new();
    fs::File::open(path)?.take(513).read_to_string(&mut text)?;
    let mut lines = text.lines();
    if text.len() > 512 || !text.ends_with('\n') || lines.next() != Some(header) {
        return Err(invalid("invalid timing header, size or terminator"));
    }
    let mut fields = lines
        .next()
        .ok_or_else(|| invalid("missing timing record"))?
        .split(',');
    let mut numbers = [0; N];
    for number in &mut numbers {
        *number = fields
            .next()
            .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| invalid("invalid timing field"))?;
    }
    if fields.next().is_some() || lines.next().is_some() {
        return Err(invalid("unexpected extra timing data"));
    }
    Ok(numbers)
}

impl Timing {
    pub fn read(dir: &Path) -> io::Result<Self> {
        if !fs::symlink_metadata(dir.join("flood-half"))?.is_file() {
            return Err(invalid("expected flood-half marker"));
        }
        Self::validate(
            record(&dir.join("flood-rows.csv"), ROWS_HEADER)?,
            record(&dir.join("flood-conpty.csv"), CONPTY_HEADER)?,
        )
    }

    fn validate(
        [producer, emit_start_us, half_us, emit_end_us]: [u64; 4],
        [relay, child, vt_bytes, eof_us, marker_us]: [u64; 5],
    ) -> io::Result<Self> {
        if producer != child || producer == relay || producer == 0 || relay == 0 {
            return Err(invalid("mismatched flood process IDs"));
        }
        if vt_bytes < MIN_BYTES {
            return Err(invalid("too few VT bytes for 100000 rows"));
        }
        if !(0 < emit_start_us
            && emit_start_us < half_us
            && half_us < emit_end_us
            && emit_end_us <= eof_us
            && eof_us <= marker_us)
        {
            return Err(invalid(
                "expected start < flood-half < end-099999 <= EOF <= flood-eof",
            ));
        }
        Ok(Self {
            producer_pid: producer
                .try_into()
                .map_err(|_| invalid("invalid producer PID"))?,
            relay_pid: relay.try_into().map_err(|_| invalid("invalid relay PID"))?,
            vt_bytes,
            emit_start_us,
            half_us,
            emit_end_us,
            eof_us,
            marker_us,
        })
    }

    /// Intersect half-open intervals. Drain time after the final flush cannot
    /// establish overlap with live output, even if the adapter is still running.
    pub fn overlap_us(&self, start: u64, end: u64) -> io::Result<u64> {
        if start == 0 || start >= end {
            return Err(invalid(
                "expected a positive operation interval in Unix microseconds",
            ));
        }
        Ok(end
            .min(self.emit_end_us)
            .saturating_sub(start.max(self.emit_start_us)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROWS: [u64; 4] = [11, 100, 150, 200];
    const RELAY: [u64; 5] = [22, 11, MIN_BYTES, 210, 220];

    #[test]
    fn every_timestamp_boundary_is_checked() {
        for rows in [[11, 0, 150, 200], [11, 150, 150, 200], [11, 100, 200, 200]] {
            assert!(Timing::validate(rows, RELAY).is_err());
        }
        for (eof, marker) in [(199, 220), (210, 209)] {
            assert!(Timing::validate(ROWS, [22, 11, MIN_BYTES, eof, marker]).is_err());
        }
        // EOF and marker may fall in the same clock tick as the final flush.
        assert!(Timing::validate(ROWS, [22, 11, MIN_BYTES, 200, 200]).is_ok());
    }

    #[test]
    fn reject_unrelated_processes_and_truncated_output() {
        for (relay, child) in [(0, 11), (11, 11), (22, 12), (u64::MAX, 11)] {
            assert!(Timing::validate(ROWS, [relay, child, MIN_BYTES, 210, 220]).is_err());
        }
        for pid in [0, u64::MAX] {
            assert!(
                Timing::validate([pid, 100, 150, 200], [22, pid, MIN_BYTES, 210, 220]).is_err()
            );
        }
        assert!(Timing::validate(ROWS, [22, 11, MIN_BYTES - 1, 210, 220]).is_err());
        assert!(Timing::validate(ROWS, RELAY).is_ok());
    }

    #[test]
    fn touching_or_draining_is_not_live_output() -> io::Result<()> {
        let timing = Timing::validate(ROWS, RELAY)?;
        for (start, end, overlap) in [
            (50, 100, 0),
            (90, 130, 30),
            (100, 200, 100),
            (140, 160, 20),
            (190, 220, 10),
            (200, 210, 0),
            (210, 220, 0),
            (1, u64::MAX, 100),
        ] {
            assert_eq!(timing.overlap_us(start, end)?, overlap);
        }
        for (start, end) in [(0, 1), (150, 150), (160, 150)] {
            assert!(timing.overlap_us(start, end).is_err());
        }
        Ok(())
    }
}
