#!/bin/sh
set -eu

cd "$PROJECT_DIR/../../.."
cargo build --offline --locked --release -p flint-daemon --target-dir target
daemon="$TARGET_BUILD_DIR/$EXECUTABLE_FOLDER_PATH/flint-daemon"
install -m 755 target/release/flint-daemon "$daemon"
if [ "${CODE_SIGNING_ALLOWED:-YES}" = YES ]; then
  codesign --force --sign "${EXPANDED_CODE_SIGN_IDENTITY:--}" "$daemon"
fi
