use crate::{DEFAULT_SEED, Result, SESSION, TOOL_BYTES, TURNS, VERSION, gate, generate, verify};
use flint_storage::{ArtifactKind, History, StoredText, Turn};
use std::{
    path::Path,
    process::ExitCode,
    time::{Duration, Instant},
};

const PAGE_SIZE: u32 = 50;
const SAMPLES: usize = 1_000;

fn validate(page: &[Turn]) -> Result<()> {
    if page.len() != PAGE_SIZE as usize {
        return Err("expected a complete page of 50 turns".into());
    }
    for (index, turn) in page.iter().enumerate() {
        if turn.number != TURNS - index as u32
            || turn.user_text.is_empty()
            || turn.assistant_text.is_empty()
        {
            return Err("expected populated turns 2000 through 1951 in descending order".into());
        }
        match (turn.number, turn.artifacts.as_slice()) {
            (1999, [tool])
                if tool.kind == ArtifactKind::Tool
                    && matches!(
                        tool.body,
                        StoredText::External {
                            bytes: TOOL_BYTES,
                            ..
                        }
                    ) => {}
            (2000 | 1960, [diff])
                if diff.kind == ArtifactKind::Diff
                    && matches!(
                        diff.body,
                        StoredText::External {
                            bytes: 256_000..,
                            ..
                        }
                    ) => {}
            (1999 | 2000 | 1960, _) => return Err("missing or invalid external artifact".into()),
            (_, []) => {}
            _ => return Err("unexpected artifact in recent history".into()),
        }
    }
    Ok(())
}

fn percentiles(times: &mut [Duration]) -> [Duration; 3] {
    times.sort_unstable();
    [50, 95, 99].map(|p| times[(times.len() * p).div_ceil(100) - 1])
}

fn meets_budget(p99: Duration, limit_us: u64) -> bool {
    p99 <= Duration::from_micros(limit_us)
}

fn measure(root: &Path) -> Result<[Duration; 3]> {
    let db = History::read_only(root)?;
    let warmup = db.page(SESSION, None, PAGE_SIZE)?;
    validate(&warmup)?;
    let mut times = [Duration::ZERO; SAMPLES];
    for elapsed in &mut times {
        let start = Instant::now();
        let page = db.page(SESSION, None, PAGE_SIZE)?;
        *elapsed = start.elapsed();
        if page != warmup {
            return Err("recent history changed between samples".into());
        }
    }
    Ok(percentiles(&mut times))
}

pub fn check(options: gate::Options) -> Result<ExitCode> {
    let temp = tempfile::Builder::new().prefix("flint-heavy-").tempdir()?;
    let root = temp.path().join(VERSION);
    generate(&root, DEFAULT_SEED)?;
    verify::check(&root)?;
    let times = measure(&root)?;
    temp.close()?;

    let limit = options.limit;
    let (status, code) = gate::verdict(meets_budget(times[2], limit));
    let [p50, p95, p99] = times.map(|t| t.as_nanos() as f64 / 1_000.0);
    if options.markdown {
        println!("### {VERSION} · recent {PAGE_SIZE} of {TURNS} turns · {TOOL_BYTES} tool bytes\n");
        println!("| Warm samples | P50 µs | P95 µs | P99 µs | Max P99 µs | Result |");
        println!("| ---: | ---: | ---: | ---: | ---: | --- |");
        println!("| {SAMPLES} | {p50:.3} | {p95:.3} | {p99:.3} | {limit} | {status} |\n");
    } else {
        println!(
            "dataset={VERSION} turns={TURNS} tool_bytes={TOOL_BYTES} recent={PAGE_SIZE} samples={SAMPLES} warmups=1"
        );
        println!(
            "p50_us={p50:.3} p95_us={p95:.3} p99_us={p99:.3} max_p99_us={limit} result={status}"
        );
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank_counts_tail_samples_without_rounding_down() {
        let us = Duration::from_micros;
        let mut samples: Vec<_> = (1..=1_000).rev().map(us).collect();
        assert_eq!(percentiles(&mut samples), [us(500), us(950), us(990)]);
        assert_eq!(percentiles(&mut samples[..101]), [us(51), us(96), us(100)]);
    }

    #[test]
    fn p99_uses_the_unrounded_duration_and_includes_the_limit() {
        let limit = Duration::from_micros(8333);
        assert!(meets_budget(limit, 8333));
        assert!(!meets_budget(limit + Duration::from_nanos(1), 8333));
    }
}
