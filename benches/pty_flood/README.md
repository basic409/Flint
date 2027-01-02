# PTY Flood Benchmark

[简体中文](README.zh-CN.md)

Synthetic high-throughput ConPTY / PTY stress workload for verifying bounded ring-buffer coalescing, overflow accounting, and process-tree cleanup.

Build and run the [performance gate](../perf-gate.md) from the repository root.

```bash
cargo build --release --locked --offline -p pty_flood
cargo run --release --locked --offline -p pty_flood -- check --json
```

| Command | Purpose |
| --- | --- |
| `pty_flood emit` | Emit 100,000 UTF-8 ANSI-colored log lines (`row-000000` .. `end-099999`) to stdout |
| `pty_flood check [--markdown \| --json] [--min-lines-per-sec N]` | Measure capture throughput, verify every row and 33 ms coalescing, and check reconnects immediately before, at and after the 5,000,000-byte retention boundary |
| `pty_flood probe` | Verify UTF-8 / ANSI streaming, disconnect recovery, and non-zero exit-code propagation |
| `pty_flood cancel` / `timeout` | Verify complete child process-tree termination on cancellation and deadline expiry |

The default minimum is 10,000 lines/s. A throughput miss prints the metrics and exits 2. Invalid arguments, process failures, timeouts and invariant violations exit 1. A successful run exits 0.

Run the automated lifecycle tests with the following command.

```bash
cargo test -q --locked --offline -p flint-cli-host -p pty_flood
```
