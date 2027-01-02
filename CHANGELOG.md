# Changelog

## [Unreleased]

Changes on `main` since `v0.1.1-alpha`. See the [desktop guide](docs/USER_GUIDE.md) and [桌面端使用手册](docs/zh-CN/USER_GUIDE.md) for usage.

### Desktop

- Workspace sessions now remember their own approval mode across session switches and restarts.
- Small upward wheel movements pause live scrolling. The centered turn ruler previews prompts on hover and jumps more accurately across uneven replies. Unread indicators survive navigation and bold text retains its weight around inline code.
- Saved shortcuts take effect without a restart. Text editing and paste keep priority in focused fields, and Chinese IME composition keeps its key events (#12).
- When a partial shortcut override takes another action's default, the two actions exchange bindings. Settings shows the effective keys (#14).

- [Session export](docs/USER_GUIDE.md#export-a-session) now previews Markdown or plain text and can copy it or save a timestamped file. Optional summaries show activity counts (#30).
- [MCP connection tests](docs/MCP_TEMPLATES.md#test-a-connection-and-limit-tools) list tools without invoking them. Individual tools can be disabled per registered server across restarts (#26).
- [Workspace runtime settings](docs/USER_GUIDE.md#workspace-runtime) save a native, WSL2 or Docker preference for each project. Tools and verification still run on the host (#28).

### CLI

- Added [`flint doctor`](docs/CLI.md#service) for local checks, [`flint sessions export`](docs/CLI.md#workspaces-and-sessions) for Markdown, plain text or JSON, and [`flint usage`](docs/CLI.md#usage-reports) for local totals over all history or a rolling time window (#31).

### Commands and spending

- [Workspace commands](docs/SECURITY.md#workspace-commands) on Windows, Linux and macOS check the program, arguments and working directory before applying the session approval policy (#22).
- [Budget settings](docs/PROTOCOLS.md#budget-reminders) persist per-session and daily USD limits. Desktop users can request confirmation before sending when known costs reach 85% of either limit. Daily totals use UTC (#21).

### Windows

- Installed and portable Windows copies can update in place. The updater checks the ZIP against the release checksum, tracks newly added files and supports recovery after interruption.
- Fixed private store startup on Windows 10 when a local drive root reports a reparse point. The retry accepts a verified local disk mapping and preserves child path, ownership and access checks (#13).

### Build and distribution

- Split Windows Flutter checks into a parallel job, limited Windows daemon integration tests to two threads and selected CI jobs by changed paths on pull requests (#15).
- Added scheduled and manual [HeavyDB and PTY flood checks](benches/perf-gate.md) on Windows and Ubuntu. They measure recent-history read latency and terminal capture throughput (#16).
- Added Linux AppDir and Debian package scripts, a macOS disk image script, and Winget, Scoop and Homebrew templates with local rendering and validation. These are packaging inputs. The [release workflow](.github/workflows/release.yml) still targets Windows desktop and Linux/macOS CLI bundles (#17).
- Added [offline release checks](docs/RELEASING.md#offline-preflight) for manifest placeholders and desktop packaging inputs. Linux desktop packages now retain Flutter libraries and assets. The disk image script checks the built macOS bundle before staging it.
