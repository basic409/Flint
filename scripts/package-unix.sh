#!/usr/bin/env bash
# Build and package a self-contained Linux / macOS headless bundle
# (flint-daemon + flint CLI + install.sh + docs) and record its SHA-256.
#
# Examples:
#   bash scripts/package-unix.sh --version 0.1.0-alpha
#   bash scripts/package-unix.sh --version 0.1.0-alpha --skip-build
#   bash scripts/package-unix.sh --version 0.1.0-alpha --validate-only

set -euo pipefail
unset CDPATH
umask 022

VERSION="0.1.0-alpha"
SKIP_BUILD=0
VALIDATE_ONLY=0
TARGET=""

while [ $# -gt 0 ]; do
  case "$1" in
    --version)
      VERSION="${2:-}"
      shift 2
      ;;
    --target)
      if [[ ! "${2:-}" =~ ^[a-zA-Z0-9_]+(-[a-zA-Z0-9_]+)+$ ]]; then
        echo "Expected a Rust target triple." >&2
        exit 2
      fi
      TARGET="${2:-}"
      shift 2
      ;;
    --skip-build)
      SKIP_BUILD=1
      shift
      ;;
    --validate-only)
      VALIDATE_ONLY=1
      shift
      ;;
    -h|--help)
      sed -n '2,8p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

if [[ ! "$VERSION" =~ ^[A-Za-z0-9][A-Za-z0-9._+-]{0,63}$ ]]; then
  echo "Invalid version string: $VERSION" >&2
  exit 2
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
DIST_DIR="$REPO_ROOT/dist"

raw_os="$(uname -s)"
case "$raw_os" in
  Linux)  OS_TAG="linux" ;;
  Darwin) OS_TAG="macos" ;;
  *)
    echo "Unsupported Unix OS: $raw_os" >&2
    exit 1
    ;;
esac

raw_arch="$(uname -m)"
case "$raw_arch" in
  x86_64|amd64)  ARCH_TAG="x86_64" ;;
  arm64|aarch64)
    if [ "$OS_TAG" = "macos" ]; then
      ARCH_TAG="arm64"
    else
      ARCH_TAG="aarch64"
    fi
    ;;
  *)
    echo "Unsupported CPU architecture: $raw_arch" >&2
    exit 1
    ;;
esac

BUNDLE_NAME="Flint-v${VERSION}-${OS_TAG}-${ARCH_TAG}-cli"
ARCHIVE_NAME="${BUNDLE_NAME}.tar.gz"
ARCHIVE_PATH="$DIST_DIR/$ARCHIVE_NAME"
SUMS_PATH="$DIST_DIR/SHA256SUMS.txt"
if [[ -L "$DIST_DIR" ]]; then
  echo "Refusing a linked dist directory." >&2
  exit 1
fi
for path in "$ARCHIVE_PATH" "$SUMS_PATH"; do
  if [[ -L "$path" || ( -e "$path" && ! -f "$path" ) ]]; then
    echo "Expected a regular release file: $path" >&2
    exit 1
  fi
done

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum < "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 < "$1" | awk '{print $1}'
  else
    echo "Neither sha256sum nor shasum is available." >&2
    exit 1
  fi
}

# Match the complete name, never a suffix or the last of several duplicates.
read_sums() {
  LC_ALL=C awk -v name="$ARCHIVE_NAME" -v mode="$1" '
    NR == 1 { sub(/^\357\273\277/, "") }
    { sub(/\r$/, "") }
    !length { next }
    {
      hash = substr($0, 1, 64)
      file = substr($0, 67)
      sub(/^\.\//, "", file)
      if (length(hash) != 64 || hash ~ /[^0-9a-fA-F]/ || substr($0, 65, 2) !~ /^ [ *]$/ ||
          file !~ /^[a-zA-Z0-9][a-zA-Z0-9._+-]*$/ || file ~ /\.$/ || seen[tolower(file)]++ ||
          (file != name && tolower(file) == tolower(name))) {
        print "Invalid or duplicate SHA256SUMS.txt entry" > "/dev/stderr"
        exit 1
      }
      if (file == name && mode == "verify") print tolower(hash)
      if (file != name && mode == "keep") print tolower(hash) "  " file
    }
  ' "$SUMS_PATH"
}

validate_archive() {
  if [ ! -f "$ARCHIVE_PATH" ] || [ ! -s "$ARCHIVE_PATH" ]; then
    echo "Missing or empty archive: $ARCHIVE_PATH" >&2
    exit 1
  fi
  if [ ! -f "$SUMS_PATH" ]; then
    echo "Missing checksum manifest: $SUMS_PATH" >&2
    exit 1
  fi
  local actual expected
  actual="$(sha256_file "$ARCHIVE_PATH")"
  expected="$(read_sums verify)"
  if [ -z "$expected" ] || [ "$actual" != "$expected" ]; then
    echo "SHA-256 mismatch for $ARCHIVE_NAME" >&2
    exit 1
  fi

  local listing
  listing="$(tar -tzf "$ARCHIVE_PATH")"
  for req in \
    "${BUNDLE_NAME}/bin/flint" \
    "${BUNDLE_NAME}/bin/flint-daemon" \
    "${BUNDLE_NAME}/install.sh" \
    "${BUNDLE_NAME}/LICENSE" \
    "${BUNDLE_NAME}/README.md" \
    "${BUNDLE_NAME}/SECURITY.md"
  do
    if ! printf '%s\n' "$listing" | grep -Fxq "$req"; then
      echo "Archive is missing required entry: $req" >&2
      exit 1
    fi
  done
  echo "Validated $ARCHIVE_NAME (SHA256 ${actual:0:8})."
}

if [ "$VALIDATE_ONLY" -eq 1 ]; then
  validate_archive
  exit 0
fi

TARGET_DIR="$REPO_ROOT/target"
if [[ -n "$TARGET" ]]; then TARGET_DIR+="/$TARGET"; fi
BIN_DIR="$TARGET_DIR/release"
if [[ -L "$REPO_ROOT/target" || -L "$TARGET_DIR" || -L "$BIN_DIR" ]]; then
  echo "Refusing a linked build directory." >&2
  exit 1
fi

if [ "$SKIP_BUILD" -eq 0 ]; then
  echo "Building path-remapped Rust binaries (flint-daemon & flint CLI)..."
  sep=$'\x1f'
  export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=${HOME}=/user${sep}--remap-path-prefix=${REPO_ROOT}=/flint"
  if [ -n "$TARGET" ]; then
    (cd "$REPO_ROOT" && cargo build --release --locked --target "$TARGET" -p flint-daemon -p flint-cli)
  else
    (cd "$REPO_ROOT" && cargo build --release --locked -p flint-daemon -p flint-cli)
  fi
fi

for bin in flint flint-daemon; do
  if [[ ! -f "$BIN_DIR/$bin" || ! -s "$BIN_DIR/$bin" || ! -x "$BIN_DIR/$bin" || -L "$BIN_DIR/$bin" ]]; then
    echo "Missing compiled binary: $BIN_DIR/$bin" >&2
    exit 1
  fi
done

mkdir -p "$DIST_DIR"
# Keep staging private and never remove a pre-existing release directory.
work="$(mktemp -d "$DIST_DIR/.flint-cli.XXXXXX")"
trap 'rm -rf -- "$work"' EXIT
STAGE_DIR="$work/$BUNDLE_NAME"
mkdir -p "$STAGE_DIR/bin"

install -m 0755 "$BIN_DIR/flint" "$STAGE_DIR/bin/flint"
install -m 0755 "$BIN_DIR/flint-daemon" "$STAGE_DIR/bin/flint-daemon"
install -m 0755 "$REPO_ROOT/scripts/install.sh" "$STAGE_DIR/install.sh"
install -m 0644 "$REPO_ROOT/LICENSE" "$STAGE_DIR/LICENSE"
install -m 0644 "$REPO_ROOT/README.md" "$STAGE_DIR/README.md"
install -m 0644 "$REPO_ROOT/SECURITY.md" "$STAGE_DIR/SECURITY.md"

tmp_archive="$work/$ARCHIVE_NAME"
tar -czf "$tmp_archive" -C "$work" "$BUNDLE_NAME"
digest="$(sha256_file "$tmp_archive")"
tmp_sums="$work/SHA256SUMS.txt"
if [ -f "$SUMS_PATH" ]; then
  read_sums keep > "$tmp_sums"
fi
printf '%s  %s\n' "$digest" "$ARCHIVE_NAME" >> "$tmp_sums"
LC_ALL=C sort -k2,2 -o "$tmp_sums" "$tmp_sums"
mv -f "$tmp_archive" "$ARCHIVE_PATH"
mv -f "$tmp_sums" "$SUMS_PATH"

validate_archive
