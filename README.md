<div align="center">

<img src="apps/desktop/windows/runner/resources/app_icon.svg" alt="Flint" width="96" height="96" />

# Flint

**Native AI Coding Workbench (Rust + Flutter)**

**English** &nbsp;|&nbsp; [简体中文](README.zh-CN.md)

[![License: MIT](https://img.shields.io/badge/License-MIT-18181B.svg?style=flat-square)](LICENSE)
[![Version: v0.1.1-alpha](https://img.shields.io/badge/Version-v0.1.1--alpha-18181B.svg?style=flat-square)](https://github.com/basic409/Flint/releases)
[![Desktop: Windows x64](https://img.shields.io/badge/Desktop-Windows%20x64-18181B.svg?style=flat-square)](#quick-start)
[![CLI: Win / Linux / macOS](https://img.shields.io/badge/CLI-Win%20%7C%20Linux%20%7C%20macOS-18181B.svg?style=flat-square)](#quick-start)

[Architecture](docs/ARCHITECTURE.md) &nbsp;&middot;&nbsp;
[BYOK Protocols](docs/PROTOCOLS.md) &nbsp;&middot;&nbsp;
[CLI Reference](docs/CLI.md) &nbsp;&middot;&nbsp;
[Security](SECURITY.md) &nbsp;&middot;&nbsp;
[Contributing](CONTRIBUTING.md)

</div>

---

**Flint** is a native AI coding workbench backed by a standalone **Rust daemon** (`flint-daemon`), shared by a **Flutter Desktop** client and a **`flint` CLI** over local IPC.

- **Native Desktop & Resident Daemon** — Rust backend paired with native Flutter rendering; tasks continue in the background when the window closes, and desktop and CLI share live session state.
- **Planner–Executor Orchestration** — Run a single model directly or pair separate Planner and Executor models per session with independent context meters and handoff tracking.
- **Turn Snapshots & Worktree Isolation** — Use **撤销** (Undo) on a turn’s changes card or run `flint undo` in the CLI. Only the desktop app offers **恢复更改** (Restore changes) when a restore is available. Git edits run in isolated worktrees to protect uncommitted changes in the main checkout.

---

## Architecture

```mermaid
flowchart TB
  subgraph Clients["Clients"]
    direction LR
    UI["<b>Flutter Desktop</b><br/>Windows x64 · Skia"]
    CLI["<b>flint CLI</b><br/>Win · Linux · macOS"]
  end

  Daemon["<b>flint-daemon</b><br/>Sessions · Scheduling · Recovery"]

  subgraph CoreLayer["Backend Services"]
    direction LR
    Storage["<b>flint-storage</b><br/>SQLite WAL · FTS5 · Blobs"]
    Creds["<b>OS Keyring</b><br/>DPAPI · Keychain · Secret Service"]
    Core["<b>flint-core</b><br/>BYOK · Tools · MCP · Permissions"]
    Host["<b>flint-cli-host</b><br/>ConPTY · POSIX PTY"]
  end

  Repo["<b>Workspace / Git Worktree</b><br/>Snapshots · Diffs · Undo"]

  UI <-->|"Local IPC"| Daemon
  CLI <-->|"Local IPC"| Daemon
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

| Crate / App | Responsibility |
| --- | --- |
| [`crates/protocol`](crates/protocol) | Wire types and Dart binding generator |
| [`crates/storage`](crates/storage) | SQLite WAL ledger, FTS5 search, BLAKE3 external blobs, and snapshots |
| [`crates/core`](crates/core) | BYOK adapters, decimal metering, workspace tools, MCP client, permissions, Stop Hook |
| [`crates/cli-host`](crates/cli-host) | ConPTY / POSIX PTY process host and bounded output ring buffer |
| [`crates/daemon`](crates/daemon) | Resident daemon, session lifecycle, Git worktrees, OS credentials, local IPC |
| [`crates/cli`](crates/cli) | Thin `flint` CLI connecting to the local daemon |
| [`apps/desktop`](apps/desktop) | Flutter Desktop client and Win32 system-tray shell |

Details: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

---

## Quick Start

### Windows x64 (Desktop + Daemon + CLI)

1. Download **`Flint-v0.1.1-alpha-windows-x64-setup.exe`** (per-user installer) or **`Flint-v0.1.1-alpha-windows-x64.zip`** (portable) from [Releases](https://github.com/basic409/Flint/releases).
2. Launch **Flint** — it starts and connects to the bundled `flint-daemon.exe`.
3. Open **Settings (`Ctrl+,`)** to add a provider endpoint and API key (stored via Windows DPAPI), then fetch and enable models.
4. Add a local project folder from the sidebar to use workspace tools, review diffs, and undo changes by turn.

Windows builds with the updater check GitHub Releases at startup. Open **Settings → App updates** to check again or read available release notes. If GitHub limits anonymous API requests, Flint checks the repository’s latest stable release or, for prerelease builds, its Atom feed. No sign-in is required.

Choose **Download update** to download the portable ZIP and verify it against `SHA256SUMS.txt`. When tasks and approvals finish, choose **Restart and update**. Both installed and portable copies update in place and keep local history and credentials.

Right-click a workspace heading to set or clear its display alias. The folder keeps its original name. When reading earlier messages, click the down arrow to return to the latest output and resume automatic scrolling.

### Linux x86_64 & macOS arm64 (Daemon + CLI)

```bash
tar -xzf Flint-v0.1.1-alpha-linux-x86_64-cli.tar.gz   # or macos-arm64-cli.tar.gz
cd Flint-v0.1.1-alpha-linux-x86_64-cli
./install.sh                                          # installs into ~/.local/bin
flint-daemon desktop-serve &
flint status
```

---

## Building from Source

### Prerequisites

- **Rust**: Toolchain pinned in [`rust-toolchain.toml`](rust-toolchain.toml) via [rustup](https://rustup.rs/).
- **Git**: Available in `PATH`.
- **Windows Desktop Client** *(Windows x64)*: Visual Studio 2022 (*Desktop development with C++*, CMake, Windows 11 SDK) and Flutter `3.50.x` (`flutter config --enable-windows-desktop`).

```powershell
# 1. Build and test Rust workspace (daemon + CLI)
$env:FLINT_RELEASE_VERSION = '0.1.1-alpha'
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --locked -p flint-daemon -p flint-cli

# 2. Build and test Flutter Desktop client (Windows x64)
cd apps/desktop
flutter pub get --enforce-lockfile
dart format --output=none --set-exit-if-changed lib test
flutter analyze
flutter test
flutter build windows --release

# 3. Package Windows portable zip (optional)
cd ..\..
pwsh -NoProfile -File scripts/package-release.ps1 -Version $env:FLINT_RELEASE_VERSION -SkipBuild
```

On Linux or macOS, package the headless runtime with:

```bash
bash scripts/package-unix.sh --version 0.1.0-alpha
```

---

## Shortcuts & CLI

<details>
<summary><strong>Desktop Shortcuts</strong></summary>

The first five shortcuts below are defaults. Change them in Settings → General & Shortcuts (常规与快捷键). Saving or restoring defaults takes effect immediately. When a text field has focus, editing shortcuts such as paste take precedence over conflicting custom bindings.

If a partial CLI override takes another action's default, the desktop swaps the two shortcuts. For example, `flint shortcuts set search=Ctrl+N` assigns `Ctrl+N` to search and `Ctrl+K` to new sessions. Settings shows the resulting bindings.

| Shortcut | Action |
| --- | --- |
| `Ctrl + N` | New session |
| `Ctrl + K` | Search & command palette |
| `Ctrl + B` | Toggle left sidebar |
| `Ctrl + Alt + B` | Toggle right Inspector |
| `Ctrl + ,` | Open Settings |
| `Ctrl + 1 .. 9` | Switch to recent session |
| `Alt + ↑` / `Alt + ↓` | Select the previous / next visible session in sidebar order |
| `Ctrl + V` | Paste text or screenshot |
| `/` | Trigger Slash prompt templates |
| `Enter` / `Shift + Enter` | Send / newline |
| `Esc` | Dismiss active popover or overlay |

</details>

<details>
<summary><strong>CLI Examples</strong></summary>

```bash
flint status
flint add-workspace /path/to/project
flint new 1
echo "Summarize module boundaries" | flint send chat-1 --text
echo "Fix failing unit tests" | flint send chat-1 --planner --full-auto --text
flint changes chat-1
flint undo chat-1 <TURN_ID> --confirm
flint export chat-1 --format markdown
```

Full reference: [docs/CLI.md](docs/CLI.md).

</details>

---

## Security & Contributing

- **Security**: Trust boundaries, OS credential storage, and reporting guidelines are in [SECURITY.md](SECURITY.md).
- **Contributing**: Local setup and contribution guidelines are in [CONTRIBUTING.md](CONTRIBUTING.md).

---

<div align="center">

MIT License &middot; [LICENSE](LICENSE)

</div>
