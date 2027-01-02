#!/bin/sh
set -eu

cd "$PROJECT_DIR/../../.."
cargo build --offline --locked --release -p flint-daemon --target-dir target
# Xcode may build a universal app, but Cargo builds a host helper. Catch a
# Rosetta toolchain before embedding an Intel-only daemon on Apple silicon.
if [ "${ARCHS:-}" = arm64 ] || [ "${NATIVE_ARCH_ACTUAL:-}" = arm64 ]; then
  xcrun lipo -verify_arch arm64 target/release/flint-daemon
fi
daemon="$TARGET_BUILD_DIR/$EXECUTABLE_FOLDER_PATH/flint-daemon"
install -m 755 target/release/flint-daemon "$daemon"
if [ "${CODE_SIGNING_ALLOWED:-YES}" = YES ]; then
  codesign --force --sign "${EXPANDED_CODE_SIGN_IDENTITY:--}" "$daemon"
fi
