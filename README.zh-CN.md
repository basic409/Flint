<div align="center">

<img src="apps/desktop/windows/runner/resources/app_icon.svg" alt="Flint" width="96" height="96" />

# Flint

**本地 AI 编程工作台（Rust + Flutter）**

[English](README.md) &nbsp;|&nbsp; **简体中文**

[![License: MIT](https://img.shields.io/badge/License-MIT-18181B.svg?style=flat-square)](LICENSE)
[![Version: v0.1.1-alpha](https://img.shields.io/badge/Version-v0.1.1--alpha-18181B.svg?style=flat-square)](https://github.com/basic409/Flint/releases)
[![Desktop: Windows x64](https://img.shields.io/badge/Desktop-Windows%20x64-18181B.svg?style=flat-square)](#快速开始)
[![CLI: Win / Linux / macOS](https://img.shields.io/badge/CLI-Win%20%7C%20Linux%20%7C%20macOS-18181B.svg?style=flat-square)](#快速开始)

[架构说明](docs/zh-CN/ARCHITECTURE.md) &nbsp;&middot;&nbsp;
[BYOK 协议与计量](docs/zh-CN/PROTOCOLS.md) &nbsp;&middot;&nbsp;
[CLI 手册](docs/zh-CN/CLI.md) &nbsp;&middot;&nbsp;
[安全策略](SECURITY.md) &nbsp;&middot;&nbsp;
[贡献指南](CONTRIBUTING.md)

</div>

---

**Flint** 是一款本地运行的原生 AI 编程工作台。核心运行在独立的 **Rust 后台服务**（`flint-daemon`）中，**Flutter 桌面端**与 **`flint` CLI** 通过本地 IPC 共用同一实例。

- **原生轻快与常驻后台** — Rust 后端配合 Flutter 桌面原生渲染；关闭窗口后任务继续在后台运行，桌面端与命令行实时共享会话与审批状态。
- **双模型自由编排** — 除单模型直接执行外，支持按会话启用「规划 + 执行」双模型协作，分别追踪各自上下文水位与交接记录。
- **按轮快照与 Worktree 隔离** — 修改前自动保存快照。可在该轮变更卡片上点击「撤销」，或在命令行使用 `flint undo`。撤销后如可恢复，仅桌面端提供「恢复更改」按钮。Git 项目默认在独立 Worktree 中改码，不覆盖主目录未提交改动。

---

## 系统架构

```mermaid
flowchart TB
  subgraph Clients["客户端"]
    direction LR
    UI["<b>Flutter 桌面端</b><br/>Windows x64 · Skia"]
    CLI["<b>flint CLI</b><br/>Win · Linux · macOS"]
  end

  Daemon["<b>flint-daemon</b><br/>会话 · 调度 · 恢复"]

  subgraph CoreLayer["后端模块"]
    direction LR
    Storage["<b>flint-storage</b><br/>SQLite WAL · FTS5 · Blob"]
    Creds["<b>系统密钥库</b><br/>DPAPI · Keychain · Secret Service"]
    Core["<b>flint-core</b><br/>BYOK · 工具 · MCP · 权限"]
    Host["<b>flint-cli-host</b><br/>ConPTY · POSIX PTY"]
  end

  Repo["<b>工作区 / Git Worktree</b><br/>快照 · Diff · 撤销"]

  UI <-->|"本地 IPC"| Daemon
  CLI <-->|"本地 IPC"| Daemon
  Daemon <--> Storage
  Daemon <--> Creds
  Daemon --> Core
  Daemon --> Host
  Core --> Repo

  classDef surface fill:#F4F4F5,stroke:#D4D4D8,stroke-width:1px,color:#18181B,rx:8,ry:8;
  classDef primary fill:#18181B,stroke:#3F3F46,stroke-width:1.2px,color:#FAFAFA,rx:8,ry:8;
  class UI,CLI,Storage,Creds,Core,Host,Repo surface;
  class Daemon primary;
  style Clients fill:transparent,stroke:#A1A1AA,stroke-width:1px,stroke-dasharray:4 4;
  style CoreLayer fill:transparent,stroke:#A1A1AA,stroke-width:1px,stroke-dasharray:4 4;
```

| 模块 | 职责 |
| --- | --- |
| [`crates/protocol`](crates/protocol) | IPC 线协议与 Dart 绑定生成 |
| [`crates/storage`](crates/storage) | SQLite WAL 账本、FTS5 检索、BLAKE3 大对象外置与文件快照 |
| [`crates/core`](crates/core) | BYOK 协议适配、十进制计量、工作区工具、MCP 客户端、权限判定与 Stop Hook |
| [`crates/cli-host`](crates/cli-host) | ConPTY / POSIX PTY 进程托管与有界环形输出缓冲 |
| [`crates/daemon`](crates/daemon) | 常驻服务、会话调度、Git Worktree 管理、系统密钥库与本地 IPC |
| [`crates/cli`](crates/cli) | 连接本地 Daemon 的薄 `flint` CLI |
| [`apps/desktop`](apps/desktop) | Flutter 桌面客户端与 Win32 托盘外壳 |

详见 [架构说明](docs/zh-CN/ARCHITECTURE.md)。

---

## 快速开始

### Windows x64（桌面端 + Daemon + CLI）

1. 前往 [Releases](https://github.com/basic409/Flint/releases) 下载 **`Flint-v0.1.1-alpha-windows-x64-setup.exe`**（用户级安装器）或 **`Flint-v0.1.1-alpha-windows-x64.zip`**（便携包）。
2. 启动 **Flint**，桌面端会自动启动并连接同目录的 `flint-daemon.exe`。
3. 打开 **设置（`Ctrl+,`）** 配置厂商端点与 API Key（通过 Windows DPAPI 存储），拉取并启用模型。
4. 在左侧栏添加本地项目目录，即可使用工作区工具、审查 Diff 和按轮撤销更改。

支持应用内更新的 Windows 版本会在启动时检查 GitHub Releases。打开 **设置 → 应用更新** 可再次检查或查看可用的更新说明。GitHub 限制匿名 API 请求时，稳定版会查询官方仓库的最新稳定版本，预发布版会通过仓库的 Atom 订阅源检查更新，无需登录。

点击 **下载更新** 后，Flint 会下载便携 ZIP 并对照 `SHA256SUMS.txt` 校验。任务和审批结束后，点击 **重启并更新**，安装版和便携版均在原目录升级，保留本地历史与凭据。

右键工作区标题可设置或清空显示别名，磁盘目录保留原名。回看历史消息时，点击向下箭头可回到底部并恢复自动跟随。

### Linux x86_64 与 macOS arm64（Daemon + CLI）

```bash
tar -xzf Flint-v0.1.1-alpha-linux-x86_64-cli.tar.gz   # 或 macos-arm64-cli.tar.gz
cd Flint-v0.1.1-alpha-linux-x86_64-cli
./install.sh                                          # 安装至 ~/.local/bin
flint-daemon desktop-serve &
flint status
```

---

## 从源码构建

### 环境要求

- **Rust**：通过 [rustup](https://rustup.rs/) 安装 [`rust-toolchain.toml`](rust-toolchain.toml) 指定的工具链。
- **Git**：确保 `git` 在 `PATH` 中可用。
- **Windows 桌面端**（Windows x64）：Visual Studio 2022（*使用 C++ 的桌面开发*、CMake、Windows 11 SDK）与 Flutter `3.50.x`（启用 `flutter config --enable-windows-desktop`）。

```powershell
# 1. 构建并测试 Rust 工作区（Daemon + CLI）
$env:FLINT_RELEASE_VERSION = '0.1.1-alpha'
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --locked -p flint-daemon -p flint-cli

# 2. 构建并测试 Flutter 桌面客户端（Windows x64）
cd apps/desktop
flutter pub get --enforce-lockfile
dart format --output=none --set-exit-if-changed lib test
flutter analyze
flutter test
flutter build windows --release

# 3. 打包 Windows 便携包（可选）
cd ..\..
pwsh -NoProfile -File scripts/package-release.ps1 -Version $env:FLINT_RELEASE_VERSION -SkipBuild
```

在 Linux 或 macOS 上打包无头运行时：

```bash
bash scripts/package-unix.sh --version 0.1.0-alpha
```

---

## 常用快捷键与 CLI

<details>
<summary><strong>桌面端快捷键</strong></summary>

下表前五项为默认按键，可在「设置 → 常规与快捷键」中修改。保存或恢复默认后立即生效。光标在输入框内时，粘贴等编辑快捷键优先于与其冲突的自定义快捷键。

如果通过 CLI 只修改部分快捷键，占用了其他操作的默认按键，桌面端会交换这两个操作的快捷键。例如，执行 `flint shortcuts set search=Ctrl+N` 后，`Ctrl+N` 打开搜索，`Ctrl+K` 新建会话。设置页会显示实际生效的按键。

| 快捷键 | 功能 |
| --- | --- |
| `Ctrl + N` | 新建会话 |
| `Ctrl + K` | 搜索与命令面板 |
| `Ctrl + B` | 展开 / 收起左侧栏 |
| `Ctrl + Alt + B` | 展开 / 收起右侧检查器 |
| `Ctrl + ,` | 打开设置 |
| `Ctrl + 1 .. 9` | 切换至最近会话 |
| `Alt + ↑` / `Alt + ↓` | 按侧栏顺序切换到上一个 / 下一个可见会话 |
| `Ctrl + V` | 粘贴文本或截图 |
| `/` | 唤出 Slash 提示词模板 |
| `Enter` / `Shift + Enter` | 发送 / 换行 |
| `Esc` | 关闭当前弹层或设置页 |

</details>

<details>
<summary><strong>CLI 常用示例</strong></summary>

```bash
flint status
flint add-workspace /path/to/project
flint new 1
echo "梳理模块边界" | flint send chat-1 --text
echo "修复单测失败" | flint send chat-1 --planner --full-auto --text
flint changes chat-1
flint undo chat-1 <TURN_ID> --confirm
flint export chat-1 --format markdown
```

完整命令手册见 [CLI 参考手册](docs/zh-CN/CLI.md)。

</details>

---

## 安全与贡献

- **安全边界**：信任边界、系统密钥存储与漏洞反馈流程见 [SECURITY.md](SECURITY.md)。
- **参与贡献**：开发环境与提交规范见 [CONTRIBUTING.md](CONTRIBUTING.md)。

---

<div align="center">

基于 [MIT License](LICENSE) 开源

</div>
