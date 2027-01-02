#!/usr/bin/env bash
# Build the Flint arm64 macOS disk image.
#
# Examples:
#   bash packaging/macos/build-dmg.sh --version 0.1.0
#   bash packaging/macos/build-dmg.sh --version 0.1.0 --app-bundle build/macos/flint.app --dry-run

set -euo pipefail

VERSION="0.1.0"
APP_BUNDLE=""
OUT_DIR=""
DRY_RUN=0

usage() {
  sed -n '2,7p' "$0" | sed 's/^# \{0,1\}//'
  cat <<'EOF'

Options:
  --version VERSION       Release version
  --app-bundle DIRECTORY  flint.app bundle to package
  --out-dir DIRECTORY     Directory for the DMG
  --dry-run               Validate the bundle and print the hdiutil plan
EOF
}

die() {
  echo "build-dmg.sh: $*" >&2
  exit 1
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --version)
      [ "$#" -ge 2 ] || die "--version requires a value"
      VERSION="$2"
      shift 2
      ;;
    --app-bundle)
      [ "$#" -ge 2 ] || die "--app-bundle requires a value"
      APP_BUNDLE="$2"
      shift 2
      ;;
    --out-dir)
      [ "$#" -ge 2 ] || die "--out-dir requires a value"
      OUT_DIR="$2"
      shift 2
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      die "unknown argument: $1"
      ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd -P)"
APP_BUNDLE="${APP_BUNDLE:-$REPO_ROOT/apps/desktop/build/macos/Build/Products/Release/flint.app}"
OUT_DIR="${OUT_DIR:-$REPO_ROOT/dist}"
DMG_NAME="flint-${VERSION}-macos-arm64.dmg"
DMG_PATH="$OUT_DIR/$DMG_NAME"

python=python3
if [[ "${OS:-}" == Windows_NT ]]; then python=python; fi
"$python" "$REPO_ROOT/scripts/check-packaging-templates.py" --app-bundle "$APP_BUNDLE" --version="$VERSION"
[[ ! -L "$OUT_DIR" && ( ! -e "$OUT_DIR" || -d "$OUT_DIR" ) ]] || die "invalid output directory"
[[ ! -e "$DMG_PATH" && ! -L "$DMG_PATH" ]] || die "output already exists: $DMG_PATH"

echo "Plan: create $DMG_PATH from $APP_BUNDLE"
echo "  volume name: Flint $VERSION"
echo "  format: UDZO"

if [ "$DRY_RUN" -eq 1 ]; then
  exit 0
fi

case "$(uname -s)" in
  Darwin) ;;
  *)
    die "hdiutil is only available on macOS. Use --dry-run on this host to validate the layout."
    ;;
esac
command -v hdiutil >/dev/null 2>&1 || die "hdiutil is unavailable on this macOS host"
for binary in flint flint-daemon; do
  lipo -verify_arch arm64 "$APP_BUNDLE/Contents/MacOS/$binary" || die "missing arm64 slice in $binary"
done

mkdir -p "$OUT_DIR"
stage_dir="$(mktemp -d "${TMPDIR:-/tmp}/flint-dmg.XXXXXX")"
trap 'rm -rf -- "$stage_dir"' EXIT
ditto "$APP_BUNDLE" "$stage_dir/flint.app"
hdiutil create \
  -volname "Flint $VERSION" \
  -srcfolder "$stage_dir" \
  -format UDZO \
  "$DMG_PATH"

if command -v shasum >/dev/null 2>&1; then
  digest="$(shasum -a 256 "$DMG_PATH" | awk '{print $1}')"
elif command -v sha256sum >/dev/null 2>&1; then
  digest="$(sha256sum "$DMG_PATH" | awk '{print $1}')"
else
  die "DMG created, but neither shasum nor sha256sum is available"
fi
printf '%s  %s\n' "$digest" "$DMG_PATH"
