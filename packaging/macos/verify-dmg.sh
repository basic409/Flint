#!/usr/bin/env bash
# Verify an existing disk image and its companion checksum without mounting it.
set -euo pipefail
unset CDPATH

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
OUT_DIR="$(cd "$SCRIPT_DIR/../.." && pwd -P)/dist"
VERSION="0.1.0"
REQUIRE_SIGNATURE=0
if [[ -n "${FLINT_MACOS_SIGN_IDENTITY:-}" ]]; then REQUIRE_SIGNATURE=1; fi

die() {
  echo "verify-dmg.sh: $*" >&2
  exit 1
}

while [[ "$#" -gt 0 ]]; do
  case "$1" in
    --version|--out-dir)
      [[ -n "${2:-}" && "$2" != -* ]] || die "$1 requires a value"
      if [[ "$1" == --version ]]; then VERSION="$2"; else OUT_DIR="$2"; fi
      shift 2 ;;
    --require-signature) REQUIRE_SIGNATURE=1; shift ;;
    -h|--help)
      echo "Usage: $0 [--version VERSION] [--out-dir DIRECTORY] [--require-signature]"
      exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done

python=python3
if [[ "${OS:-}" == Windows_NT ]]; then python=python; fi
"$python" "$SCRIPT_DIR/../release-checksums.py" --version "$VERSION" \
  --artifact-dir "$OUT_DIR" --desktop dmg --verify
DMG_PATH="$OUT_DIR/flint-${VERSION}-macos-arm64.dmg"
[[ "$(uname -s)" == Darwin ]] || die "hdiutil verification requires macOS"
hdiutil verify "$DMG_PATH"
if [[ "$REQUIRE_SIGNATURE" == 1 ]]; then
  codesign --verify --strict "$DMG_PATH"
else
  echo "Skipping signature verification. Use --require-signature for signed images."
fi
echo "Verified $DMG_PATH"
