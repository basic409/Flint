# Performance gate

Run from the workspace root on Windows or Ubuntu. These commands use the same limits as the Monday 03:00 UTC workflow.

```sh
cargo run --release --locked -p seed_heavy_db -- check --markdown
cargo run --release --locked -p pty_flood -- check --markdown
```

Omit `--markdown` for key-value output. To override a limit, append the corresponding flag and a positive integer or set the input under **Actions → Performance gate → Run workflow**.

| Check | Default | CLI flag | Workflow input |
| --- | ---: | --- | --- |
| Recent 50 turns | P99 ≤ 8,333 µs | `--p99-us` | `p99_us` |
| 100,000 ANSI lines | ≥ 10,000 lines/s | `--min-lines-per-sec` | `min_lines_per_sec` |

Exit 0 means the check passed. Exit 1 indicates invalid input, an execution error or a failed correctness check. Exit 2 indicates a missed performance limit and includes the measured results.

## Reading the results

HeavyDB-v1 uses seed 42 in a fresh temporary directory. It verifies 2,000 turns, 50 diffs and a 50,000,000-byte tool log. The timer covers each complete read-only `History::page` call for turns 2000 through 1951. One warm-up precedes 1,000 samples on the same connection. Each page must match the warm-up. Percentiles use nearest rank. The P99 budget corresponds to one 120 Hz frame and measures storage latency only. The command removes the fixture before reporting the verdict.

PTY throughput covers process launch through capture completion. VT byte counts can vary between PTY and ConPTY. Live frames must be at least 33 ms apart. A separate check confirms the next frame becomes available after the interval. A reader reconnecting at offset zero must see a truncation marker and drain exactly the last 5,000,000 bytes through the final row. Dropped bytes describe that reconnect gap. Live skipped bytes describe the active subscriber's missed data. The post-capture checks and drain time are excluded from throughput.
