# Performance gate

[简体中文](perf-gate.zh-CN.md)

Run the two release checks from the workspace root on Windows x64 or Ubuntu x64. The pinned Rust toolchain and locked crate sources must be available locally.

```sh
cargo build --release --locked --offline -p seed_heavy_db -p pty_flood
cargo run --release --locked --offline -q -p seed_heavy_db -- --check
cargo run --release --locked --offline -q -p pty_flood -- check --markdown
```

The [Performance gate workflow](../.github/workflows/perf-gate.yml) runs every Monday at 03:00 UTC and on manual dispatch. Successful [CI tests](../.github/workflows/ci.yml) on the default branch cache the Rust toolchain and registry for each platform. The key includes the OS, architecture, `rust-toolchain.toml` and `Cargo.lock`. Checkout and cache restore use GitHub services. The build and checks run offline with automatic toolchain installation disabled. A missing or incomplete cache fails the job. Run the default-branch tests to populate an empty cache.

Both checks write Markdown tables to the GitHub job summary. After a successful build the PTY check runs even if HeavyDB fails.

| Operation | Samples | Default limit | CLI override | Dispatch input |
| --- | ---: | ---: | --- | --- |
| `cold_reopen` | 100 | P99 ≤ 50,000 µs | — | — |
| `recent_50` | 1,000 | P99 ≤ 8,333 µs | `--p99-us N` | `p99_us` |
| `session_page` | 1,000 | P99 ≤ 8,333 µs | — | — |
| `budget_summary` | 100 | P99 ≤ 50,000 µs | — | — |
| PTY capture | 100,000 lines | ≥ 10,000 lines/s | `--min-lines-per-sec N` | `min_lines_per_sec` |

Both overrides take positive integers. The two interactive reads each have one 120 Hz frame of storage time. Reopening the database and aggregating 2,000 charges have separate 50 ms budgets. These measurements exclude rendering and display latency.

## Outputs and exit codes

```sh
cargo run --release --locked --offline -q -p seed_heavy_db -- --check --json
cargo run --release --locked --offline -q -p pty_flood -- check --json
```

Each JSON command prints one object with an overall `result` of `PASS` or `FAIL`. HeavyDB reports the fixture size and a `metrics` array with the operation name, sample count, P50/P95/P99 in microseconds, `max_p99_us` and `passed`. PTY reports capture time in `ms`, `lines_per_sec`, `mb_per_sec`, frame and byte counters, and drain measurements. Use either `--json` or `--markdown`. The original `check` subcommand on each binary defaults to key-value output. HeavyDB's `--check` defaults to Markdown.

| Exit | Meaning |
| ---: | --- |
| 0 | All measured limits and invariants passed |
| 1 | Invalid arguments, execution error or failed correctness check. See stderr |
| 2 | At least one performance limit missed. The report includes all measurements |

For a local failure-path check, use `--p99-us 1` or `--min-lines-per-sec 1000000000`. Compare release measurements under similar machine load. Debug builds and concurrent tests can distort timing.

## HeavyDB-v1

The gate creates a fresh temporary database with seed 42, verifies 2,000 turns, 50 diffs and a 50,000,000-byte tool log, then adds 150 desktop catalog entries and one priced usage snapshot per turn. Only the disposable copy gets this extra data. The [standalone generator and verifier](README.md) keep the original manifest format. Generation, hashing, result validation and cleanup are outside the timers.

* **Cold reopen** starts with all database handles closed. Each sample runs `History::open`, `init_desktop` and the first recent page. The OS file cache may remain warm.
* **Recent history** reads turns 2000 through 1951 with `History::page`. The tool log and two diffs must remain external. Every sample must match the validated warm-up page.
* **Session pagination** checks all three pages in descending order and measures the middle 50 entries via the cursor returned by `History::chat_sessions`.
* **Budget summary** calls `History::budget_summary` for the heavy session. Each of the 2,000 requests costs USD 0.001. The session total must equal USD 2 with no unknown costs, including across UTC midnight.

The three warm queries each have a warm-up on the same read-only connection. Percentiles use nearest rank. Limits apply to unrounded durations.

## PTY flood

Capture covers process launch through relay completion. The producer must run in a real terminal. The timed capture includes copying the stream to a separate, bounded verification buffer before eviction. A gap in this copy fails the check. After capture, the verifier accounts for terminal control sequences and checks the color codes, numbering and text of all 100,000 UTF-8 ANSI rows. VT byte counts can vary between PTY and ConPTY.

Live frames must be at least 33 ms apart. A stable backlog also tests suppression of an immediate second poll and delivery after 33 ms.

A reader reconnecting at offset zero must see a truncation marker and drain exactly the last 5,000,000 bytes. Each page must match the recording byte for byte. Additional readers probe one byte before, exactly at and one byte after the retained start. Only the first of these three readers should see a gap. `dropped` counts bytes lost at reconnect from zero. `skipped` counts bytes missed by the live reader. Post-capture checks and draining are excluded from throughput. A 180-second timeout bounds a stalled capture.

## Local verification

On 2027-01-02, a Windows x64 GNU release run of the workflow's Bash commands returned 0 for both binaries with the default limits.

| Operation | P50 µs | P95 µs | P99 µs |
| --- | ---: | ---: | ---: |
| Cold reopen | 1,577.5 | 2,058.7 | 2,270.0 |
| Recent 50 | 160.2 | 278.2 | 333.1 |
| Session page | 102.6 | 163.9 | 211.3 |
| Budget summary | 6,259.6 | 8,286.9 | 8,926.0 |

ConPTY captured 100,000 lines in 1,029.136 ms at 97,168.916 lines/s and 11.466 MB/s. It delivered 27 live frames and drained 5,000,000 bytes in 77 pages after a gap of 6,800,280 bytes.

During concurrent tests on the same host, cold reopen reached a P99 of 57,016.6 µs and PTY throughput fell to 4,413.582 lines/s. Both checks reported failure and returned 2. The two forced limits also produced failure rows and exit 2 through the Markdown summary pipeline.
