#!/usr/bin/env bash
# Build the Flint arm64 macOS disk image.
#
# Examples:
#   bash packaging/macos/build-dmg.sh --version 0.1.0 --app-bundle build/macos/Flint.app
#   bash packaging/macos/build-dmg.sh --version 0.1.0 --app-bundle build/macos/Flint.app --dry-run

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
  --app-bundle DIRECTORY  Flint.app bundle to package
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

if [[ ! "$VERSION" =~ ^[A-Za-z0-9][A-Za-z0-9._+-]{0,63}$ ]]; then
  die "invalid version string: $VERSION"
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd -P)"
APP_BUNDLE="${APP_BUNDLE:-$REPO_ROOT/apps/desktop/build/macos/Build/Products/Release/Flint.app}"
OUT_DIR="${OUT_DIR:-$REPO_ROOT/dist}"
DMG_NAME="flint-${VERSION}-macos-arm64.dmg"
DMG_PATH="$OUT_DIR/$DMG_NAME"

case "$APP_BUNDLE" in
  *.app) ;;
  *) die "--app-bundle must point to a .app bundle: $APP_BUNDLE" ;;
esac
[ -d "$APP_BUNDLE" ] || die "app bundle does not exist: $APP_BUNDLE"
[ -f "$APP_BUNDLE/Contents/Info.plist" ] || die "missing app bundle file: Contents/Info.plist"
[ -d "$APP_BUNDLE/Contents/MacOS" ] || die "missing app bundle directory: Contents/MacOS"

if ! find "$APP_BUNDLE/Contents/MacOS" -type f -print -quit | grep -q .; then
  die "Contents/MacOS does not contain an executable payload"
fi
if [ -e "$OUT_DIR" ] && [ ! -d "$OUT_DIR" ]; then
  die "output path is not a directory: $OUT_DIR"
fi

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

mkdir -p "$OUT_DIR"
stage_dir="$(mktemp -d "${TMPDIR:-/tmp}/flint-dmg.XXXXXX")"
trap 'rm -rf -- "$stage_dir"' EXIT
ditto "$APP_BUNDLE" "$stage_dir/Flint.app"
hdiutil create \
  -volname "Flint $VERSION" \
  -srcfolder "$stage_dir" \
  -format UDZO \
  -ov \
  "$DMG_PATH"

if command -v shasum >/dev/null 2>&1; then
  digest="$(shasum -a 256 "$DMG_PATH" | awk '{print $1}')"
elif command -v sha256sum >/dev/null 2>&1; then
  digest="$(sha256sum "$DMG_PATH" | awk '{print $1}')"
else
  die "DMG created, but neither shasum nor sha256sum is available"
fi
printf '%s  %s\n' "$digest" "$DMG_PATH"
