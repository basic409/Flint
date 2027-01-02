#!/usr/bin/env bash
# Shared by the AppDir and Debian packagers. The Flutter runner locates
# its daemon, lib/ and data/ relative to the real executable.
set -euo pipefail
unset CDPATH
umask 022

die() {
  echo "${0##*/}: $*" >&2
  exit 1
}

desktop_inputs() {
  SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
  REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd -P)"
  VERSION="0.1.0"
  BINARY_DIR="$REPO_ROOT/apps/desktop/build/linux/x64/release/bundle"
  OUT_DIR="$REPO_ROOT/dist"
  DRY_RUN=0
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --version|--binary-dir|--out-dir)
        [[ -n "${2:-}" && "$2" != -* ]] || die "$1 requires a value"
        case "$1" in
          --version) VERSION="$2" ;;
          --binary-dir) BINARY_DIR="$2" ;;
          --out-dir) OUT_DIR="$2" ;;
        esac
        shift 2 ;;
      --dry-run) DRY_RUN=1; shift ;;
      -h|--help)
        echo "Usage: $0 [--version VERSION] [--binary-dir BUNDLE] [--out-dir DIRECTORY] [--dry-run]"
        echo "Use the complete Flutter release bundle. A CLI/daemon pair supports layout checks only."
        exit 0 ;;
      *) die "unknown argument: $1" ;;
    esac
  done

  local file
  PYTHON=python3
  if [[ "${OS:-}" == Windows_NT ]]; then PYTHON=python; fi
  "$PYTHON" "$REPO_ROOT/scripts/check-packaging-templates.py" --version="$VERSION" \
    --binary-dir "$BINARY_DIR" --out-dir "$OUT_DIR"
  for file in "$SCRIPT_DIR/flint.desktop" "$SCRIPT_DIR/flint.svg" \
              "$BINARY_DIR/flint" "$BINARY_DIR/flint-daemon"; do
    [[ -f "$file" && -s "$file" && ! -L "$file" ]] || die "missing, empty or linked file: $file"
  done

  if [[ "$DRY_RUN" == 1 && ! -e "$BINARY_DIR/lib" && ! -e "$BINARY_DIR/data" ]]; then
    echo "Headless layout check only. A desktop build requires Flutter lib/ and data/."
    return
  fi
  for file in lib/libflutter_linux_gtk.so lib/libapp.so data/icudtl.dat data/flutter_assets/AssetManifest.bin; do
    [[ -f "$BINARY_DIR/$file" && -s "$BINARY_DIR/$file" ]] || die "missing Flutter file: $file"
  done
  local unexpected
  unexpected="$(find "$BINARY_DIR/lib" "$BINARY_DIR/data" ! -type f ! -type d -print -quit)"
  [[ -z "$unexpected" ]] || die "linked or special file in Flutter bundle"
}

stage_desktop() {
  local root="$1" app="$1/usr/lib/flint"
  [[ ! -e "$root" && ! -L "$root" ]] || die "use a clean staging directory: $root"
  echo "  $root/usr/bin/flint -> ../lib/flint/flint"
  echo "  $app/{flint,flint-daemon,lib/,data/}"
  echo "  $root/usr/share/applications/flint.desktop"
  echo "  $root/usr/share/icons/hicolor/scalable/apps/flint.svg"
  if [ "$DRY_RUN" -eq 1 ]; then return; fi

  mkdir -p "$OUT_DIR"
  mkdir "$root"
  mkdir -p "$app" "$root/usr/bin" "$root/usr/share/applications" \
    "$root/usr/share/icons/hicolor/scalable/apps"
  install -m 0755 "$BINARY_DIR/flint" "$BINARY_DIR/flint-daemon" "$app/"
  cp -R "$BINARY_DIR/lib" "$BINARY_DIR/data" "$app/"
  # Flutter build permissions vary with the builder's umask.
  find "$app/lib" "$app/data" -type d -exec chmod 0755 {} +
  find "$app/lib" "$app/data" -type f -exec chmod 0644 {} +
  ln -s ../lib/flint/flint "$root/usr/bin/flint"
  install -m 0644 "$SCRIPT_DIR/flint.desktop" "$root/usr/share/applications/flint.desktop"
  install -m 0644 "$SCRIPT_DIR/flint.svg" "$root/usr/share/icons/hicolor/scalable/apps/flint.svg"
}
