#!/usr/bin/env bash
# Build the Flint arm64 macOS disk image.
#
# Examples:
#   bash packaging/macos/build-dmg.sh --version 0.1.0
#   bash packaging/macos/build-dmg.sh --version 0.1.0 --app-bundle build/macos/flint.app --dry-run

set -euo pipefail
unset CDPATH
umask 022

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

Set FLINT_MACOS_SIGN_IDENTITY to check the app signature and sign the DMG.
The application must already be signed by the macOS build in this mode.
EOF
}

die() {
  echo "build-dmg.sh: $*" >&2
  exit 1
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --version|--app-bundle|--out-dir)
      [[ -n "${2:-}" && "$2" != -* ]] || die "$1 requires a value"
      case "$1" in
        --version) VERSION="$2" ;;
        --app-bundle) APP_BUNDLE="$2" ;;
        --out-dir) OUT_DIR="$2" ;;
      esac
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
"$python" "$REPO_ROOT/scripts/check-packaging-templates.py" --app-bundle "$APP_BUNDLE" \
  --version="$VERSION" --out-dir "$OUT_DIR"
for path in "$DMG_PATH" "$DMG_PATH.sha256"; do
  [[ ! -e "$path" && ! -L "$path" ]] || die "output already exists: $path"
done

echo "Plan: create $DMG_PATH from $APP_BUNDLE"
echo "  volume name: Flint $VERSION"
echo "  format: UDZO"
identity="${FLINT_MACOS_SIGN_IDENTITY:-}"
if [[ -n "$identity" ]]; then
  [[ "$identity" != -* && "$identity" =~ [^[:space:]] && ! "$identity" =~ [[:cntrl:]] ]] \
    || die "invalid FLINT_MACOS_SIGN_IDENTITY"
  echo "  verify the signed app, sign the image and verify its signature"
else
  echo "  FLINT_MACOS_SIGN_IDENTITY is unset. Skipping signing for a community build."
fi
echo "  verify SHA256 and run hdiutil verify"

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
stage_dir="$(mktemp -d "$OUT_DIR/.flint-dmg.XXXXXX")"
trap 'rm -rf -- "$stage_dir"' EXIT
mkdir "$stage_dir/payload"
ditto "$APP_BUNDLE" "$stage_dir/payload/flint.app"
# Preserve executable framework binaries, drop special bits and group/world writes.
find "$stage_dir/payload" -type d -exec chmod 0755 {} +
find "$stage_dir/payload" -type f -perm -0100 -exec chmod 0755 {} +
find "$stage_dir/payload" -type f ! -perm -0100 -exec chmod 0644 {} +
chmod 0644 "$stage_dir/payload/flint.app/Contents/"{Info.plist,Resources/AppIcon.icns}
if [[ -n "$identity" ]]; then
  codesign --verify --deep --strict "$stage_dir/payload/flint.app"
fi
hdiutil create \
  -volname "Flint $VERSION" \
  -srcfolder "$stage_dir/payload" \
  -format UDZO \
  "$stage_dir/$DMG_NAME"

if [[ -n "$identity" ]]; then
  codesign --sign "$identity" --timestamp=none "$stage_dir/$DMG_NAME"
fi
chmod 0644 "$stage_dir/$DMG_NAME"
"$python" "$SCRIPT_DIR/../release-checksums.py" --version "$VERSION" --artifact-dir "$stage_dir" --desktop dmg
bash "$SCRIPT_DIR/verify-dmg.sh" --version "$VERSION" --out-dir "$stage_dir"
mv "$stage_dir/$DMG_NAME" "$stage_dir/$DMG_NAME.sha256" "$OUT_DIR/"
echo "Created $DMG_PATH and $DMG_PATH.sha256"
