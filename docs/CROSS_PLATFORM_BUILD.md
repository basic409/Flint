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

Use macOS 12 or later with Xcode, its command-line tools and Swift Package Manager. Run Flutter from a shell where Xcode's build phases can find Cargo. The Runner build phase installs the host daemon in `Contents/MacOS` and signs it when code signing is enabled. This local build runs outside App Sandbox so that the app and CLI can access the same per-user service. Only Debug requests JIT. Profile and Release use the empty release entitlements. Distribution signing and notarization are separate steps.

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
python -B tool/test_macos_runner.py
dart format --output=none --set-exit-if-changed lib test
flutter analyze --no-pub
flutter test --no-pub -r compact
```

After building either Unix runner, run the daemon test from the same directory. It starts `../../target/release/flint-daemon desktop-serve` with a temporary home, checks the child PID and session list, requests a graceful shutdown and verifies socket removal.

```sh
flutter test --no-pub --dart-define=FLINT_TEST_DAEMON=true test/unix_ipc_test.dart
```

For a manual check, cancel the workspace picker, then open it again and select a local folder. Resize the window to the 960 × 640 minimum. Close it during a running task or pending approval. On macOS also try Command-Q. Closing again should leave the confirmation visible. Cancel once and verify that the task remains available, then confirm exit. If the service times out during the check, the window asks for confirmation before interrupting the child process. Closing a history-only window leaves the service running.

The tray setting is only visible on Windows. On macOS, test Command-V in the composer with a screenshot, a Finder selection of more than four images and plain text. The runner accepts single-frame PNG or TIFF image data, with a 10 MiB PNG limit, and returns up to four local image paths from Finder. Linux does not support clipboard images.

## Desktop package checks

After building, return to the repository root. Use Python 3.10 or later and replace `0.1.0` with the build version. The [release workflow](RELEASING.md#check-the-assets) publishes the Unix CLI archives separately.

On x64 Linux, the scripts default to the Flutter release bundle. To check another bundle, pass `--binary-dir`.

```bash
bash packaging/linux/build-appdir.sh --version 0.1.0 --dry-run
bash packaging/linux/build-deb.sh --version 0.1.0 --dry-run
```

Without `--dry-run`, use a clean output directory. Both packagers keep the runner, daemon, libraries and assets together. The Debian build requires `dpkg-deb`. The AppDir build produces `dist/Flint.AppDir` with a launcher, desktop entry and icon. Run `dist/Flint.AppDir/AppRun` to check it before using an AppImage tool. A layout check with only the CLI and daemon cannot validate Flutter assets.

Directories, launchers and executables use mode `0755`. Libraries, assets, desktop entries and Debian metadata use `0644`. The Debian build writes a matching `.sha256` file. Create and check a separate checksum for the AppDir archive after packaging it.

```bash
bash packaging/linux/build-deb.sh --version 0.1.0
python packaging/release-checksums.py --version 0.1.0 --desktop deb --verify
bash packaging/linux/build-appdir.sh --version 0.1.0
tar -czf dist/Flint.AppDir.tar.gz -C dist Flint.AppDir
python packaging/release-checksums.py --version 0.1.0 --desktop appdir
python packaging/release-checksums.py --version 0.1.0 --desktop appdir --verify
```

On macOS, check the built `flint.app` before creating a disk image.

```bash
bash packaging/macos/build-dmg.sh --version 0.1.0 --dry-run
bash packaging/macos/build-dmg.sh --version 0.1.0
bash packaging/macos/verify-dmg.sh --version 0.1.0
```

If the version check fails, compare the numeric release version with `CFBundleShortVersionString` and rebuild with the matching Flutter build name. Check that both `flint` and `flint-daemon` are executable in `Contents/MacOS`. Creating the image also checks both binaries for arm64 support.

Community builds skip signing when `FLINT_MACOS_SIGN_IDENTITY` is unset. For a signed image, sign the app in Xcode first and set this variable to the signing identity in the local keychain. The script checks the app signature, signs the image offline without a secure timestamp and verifies the signed image. A signing failure stops the build. Distribution timestamping and notarization remain separate steps.

The build checks the final `.sha256` file and runs `hdiutil verify` before saving `dist/flint-0.1.0-macos-arm64.dmg` and its checksum. Pass `--require-signature` to the verification script to check a signed image without setting a signing identity. To check just the checksum on any OS, run `python packaging/release-checksums.py --version 0.1.0 --desktop dmg --verify`. Desktop checksums stay separate from `SHA256SUMS.txt`.

## Local IPC

Both clients use `~/.flint/history.sock`. The complete path must be shorter than 100 UTF-8 bytes. The daemon owns the private directory (`0700`) and socket (`0600`). On access errors check ownership and modes before retrying. The desktop starts only the sibling daemon when the initial session query finds a missing or refused endpoint. Only the daemon may reclaim stale sockets.

Each frame begins with a four-byte, big-endian payload length. History requests allow 1 KiB and desktop commands allow 400 KiB. Replies allow 16 MiB including the status byte (0 for success, 1 for a backend error) followed by UTF-8 JSON.
