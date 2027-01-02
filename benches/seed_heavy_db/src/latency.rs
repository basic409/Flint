use crate::{DEFAULT_SEED, Result, SESSION, TOOL_BYTES, TURNS, VERSION, gate, generate, verify};
use flint_storage::{ArtifactKind, History, StoredText, Turn};
use serde::Serialize;
use serde_json::json;
use std::{
    ffi::OsString,
    path::Path,
    process::ExitCode,
    time::{Duration, Instant},
};

const PAGE_SIZE: u32 = 50;
const SESSIONS: u32 = 3 * PAGE_SIZE;
const FRAME_US: u64 = 1_000_000 / 120;
const REOPEN_US: u64 = 50_000;
const BUDGET_US: u64 = 50_000;

// Only the disposable gate database gets a desktop catalog and ledger. Keep
// the on-disk HeavyDB-v1 manifest and the standalone generator unchanged.
fn populate(root: &Path) -> Result<()> {
    let mut db = History::open(root)?;
    db.init_desktop()?;
    for _ in 0..SESSIONS {
        db.create_chat()?;
    }
    let batch = db.begin()?;
    for turn in 1..=TURNS {
        let usage = serde_json::from_value(json!({
            "request_id": format!("heavy-{turn}"), "provider": "local", "model": "bench",
            "role": "Executor", "confidence": "Reported",
            "cost": {
                "confidence": "Estimated", "source": "fixture", "price_version": "1",
                "currency": "USD", "display_currency": "USD", "exchange_rate": "1",
                "multiplier": "1", "original_cost": "0.001", "display_cost": "0.001"
            }
        }))?;
        batch.upsert_usage(SESSION, "benchmark", turn, &usage)?;
    }
    batch.commit()?;
    Ok(())
}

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

#[derive(Serialize)]
struct Metric {
    name: &'static str,
    samples: usize,
    p50_us: f64,
    p95_us: f64,
    p99_us: f64,
    max_p99_us: u64,
    passed: bool,
}

fn measure<T>(
    name: &'static str,
    samples: usize,
    max_p99_us: u64,
    mut query: impl FnMut() -> Result<T>,
    validate: impl Fn(&T) -> Result<()>,
) -> Result<Metric> {
    let mut times = vec![Duration::ZERO; samples];
    for elapsed in &mut times {
        let start = Instant::now();
        let value = query()?;
        *elapsed = start.elapsed();
        validate(&value)?;
    }
    let times = percentiles(&mut times);
    let [p50_us, p95_us, p99_us] = times.map(|t| t.as_nanos() as f64 / 1_000.0);
    Ok(Metric {
        name,
        samples,
        p50_us,
        p95_us,
        p99_us,
        max_p99_us,
        passed: meets_budget(times[2], max_p99_us),
    })
}

fn benchmark(root: &Path, limit: u64) -> Result<[Metric; 4]> {
    // Each trial starts with no open connection. Keep the handle alive until
    // after timing so connection teardown isn't charged to startup.
    let cold = measure(
        "cold_reopen",
        100,
        REOPEN_US,
        || {
            let db = History::open(root)?;
            db.init_desktop()?;
            let page = db.page(SESSION, None, PAGE_SIZE)?;
            Ok((db, page))
        },
        |(_, page)| validate(page),
    )?;

    let db = History::read_only(root)?;
    let warmup = db.page(SESSION, None, PAGE_SIZE)?;
    validate(&warmup)?;
    let recent = measure(
        "recent_50",
        1_000,
        limit,
        || Ok(db.page(SESSION, None, PAGE_SIZE)?),
        |page| {
            if page != &warmup {
                return Err("recent history changed between samples".into());
            }
            Ok(())
        },
    )?;

    let sessions = measure_sessions(&db)?;
    let budget = measure_budget(&db)?;
    Ok([cold, recent, sessions, budget])
}

// Exercise a real continuation cursor, with a full page on either side.
fn measure_sessions(db: &History) -> Result<Metric> {
    let (first, cursor) = db.chat_sessions(None)?;
    let middle = db.chat_sessions(cursor)?;
    let (last, end) = db.chat_sessions(middle.1)?;
    let ids = first
        .iter()
        .chain(&middle.0)
        .chain(&last)
        .map(|s| s.session_id.as_str());
    if first.len() != PAGE_SIZE as usize
        || middle.0.len() != PAGE_SIZE as usize
        || cursor != Some(SESSIONS - PAGE_SIZE + 1)
        || middle.1 != Some(PAGE_SIZE + 1)
        || end.is_some()
        || !ids.eq((1..=SESSIONS).rev().map(|i| format!("chat-{i}")))
    {
        return Err("unexpected session order or continuation cursor".into());
    }
    measure(
        "session_page",
        1_000,
        FRAME_US,
        || Ok(db.chat_sessions(cursor)?),
        |(rows, next)| {
            if *next != middle.1
                || !rows
                    .iter()
                    .map(|s| &s.session_id)
                    .eq(middle.0.iter().map(|s| &s.session_id))
            {
                return Err("session page changed between samples".into());
            }
            Ok(())
        },
    )
}

fn measure_budget(db: &History) -> Result<Metric> {
    let summary = || Ok(db.budget_summary(Some(SESSION), || false)?);
    // The session total is stable even if the run crosses UTC midnight.
    let check_total = |micros, unknown: bool| -> Result<()> {
        if unknown || micros != u64::from(TURNS) * 1_000 {
            return Err("expected 2,000 priced requests totaling 2 USD".into());
        }
        Ok(())
    };
    let warmup = summary()?;
    check_total(warmup.session_usd_micros.0, warmup.session_has_unknown_cost)?;
    measure("budget_summary", 100, BUDGET_US, summary, |value| {
        check_total(value.session_usd_micros.0, value.session_has_unknown_cost)
    })
}

pub fn check(args: &[OsString], default_markdown: bool) -> Result<ExitCode> {
    let (args, json) = match args {
        [flag, rest @ ..] | [rest @ .., flag] if flag == "--json" => (rest, true),
        _ => (args, false),
    };
    let options = gate::Options::parse(args, "--p99-us", FRAME_US)?;
    if json && options.markdown {
        return Err("choose either --json or --markdown".into());
    }
    let temp = tempfile::Builder::new().prefix("flint-heavy-").tempdir()?;
    let root = temp.path().join(VERSION);
    generate(&root, DEFAULT_SEED)?;
    verify::check(&root)?;
    populate(&root)?;
    let metrics = benchmark(&root, options.limit)?;
    temp.close()?;

    let (status, code) = gate::verdict(metrics.iter().all(|m| m.passed));
    if json {
        println!(
            "{}",
            json!({
                "dataset": VERSION, "seed": DEFAULT_SEED, "turns": TURNS, "tool_bytes": TOOL_BYTES,
                "sessions": SESSIONS, "usage_records": TURNS, "recent": PAGE_SIZE,
                "metrics": metrics, "result": status
            })
        );
    } else {
        print_report(&metrics, status, options.markdown || default_markdown);
    }
    Ok(code)
}

fn print_report(metrics: &[Metric], status: &str, markdown: bool) {
    if markdown {
        println!(
            "### {VERSION} · recent {PAGE_SIZE} of {TURNS} turns · {TOOL_BYTES} tool bytes · {status}\n"
        );
        println!("| Operation | Samples | P50 µs | P95 µs | P99 µs | Max P99 µs | Result |");
        println!("| --- | ---: | ---: | ---: | ---: | ---: | --- |");
    } else {
        println!(
            "dataset={VERSION} turns={TURNS} tool_bytes={TOOL_BYTES} recent={PAGE_SIZE} result={status}"
        );
    }
    for Metric {
        name,
        samples,
        p50_us,
        p95_us,
        p99_us,
        max_p99_us,
        passed,
    } in metrics
    {
        let (result, _) = gate::verdict(*passed);
        if markdown {
            println!(
                "| {name} | {samples} | {p50_us:.3} | {p95_us:.3} | {p99_us:.3} | {max_p99_us} | {result} |"
            );
        } else {
            println!(
                "operation={name} samples={samples} p50_us={p50_us:.3} p95_us={p95_us:.3} p99_us={p99_us:.3} max_p99_us={max_p99_us} result={result}"
            );
        }
    }
    if markdown {
        println!();
    }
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
