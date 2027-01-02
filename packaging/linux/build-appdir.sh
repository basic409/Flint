#!/usr/bin/env bash
# Build the standard Flint.AppDir layout used by AppImage tooling.
#
# Examples:
#   bash packaging/linux/build-appdir.sh --version 0.1.0
#   bash packaging/linux/build-appdir.sh --binary-dir target/release --dry-run

set -euo pipefail

VERSION="0.1.0"
BINARY_DIR=""
OUT_DIR=""
DRY_RUN=0

usage() {
  sed -n '2,7p' "$0" | sed 's/^# \{0,1\}//'
  cat <<'EOF'

Options:
  --version VERSION       Version recorded in the build plan
  --binary-dir DIRECTORY  Directory containing the flint binary
  --out-dir DIRECTORY     Directory for Flint.AppDir
  --dry-run               Validate inputs and print the AppDir layout
EOF
}

die() {
  echo "build-appdir.sh: $*" >&2
  exit 1
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --version)
      [ "$#" -ge 2 ] || die "--version requires a value"
      VERSION="$2"
      shift 2
      ;;
    --binary-dir)
      [ "$#" -ge 2 ] || die "--binary-dir requires a value"
      BINARY_DIR="$2"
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
BINARY_DIR="${BINARY_DIR:-$REPO_ROOT/target/release}"
OUT_DIR="${OUT_DIR:-$REPO_ROOT/dist}"
APPDIR="$OUT_DIR/Flint.AppDir"

[ -d "$BINARY_DIR" ] || die "binary directory does not exist: $BINARY_DIR"
[ -f "$BINARY_DIR/flint" ] || die "missing binary: $BINARY_DIR/flint"
[ -f "$SCRIPT_DIR/flint.desktop" ] || die "missing desktop entry: $SCRIPT_DIR/flint.desktop"
[ -f "$SCRIPT_DIR/flint.svg" ] || die "missing icon: $SCRIPT_DIR/flint.svg"
[ ! -e "$OUT_DIR" ] || [ -d "$OUT_DIR" ] || die "output path is not a directory: $OUT_DIR"

echo "Plan: create $APPDIR for Flint $VERSION"
echo "  $APPDIR/AppRun"
echo "  $APPDIR/usr/bin/flint"
if [ -f "$BINARY_DIR/flint-daemon" ]; then
  echo "  $APPDIR/usr/bin/flint-daemon"
fi
echo "  $APPDIR/usr/share/applications/flint.desktop"
echo "  $APPDIR/usr/share/icons/hicolor/scalable/apps/flint.svg"

if [ "$DRY_RUN" -eq 1 ]; then
  exit 0
fi

mkdir -p "$OUT_DIR"
if [ -L "$APPDIR" ]; then
  die "refusing to replace a symbolic-link AppDir: $APPDIR"
fi
if [ -e "$APPDIR" ]; then
  rm -rf -- "$APPDIR"
fi
mkdir -p \
  "$APPDIR/usr/bin" \
  "$APPDIR/usr/share/applications" \
  "$APPDIR/usr/share/icons/hicolor/scalable/apps"

install -m 0755 "$BINARY_DIR/flint" "$APPDIR/usr/bin/flint"
if [ -f "$BINARY_DIR/flint-daemon" ]; then
  install -m 0755 "$BINARY_DIR/flint-daemon" "$APPDIR/usr/bin/flint-daemon"
fi
install -m 0644 "$SCRIPT_DIR/flint.desktop" "$APPDIR/usr/share/applications/flint.desktop"
install -m 0644 "$SCRIPT_DIR/flint.svg" "$APPDIR/usr/share/icons/hicolor/scalable/apps/flint.svg"

cat > "$APPDIR/AppRun" <<'EOF'
#!/usr/bin/env sh
set -eu
HERE="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)"
exec "$HERE/usr/bin/flint" "$@"
EOF
chmod 0755 "$APPDIR/AppRun"

echo "Created $APPDIR"
