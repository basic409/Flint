# Building the Linux and macOS desktop runners

**English** | [简体中文](zh-CN/CROSS_PLATFORM_BUILD.md)

These are local development builds. Build each runner on its target OS. Use Flutter 3.50.4 with Dart 3.14.4, the Rust toolchain in `rust-toolchain.toml`, and Git. The commands assume that Flutter engine artifacts, Dart packages and Cargo dependencies are already cached. Run them from the repository root.

## Linux

Use Clang, CMake 3.13 or newer, Ninja, pkg-config and GTK 3 development headers. On Debian or Ubuntu the GTK package is `libgtk-3-dev`. A desktop session with a Secret Service provider is needed for keyring operations.

```sh
cd apps/desktop
flutter pub get --offline
flutter build linux --no-pub --release
./build/linux/x64/release/bundle/flint
```

For an arm64 build, replace `x64` with `arm64`. Keep `flint`, `flint-daemon`, `lib/` and `data/` together. CMake builds the release daemon with Cargo and installs it in the bundle. The directory picker uses GTK's native chooser with a GTK dialog fallback.

## macOS

Use macOS 12 or later with Xcode, its command-line tools and Swift Package Manager. Run Flutter from a shell where Xcode's build phases can find Cargo. The Runner build phase installs the host daemon in `Contents/MacOS` and signs it when code signing is enabled. This local build runs outside App Sandbox so that the app and CLI can access the same per-user service. Only Debug and Profile enable JIT. Distribution signing and notarization are separate steps.

```sh
cd apps/desktop
flutter pub get --offline
plutil -lint macos/Runner/Info.plist macos/Runner/*.entitlements
flutter build macos --no-pub --release
open build/macos/Build/Products/Release/flint.app
```

## Verification

Run these checks from `apps/desktop`. Windows can check the project files and channel names, exercise the Flutter UI and test framing, timeouts and disconnections with an in-memory socket. Tests that bind real Unix sockets require Linux or macOS.

```sh
flutter pub get --offline
dart format --output=none --set-exit-if-changed lib test
flutter analyze --no-pub
flutter test --no-pub -r compact
```

After building either Unix runner, run the daemon test from the same directory. It starts `../../target/release/flint-daemon desktop-serve` with a temporary home, checks the child PID and session list, requests a graceful shutdown and verifies socket removal.

```sh
flutter test --no-pub --dart-define=FLINT_TEST_DAEMON=true test/unix_ipc_test.dart
```

For a manual check, cancel the workspace picker, then open it again and select a local folder. Resize the window to the 960 × 640 minimum. Close it during a running task or pending approval. On macOS also try Command-Q. Closing again should leave the confirmation visible. Cancel once and verify that the task remains available, then confirm exit. If the service times out during the check, the window asks for confirmation before interrupting the child process. Closing a history-only window leaves the service running.

The tray setting and Windows image clipboard integration are unavailable on these runners.

## Local IPC

Both clients use `~/.flint/history.sock`. The complete path must be shorter than 100 UTF-8 bytes. The daemon owns the private directory (`0700`) and socket (`0600`). On access errors check ownership and modes before retrying. The desktop starts only the sibling daemon when the initial session query finds a missing or refused endpoint. Only the daemon may reclaim stale sockets.

Each frame begins with a four-byte, big-endian payload length. History requests allow 1 KiB and desktop commands allow 400 KiB. Replies allow 16 MiB including the status byte (0 for success, 1 for a backend error) followed by UTF-8 JSON.
