# Flint 基准测试

[English](README.md)

使用独立的模拟负载测试存储查询延迟、外部文件分页读取和有容量上限的 PTY 输出流。

参阅[性能检查](perf-gate.zh-CN.md)，了解如何用工作流的阈值运行两项检查并解读结果。

## HeavyDB-v1 (seed_heavy_db)

在临时 SQLite WAL 数据库上运行[性能检查](perf-gate.zh-CN.md)。其中有 2,000 轮对话和独立存储的 BLAKE3 文件。需要机器可读的结果时加上 `--json`。

```bash
cargo run --release --locked --offline -p seed_heavy_db -- --check
```

如需保留数据供复用，请指定新目录。生成器会拒绝覆盖已有目录。

```bash
cargo run --release --locked --offline -p seed_heavy_db -- generate target/HeavyDB-v1 42
cargo run --release --locked --offline -p seed_heavy_db -- verify target/HeavyDB-v1
```

用以下命令运行 Criterion 最近对话查询基准。

```bash
cargo bench --locked --offline -p flint-storage --bench recent_history
```

## PTY 压力测试 (pty_flood)

参阅 [PTY 基准说明](pty_flood/README.zh-CN.md)，了解 100,000 行 ANSI 输出的环形缓冲区压力测试和进程生命周期测试。
