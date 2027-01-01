# Contributing to Flint

[Layout](#repository-layout) · [Setup](#local-development) · [Docs](#documentation-checks) · [Packaging](#packaging-and-performance) · [Guidelines](#engineering-guidelines) · [Pull requests](#pull-request-standards)

Start with the [architecture](docs/ARCHITECTURE.md) and [security boundaries](docs/SECURITY.md). Report vulnerabilities [privately](SECURITY.md).

## Repository Layout

| Path | Responsibility | Boundary |
| --- | --- | --- |
| `crates/protocol` | Wire types and Dart code generator | Regenerate `apps/desktop/lib/generated/protocol.dart` after wire changes |
| `crates/storage` | SQLite WAL, FTS5 search, BLAKE3 blobs, snapshots, usage ledger | Daemon-only persistence layer |
| `crates/core` | BYOK protocols, pricing, workspace tools, MCP client, permissions, Stop Hook | Independent of UI frameworks |
| `crates/cli-host` | ConPTY / POSIX PTY process host and bounded ring buffer | Diagnostic output only |
| `crates/daemon` | Resident scheduler, crash recovery, worktree manager, OS credentials, local IPC | Enforces execution permissions |
| `crates/cli` | Thin `flint` terminal client | Delegates all state and execution to the daemon |
| `apps/desktop` | Native Flutter Desktop workbench and platform shell | Session requests use local IPC |

## Local Development

Install the [pinned Rust toolchain](rust-toolchain.toml) and Git. Windows desktop builds also need Visual Studio 2022 with Desktop development with C++, CMake, the Windows SDK and Flutter 3.50.4. Enable Windows support with `flutter config --enable-windows-desktop`.

### Verification Commands

Run applicable checks from the repository root. These build commands assume dependencies are available.

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --locked -p flint-daemon -p flint-cli

# Regenerate bindings after protocol changes
cargo run --locked -p flint-protocol --example export_dart
cargo test --locked -p flint-protocol

Set-Location apps/desktop
flutter pub get --enforce-lockfile
dart format --output=none --set-exit-if-changed lib test
flutter analyze --no-pub
flutter test --no-pub
flutter build windows --release
Set-Location ../..
```

## Documentation checks

Keep [English](README.md) and [简体中文](README.zh-CN.md) navigation aligned. Give each Markdown page under `docs/` a counterpart at the same relative path under `docs/zh-CN/`. Keep shared images in `docs/`. Check UI names, command flags and packaging claims against the implementation.

```sh
python scripts/check-docs.py
python scripts/test_check_docs.py
git diff --check
```

The [checker](scripts/check-docs.py) uses Python 3.10+ and the standard library. It compares the two README indexes, heading levels, local navigation, table keys, inline code and shell examples across translations. Keep the same literal commands and shortcuts in both languages. It checks local links, images and heading fragments offline, including links in vendored Markdown. It compares external URLs as text without visiting them. It scans Markdown, including code examples, for internal terminology, private document and account names, machine paths and likely credentials. Full digests are also flagged outside vendored source notes. It reports file and line numbers and returns a nonzero exit code on errors. Review wording, translated headings, external destinations and any unusual Markdown syntax separately.

## Packaging and performance

- For a Windows test bundle, run `pwsh -NoProfile -File scripts/package-release.ps1 -Version 0.0.0-local` with PowerShell 7.3 or later. The [installer script](scripts/build-installer.ps1) uses NSIS.
- On Linux or macOS, run `bash scripts/package-unix.sh --version local` to build the daemon and CLI bundle. See the [release workflow](.github/workflows/release.yml) for published artifact types.
- [Packaging templates](packaging) cover Linux AppDir and Debian packages, macOS disk images, Winget, Scoop and Homebrew. Desktop packaging needs the corresponding build inputs. Check manifest templates with `python packaging/render-manifests.py --dry-run`. Template validation does not publish packages.
- Run the [performance checks](benches/perf-gate.md) for storage or PTY changes. The [workflow](.github/workflows/perf-gate.yml) runs weekly and on manual dispatch.

## Engineering Guidelines

1. Preserve permission checks, pre-write snapshots, completion checks and credential redaction. Never log or commit secrets.
2. Change wire types in `crates/protocol`, regenerate the Dart bindings and verify round trips.
3. Use neutral desktop UI colors (`R == G == B`), reserve semantic colors for diffs and high-risk approvals, and avoid `BoxShadow`. Keep transitions interruptible. Avoid button transforms that interfere with the first click. Keep heavy parsing and I/O off the UI isolate.
4. Keep tests meaningful. Investigate failures and retain security checks and assertions.

## Pull Request Standards

- Use English Conventional Commit titles of up to 72 characters with no trailing period. The [PR template](.github/PULL_REQUEST_TEMPLATE.md) lists accepted types, scopes and sections.
- Name branches `<type>/<kebab-case-topic>`. Keep commits and descriptions in English. Bilingual summaries are welcome.
- Keep each change focused. Record actual verification results and untested platforms. Update both languages for behavior changes and include screenshots or short recordings for UI changes.
