# PTY 压力测试

[English](README.md)

用高吞吐量的 ConPTY / PTY 模拟负载验证环形缓冲区的合帧、溢出计数和进程树清理。

在仓库根目录构建并运行[性能检查](../perf-gate.zh-CN.md)。

```bash
cargo build --release --locked --offline -p pty_flood
cargo run --release --locked --offline -p pty_flood -- check --json
```

| 命令 | 用途 |
| --- | --- |
| `pty_flood emit` | 向标准输出写入 100,000 行带 ANSI 颜色的 UTF-8 日志，从 `row-000000` 到 `end-099999` |
| `pty_flood check [--markdown \| --json] [--min-lines-per-sec N]` | 测量捕获吞吐量，逐行校验内容，验证 33 ms 合帧，并在 5,000,000 字节保留边界及其前后各一个字节处重连 |
| `pty_flood probe` | 验证 UTF-8 / ANSI 流、断线恢复和非零退出码传递 |
| `pty_flood cancel` / `timeout` | 验证取消或超时后整个子进程树都已退出 |

默认最低吞吐量为每秒 10,000 行。低于阈值时打印测量结果并以 2 退出。参数无效、进程失败、超时或正确性校验失败时以 1 退出。检查通过时返回 0。

用以下命令运行进程生命周期自动化测试。

```bash
cargo test -q --locked --offline -p flint-cli-host -p pty_flood
```
