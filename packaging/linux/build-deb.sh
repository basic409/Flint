#!/usr/bin/env bash
# Build an amd64 Debian package for the Flint desktop and CLI binaries.
#
# Examples:
#   bash packaging/linux/build-deb.sh --version 0.1.0
#   bash packaging/linux/build-deb.sh --version 0.1.0 --binary-dir target/release --dry-run

set -euo pipefail

VERSION="0.1.0"
BINARY_DIR=""
OUT_DIR=""
DRY_RUN=0

usage() {
  sed -n '2,7p' "$0" | sed 's/^# \{0,1\}//'
  cat <<'EOF'

Options:
  --version VERSION       Debian package version
  --binary-dir DIRECTORY  Directory containing the flint binary
  --out-dir DIRECTORY     Directory for the package and staging tree
  --dry-run               Validate inputs and print the package layout
EOF
}

die() {
  echo "build-deb.sh: $*" >&2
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
PACKAGE_NAME="flint"
PACKAGE_ARCH="amd64"
PACKAGE_ROOT="$OUT_DIR/${PACKAGE_NAME}_${VERSION}_${PACKAGE_ARCH}"
DEB_PATH="$OUT_DIR/${PACKAGE_NAME}_${VERSION}_${PACKAGE_ARCH}.deb"

[ -d "$BINARY_DIR" ] || die "binary directory does not exist: $BINARY_DIR"
[ -f "$BINARY_DIR/flint" ] || die "missing binary: $BINARY_DIR/flint"
[ -f "$SCRIPT_DIR/flint.desktop" ] || die "missing desktop entry: $SCRIPT_DIR/flint.desktop"
[ -f "$SCRIPT_DIR/flint.svg" ] || die "missing icon: $SCRIPT_DIR/flint.svg"

if [ -e "$OUT_DIR" ] && [ ! -d "$OUT_DIR" ]; then
  die "output path is not a directory: $OUT_DIR"
fi

print_layout() {
  echo "Plan: build $DEB_PATH"
  echo "  $PACKAGE_ROOT/DEBIAN/control"
  echo "  $PACKAGE_ROOT/usr/bin/flint"
  if [ -f "$BINARY_DIR/flint-daemon" ]; then
    echo "  $PACKAGE_ROOT/usr/bin/flint-daemon"
  fi
  echo "  $PACKAGE_ROOT/usr/share/applications/flint.desktop"
  echo "  $PACKAGE_ROOT/usr/share/icons/hicolor/scalable/apps/flint.svg"
}

if [ "$DRY_RUN" -eq 1 ]; then
  print_layout
  exit 0
fi

if ! command -v dpkg-deb >/dev/null 2>&1; then
  echo "build-deb.sh: dpkg-deb is required to create a .deb package." >&2
  echo "Install the Debian package tools and run this command again." >&2
  exit 1
fi

mkdir -p "$OUT_DIR"
if [ -L "$PACKAGE_ROOT" ]; then
  die "refusing to replace a symbolic-link staging path: $PACKAGE_ROOT"
fi
if [ -e "$PACKAGE_ROOT" ]; then
  rm -rf -- "$PACKAGE_ROOT"
fi

mkdir -p \
  "$PACKAGE_ROOT/DEBIAN" \
  "$PACKAGE_ROOT/usr/bin" \
  "$PACKAGE_ROOT/usr/share/applications" \
  "$PACKAGE_ROOT/usr/share/icons/hicolor/scalable/apps"

cat > "$PACKAGE_ROOT/DEBIAN/control" <<EOF
Package: flint
Version: $VERSION
Section: devel
Priority: optional
Architecture: $PACKAGE_ARCH
Maintainer: basic409 <opensource@basic409.example>
Description: Flint local-first AI coding workbench
 Flint desktop application and command-line client.
EOF

install -m 0755 "$BINARY_DIR/flint" "$PACKAGE_ROOT/usr/bin/flint"
if [ -f "$BINARY_DIR/flint-daemon" ]; then
  install -m 0755 "$BINARY_DIR/flint-daemon" "$PACKAGE_ROOT/usr/bin/flint-daemon"
fi
install -m 0644 "$SCRIPT_DIR/flint.desktop" "$PACKAGE_ROOT/usr/share/applications/flint.desktop"
install -m 0644 "$SCRIPT_DIR/flint.svg" "$PACKAGE_ROOT/usr/share/icons/hicolor/scalable/apps/flint.svg"

dpkg-deb --build --root-owner-group "$PACKAGE_ROOT" "$DEB_PATH"

if command -v sha256sum >/dev/null 2>&1; then
  sha256sum "$DEB_PATH"
elif command -v shasum >/dev/null 2>&1; then
  shasum -a 256 "$DEB_PATH"
else
  echo "build-deb.sh: package created, but sha256sum/shasum is unavailable." >&2
fi
