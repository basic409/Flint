#!/usr/bin/env bash
# Build the Flint.AppDir input for AppImage tooling.
set -euo pipefail

source "$(dirname "${BASH_SOURCE[0]}")/desktop-bundle.sh"
desktop_inputs "$@"
APPDIR="$OUT_DIR/Flint.AppDir"

echo "Plan: create $APPDIR for Flint $VERSION"
echo "  $APPDIR/AppRun"
echo "  $APPDIR/flint.desktop"
echo "  $APPDIR/flint.svg"
stage_desktop "$APPDIR"
if [ "$DRY_RUN" -eq 1 ]; then exit 0; fi

# AppImage tools look for the desktop entry and matching icon at the root.
install -m 0644 "$SCRIPT_DIR/flint.desktop" "$APPDIR/flint.desktop"
install -m 0644 "$SCRIPT_DIR/flint.svg" "$APPDIR/flint.svg"
cat > "$APPDIR/AppRun" <<'EOF'
#!/usr/bin/env sh
set -eu
HERE="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)"
exec "$HERE/usr/lib/flint/flint" "$@"
EOF
chmod 0755 "$APPDIR/AppRun"
echo "Created $APPDIR"
