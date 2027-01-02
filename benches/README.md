# Flint Benchmarks

[简体中文](README.zh-CN.md)

Isolated synthetic workloads for verifying storage query latency, external blob paging, and bounded PTY streaming.

See the [performance gate](perf-gate.md) to run both checks with the workflow thresholds and interpret the results.

## HeavyDB-v1 (seed_heavy_db)

Run the [performance gate](perf-gate.md) on a temporary 2,000-turn SQLite WAL database with external BLAKE3 blobs. Use `--json` for machine-readable measurements.

```bash
cargo run --release --locked --offline -p seed_heavy_db -- --check
```

To keep a reusable fixture, specify a new destination. The generator refuses to overwrite an existing directory.

```bash
cargo run --release --locked --offline -p seed_heavy_db -- generate target/HeavyDB-v1 42
cargo run --release --locked --offline -p seed_heavy_db -- verify target/HeavyDB-v1
```

Run the Criterion recent-history query benchmark with the following command.

```bash
cargo bench --locked --offline -p flint-storage --bench recent_history
```

## PTY Flood (pty_flood)

See [benches/pty_flood/README.md](pty_flood/README.md) for the 100,000-line ANSI PTY ring-buffer stress workload and lifecycle tests.
