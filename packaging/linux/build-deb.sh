#!/usr/bin/env bash
# Build an amd64 Debian package from the Linux Flutter desktop bundle.
set -euo pipefail

source "$(dirname "${BASH_SOURCE[0]}")/desktop-bundle.sh"
desktop_inputs "$@"
PACKAGE_ARCH="amd64"
PACKAGE_ROOT="$OUT_DIR/flint_${VERSION}_${PACKAGE_ARCH}"
DEB_PATH="$PACKAGE_ROOT.deb"
for path in "$DEB_PATH" "$DEB_PATH.sha256"; do
  [[ ! -e "$path" && ! -L "$path" ]] || die "output already exists: $path"
done
if [[ "$DRY_RUN" == 0 ]] && ! command -v dpkg-deb >/dev/null 2>&1; then
  die "dpkg-deb is required to create a .deb package"
fi

echo "Plan: build $DEB_PATH"
echo "  $PACKAGE_ROOT/DEBIAN/control"
stage_desktop "$PACKAGE_ROOT"
if [ "$DRY_RUN" -eq 1 ]; then exit 0; fi

# Debian sorts '~' before the stable version. Keep the workflow filename
# unchanged and avoid interpreting hyphens as Debian revision separators.
DEB_VERSION="${VERSION%%+*}"
DEB_VERSION="${DEB_VERSION/-/\~}"
if [[ "$VERSION" == *+* ]]; then DEB_VERSION+="+${VERSION#*+}"; fi
DEB_VERSION="${DEB_VERSION//-/.}"
mkdir "$PACKAGE_ROOT/DEBIAN"
cat > "$PACKAGE_ROOT/DEBIAN/control" <<EOF
Package: flint
Version: $DEB_VERSION
Section: devel
Priority: optional
Architecture: $PACKAGE_ARCH
Maintainer: basic409 <opensource@basic409.example>
Depends: libgtk-3-0
Description: Flint desktop coding workbench
 Flutter desktop application with its local daemon.
EOF
chmod 0644 "$PACKAGE_ROOT/DEBIAN/control"

dpkg-deb --build --root-owner-group "$PACKAGE_ROOT" "$DEB_PATH"
chmod 0644 "$DEB_PATH"
"$PYTHON" "$SCRIPT_DIR/../release-checksums.py" --version "$VERSION" --artifact-dir "$OUT_DIR" --desktop deb
