# Flint Benchmarks

Isolated synthetic workloads for verifying storage query latency, external blob paging, and bounded PTY streaming.

See the [performance gate](perf-gate.md) to run both checks with the workflow thresholds and interpret the results.

## HeavyDB-v1 (seed_heavy_db)

Generate and verify an isolated 2,000-turn SQLite WAL + BLAKE3 blob fixture in a temporary directory:

```bash
cargo run --release --locked -p seed_heavy_db -- generate target/HeavyDB-v1 42
cargo run --release --locked -p seed_heavy_db -- verify target/HeavyDB-v1
```

Run the Criterion recent-history query benchmark:

```bash
cargo bench --locked -p flint-storage --bench recent_history
```

## PTY Flood (pty_flood)

See [benches/pty_flood/README.md](pty_flood/README.md) for the 100,000-line ANSI PTY ring-buffer stress workload and lifecycle tests.
