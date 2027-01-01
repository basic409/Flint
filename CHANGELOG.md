# Changelog

## [Unreleased]

Changes on `main` since `v0.1.1-alpha`. See the [desktop guide](docs/USER_GUIDE.md) and [桌面端使用手册](docs/zh-CN/USER_GUIDE.md) for usage.

### Desktop

- Workspace sessions now remember their own approval mode across session switches and restarts.
- Small upward wheel movements pause live scrolling. The centered turn ruler previews prompts on hover and jumps more accurately across uneven replies. Unread indicators survive navigation and bold text retains its weight around inline code.
- Saved shortcuts take effect without a restart. Text editing and paste keep priority in focused fields, and Chinese IME composition keeps its key events (#12).
- When a partial shortcut override takes another action's default, the two actions exchange bindings. Settings shows the effective keys (#14).

### Windows

- Installed and portable Windows copies can update in place. The updater checks the ZIP against the release checksum, tracks newly added files and supports recovery after interruption.
- Fixed private store startup on Windows 10 when a local drive root reports a reparse point. The retry accepts a verified local disk mapping and preserves child path, ownership and access checks (#13).

### Build and distribution

- Split Windows Flutter checks into a parallel job, limited Windows daemon integration tests to two threads and selected CI jobs by changed paths on pull requests (#15).
- Added scheduled and manual [HeavyDB and PTY flood checks](benches/perf-gate.md) on Windows and Ubuntu. They measure recent-history read latency and terminal capture throughput (#16).
- Added Linux AppDir and Debian package scripts, a macOS disk image script, and Winget, Scoop and Homebrew templates with local rendering and validation. These are packaging inputs. The [release workflow](.github/workflows/release.yml) still targets Windows desktop and Linux/macOS CLI bundles (#17).
