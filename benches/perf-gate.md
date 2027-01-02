# S15 performance gate

Run the two release checks from the workspace root on Windows x64 or Ubuntu x64. The pinned Rust toolchain and locked crate sources must be available locally.

```sh
cargo build --release --locked --offline -p seed_heavy_db -p pty_flood
cargo run --release --locked --offline -q -p seed_heavy_db -- --check
cargo run --release --locked --offline -q -p pty_flood -- check --markdown
```

The [Performance gate workflow](../.github/workflows/perf-gate.yml) runs every Monday at 03:00 UTC and on manual dispatch. It reuses the CI workspace test caches for both platforms. An incomplete dependency cache fails the offline build. Each job appends both Markdown reports to its GitHub job summary. After a successful build the PTY check runs even if HeavyDB fails.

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

Capture covers process launch through relay completion. The producer emits 100,000 UTF-8 ANSI rows. VT byte counts can vary between PTY and ConPTY. Live frames must be at least 33 ms apart. A stable backlog also tests suppression of an immediate second poll and delivery after 33 ms.

A reader reconnecting at offset zero must see a truncation marker and drain exactly the last 5,000,000 bytes through the final ANSI row. Additional readers probe one byte before, exactly at and one byte after the retained start. Only the first of these three readers should see a gap. `dropped` counts bytes lost at reconnect from zero. `skipped` counts bytes missed by the live reader. Post-capture checks and draining are excluded from throughput. A 180-second timeout bounds a stalled capture.

## Local verification

On 2027-01-02, one Windows x64 GNU release run of the JSON commands with default limits returned 0 for both binaries. HeavyDB took 3.045 s including fixture preparation and cleanup. PTY took 1.656 s overall.

| Operation | P50 µs | P95 µs | P99 µs |
| --- | ---: | ---: | ---: |
| Cold reopen | 2,090.9 | 3,500.4 | 5,725.9 |
| Recent 50 | 199.9 | 347.5 | 507.1 |
| Session page | 68.4 | 166.3 | 207.7 |
| Budget summary | 7,555.8 | 10,418.4 | 13,468.7 |

ConPTY captured 100,000 lines in 1,555.750 ms at 64,277.667 lines/s and 7.585 MB/s. It delivered 41 live frames and drained 5,000,000 bytes in 77 pages after a gap of 6,800,341 bytes.

Other runs on the same busy host recorded 7,368.801 lines/s and a recent-history P99 of 17,935.7 µs in separate trials. Each miss produced a Markdown failure row and exit 2. Both forced-limit checks also returned 2 in JSON and through the workflow summary pipeline.
