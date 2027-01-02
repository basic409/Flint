<div align="center">

<img src="apps/desktop/windows/runner/resources/app_icon.svg" alt="Flint" width="88" height="88" />

# Flint

**An AI coding workbench for desktop and terminal**

**English** · [简体中文](README.zh-CN.md) · [Releases](https://github.com/basic409/Flint/releases) · [MIT](LICENSE)

[Quick start](#quick-start) · [Shortcuts](#shortcuts) · [Documentation](#documentation)

</div>

Flint runs a Rust service (`flint-daemon`) under your user account. Start a task in the Flutter desktop app, review its changes in `flint`, or follow it from either client. History stays on this machine. Model requests send relevant context to the provider you configure.

> This guide describes `main`. Check the [unreleased changes](CHANGELOG.md#unreleased) for features that may be missing from your installed version.

## Features

- **One model or two.** Use an executor directly or let a planner split the work, delegate specific files and review the result.
- **Context and cost.** Inspect usage by role, see reported cache hits and trim large tool results during a turn. Missing rates can leave costs unknown.
- **Session permissions.** Choose how much to automate for each workspace session. Review individual approval requests, inspect diffs and undo recorded edits by turn. Git edits use separate worktrees. Edits to standalone non-Git folders affect the original files.
- **Desktop controls.** Customize shortcuts, compose with a Chinese IME and jump between prompts on the transcript ruler. Windows builds with the updater can check the ZIP checksum and install updates in place.
- **Distribution and testing.** The release workflow builds Windows desktop bundles and Linux/macOS command-line bundles. Separate [performance checks](benches/perf-gate.md) measure history reads and terminal throughput on Windows and Ubuntu.

## Quick start

### Windows x64

1. Choose a Windows build in [Releases](https://github.com/basic409/Flint/releases). Run the per-user installer ending in `-windows-x64-setup.exe` and optionally add `bin` to your user `PATH`. For a portable copy, extract the entire archive ending in `-windows-x64.zip` into a writable folder.
2. Start `flint.exe` in the application folder. The app connects to the bundled daemon. The CLI is `bin\flint.exe`. Both distributions use the same per-user data directory.
3. **Bring your own key (BYOK).** Press `Ctrl+,`. Under **厂商与密钥** (Providers and keys), add your provider, API protocol, base URL and key. Under **模型与费率** (Models and rates), fetch or enter a model ID and enable it. Select a default executor in **编排与路由** (Routing).
4. Add a project from the sidebar, start a session there and ask “Where do the tests for this project live?” Open the Inspector to review requests and changes.
5. In builds with the updater, open **设置 → 应用更新** to check for updates. Choose **下载更新** and wait for the ZIP to pass verification. Finish active tasks and approvals, then choose **重启并更新**. See the [update guide](docs/USER_GUIDE.md#updates-and-backups).

### Desktop and CLI together

Open a new terminal with the CLI on `PATH`. Use the ID from `flint sessions` in place of `chat-1`. Keep the desktop open to review any approval prompts.

```sh
flint status
flint sessions
flint changes chat-1
flint usage chat-1
```

### Linux x86_64 and macOS arm64

Extract the matching `-cli.tar.gz` release and run these commands inside the extracted directory. This bundle provides the daemon and CLI only. The CLI currently has no provider or key setup command. Sending model requests requires an already configured service.

```sh
./install.sh
export PATH="$HOME/.local/bin:$PATH"
flint-daemon desktop-serve
```

Keep the daemon running. Run these commands in a second terminal under the same account.

```sh
export PATH="$HOME/.local/bin:$PATH"
flint status
```

## Shortcuts

Change the first five defaults in **设置 → 常规与快捷键**. Text editing takes priority over conflicting custom bindings. During Chinese IME composition, confirm the candidate before sending.

| Default | Action |
| --- | --- |
| `Ctrl+N` | New session |
| `Ctrl+K` | Search and commands |
| `Ctrl+B` | Toggle sidebar |
| `Ctrl+Alt+B` | Toggle Inspector |
| `Ctrl+,` | Settings |
| `Ctrl+1` … `Ctrl+9` | Select one of the first nine sessions in the list |
| `Alt+↑` / `Alt+↓` | Previous / next visible session with the sidebar open |
| `Ctrl+V` | Paste text or, when using a model, an image |
| `/` | Show available templates at the start of an empty prompt |
| `Enter` / `Shift+Enter` | Send / insert a line break |
| `Esc` | Close search or settings, or cancel title editing |

## Documentation

| I want to… | English | 简体中文 |
| --- | --- | --- |
| Set up the desktop and review a turn | [User guide](docs/USER_GUIDE.md) | [使用手册](docs/zh-CN/USER_GUIDE.md) |
| Troubleshoot startup, storage or logs | [FAQ](docs/FAQ.md) | [常见问题](docs/zh-CN/FAQ.md) |
| Run commands and follow tasks | [CLI](docs/CLI.md) | [命令行](docs/zh-CN/CLI.md) |
| Configure models and check costs | [Protocols](docs/PROTOCOLS.md) | [协议与计量](docs/zh-CN/PROTOCOLS.md) |
| Review MCP server configuration drafts | [MCP templates](docs/MCP_TEMPLATES.md) | [MCP 配置模板](docs/zh-CN/MCP_TEMPLATES.md) |
| Understand permissions and data flow | [Security](docs/SECURITY.md) | [安全说明](docs/zh-CN/SECURITY.md) |
| Trace a request through the code | [Architecture](docs/ARCHITECTURE.md) | [架构说明](docs/zh-CN/ARCHITECTURE.md) |
| Build the Linux and macOS desktop apps locally | [Cross-platform builds](docs/CROSS_PLATFORM_BUILD.md) | [跨平台构建](docs/zh-CN/CROSS_PLATFORM_BUILD.md) |
| Verify release packages and manifests | [Releasing](docs/RELEASING.md) | [发版指南](docs/zh-CN/RELEASING.md) |

[Build and contribute](CONTRIBUTING.md) · [Report a vulnerability](SECURITY.md) · [Changelog](CHANGELOG.md)
