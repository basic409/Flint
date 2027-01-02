#!/usr/bin/env python3
"""Validate release inputs offline, or check a built macOS bundle before staging it."""

from __future__ import annotations

import argparse
import configparser
import json
import os
from pathlib import Path
import plistlib
import re
import runpy
import stat
import sys
import xml.etree.ElementTree as ET
from xml.parsers.expat import ExpatError


ROOT = Path(__file__).resolve().parents[1]
RENDERER = runpy.run_path(str(ROOT / "packaging/render-manifests.py"))
RUNNER = Path("apps/desktop/macos/Runner")


def source(path: Path) -> str:
    text = path.read_bytes().decode("utf-8")
    if not text or any(not c.isprintable() and c != "\n" for c in text):
        raise ValueError(f"{path.name}: expected nonempty UTF-8 with LF endings")
    if "{{" in text or re.search(r"[0-9a-fA-F]{64}", text):
        raise ValueError(f"{path.name}: unexpected placeholder or digest")
    return text


def require_lines(path: Path, *required: str) -> None:
    text = re.sub(r"/\*.*?\*/", "", source(path), flags=re.S) if path.suffix == ".nsi" else source(path)
    lines = {line.strip() for line in text.splitlines()}
    for directive in required:
        if directive not in lines:
            raise ValueError(f"{path.name}: expected {directive}")


def check_manifests(directory: Path) -> None:
    version = "1.2.3-rc.1+build.7"
    names = RENDERER["release_names"](version)
    digests = RENDERER["resolve_digests"](names, None, {}, True)
    files = RENDERER["render"](version, digests, directory)
    RENDERER["verify"](files, version, names, digests)


def check_windows(root: Path) -> None:
    installer = root / "packaging/windows/flint.nsi"
    require_lines(
        installer, "Unicode true", "RequestExecutionLevel user",
        *(f"!ifndef {key}" for key in ("FLINT_VERSION", "OUTPUT_FILE", "BUNDLE_DIR", "PAYLOAD_LIST")),
        'Name "Flint ${FLINT_VERSION}"', 'OutFile "${OUTPUT_FILE}"', '!include "${PAYLOAD_LIST}"',
        r'File /r "${BUNDLE_DIR}\*"', r'WriteUninstaller "$INSTDIR\Uninstall.exe"',
        'WriteRegStr HKCU "${ARP}" "DisplayVersion" "${FLINT_VERSION}"',
        'WriteRegStr HKCU "${ARP}" "DisplayName" "Flint"',
        'WriteRegStr HKCU "${ARP}" "Publisher" "Flint"',
        r"""WriteRegStr HKCU "${ARP}" "DisplayIcon" '"$INSTDIR\flint.exe",0'""",
        r'CreateShortcut "$DESKTOP\Flint.lnk" "$INSTDIR\flint.exe"',
        r'CreateShortcut "$SMPROGRAMS\Flint.lnk" "$INSTDIR\flint.exe"',
    )
    require_lines(
        root / "scripts/package-release.ps1", '$BundleName = "Flint-v$Version-windows-x64"',
        "'flint.exe' = Join-Path $DesktopRelease 'flint.exe'",
        "'flint-daemon.exe' = Join-Path $RustRelease 'flint-daemon.exe'",
        "'bin/flint.exe' = Join-Path $RustRelease 'flint.exe'",
    )
    require_lines(root / "scripts/build-installer.ps1", '$setupName = "$bundleName-setup.exe"')
    icon = root / "apps/desktop/windows/runner/resources/app_icon.ico"
    if not icon.read_bytes().startswith(b"\x00\x00\x01\x00"):
        raise ValueError("invalid Windows application icon")


def check_linux(directory: Path) -> None:
    desktop = configparser.ConfigParser(interpolation=None, delimiters=("=",))
    desktop.optionxform = str
    desktop.read_string(source(directory / "flint.desktop"))
    if desktop.sections() != ["Desktop Entry"] or desktop.defaults():
        raise ValueError("flint.desktop: expected a single Desktop Entry")
    entry = desktop["Desktop Entry"]
    for key, expected in {
        "Type": "Application", "Version": "1.0", "Name": "Flint", "Exec": "flint",
        "TryExec": "flint", "Icon": "flint", "Terminal": "false",
        "StartupWMClass": "dev.flint.desktop",
    }.items():
        if entry.get(key) != expected:
            raise ValueError(f"flint.desktop: missing or inconsistent {key}")
    categories = entry.get("Categories", "")
    if "Development" not in categories.split(";") or not categories.endswith(";"):
        raise ValueError("flint.desktop: invalid Categories")

    svg = ET.fromstring(source(directory / (entry["Icon"] + ".svg")))
    ns = "{http://www.w3.org/2000/svg}"
    if svg.tag != ns + "svg" or not svg.get("viewBox") or svg.find(ns + "path") is None:
        raise ValueError("flint.svg: expected a scalable icon")

    for script, stage in (("build-appdir.sh", "$APPDIR"), ("build-deb.sh", "$PACKAGE_ROOT")):
        require_lines(
            directory / script, "set -euo pipefail",
            'source "$(dirname "${BASH_SOURCE[0]}")/desktop-bundle.sh"',
            'desktop_inputs "$@"', f'stage_desktop "{stage}"',
        )
    require_lines(
        directory / "desktop-bundle.sh",
        "umask 022",
        'install -m 0755 "$BINARY_DIR/flint" "$BINARY_DIR/flint-daemon" "$app/"',
        'cp -R "$BINARY_DIR/lib" "$BINARY_DIR/data" "$app/"',
        'find "$app/lib" "$app/data" -type d -exec chmod 0755 {} +',
        'find "$app/lib" "$app/data" -type f -exec chmod 0644 {} +',
        'ln -s ../lib/flint/flint "$root/usr/bin/flint"',
        'install -m 0644 "$SCRIPT_DIR/flint.desktop" "$root/usr/share/applications/flint.desktop"',
        'install -m 0644 "$SCRIPT_DIR/flint.svg" "$root/usr/share/icons/hicolor/scalable/apps/flint.svg"',
    )
    require_lines(
        directory / "build-appdir.sh", 'APPDIR="$OUT_DIR/Flint.AppDir"',
        'install -m 0644 "$SCRIPT_DIR/flint.desktop" "$APPDIR/flint.desktop"',
        'install -m 0644 "$SCRIPT_DIR/flint.svg" "$APPDIR/flint.svg"',
        'exec "$HERE/usr/lib/flint/flint" "$@"', 'chmod 0755 "$APPDIR/AppRun"',
    )
    require_lines(
        directory / "build-deb.sh", 'PACKAGE_ARCH="amd64"', "Package: flint",
        "Version: $DEB_VERSION", "Architecture: $PACKAGE_ARCH", "Depends: libgtk-3-0",
        'chmod 0644 "$PACKAGE_ROOT/DEBIAN/control"',
        'dpkg-deb --build --root-owner-group "$PACKAGE_ROOT" "$DEB_PATH"',
    )


class PlistDict(dict):
    def __setitem__(self, key, value):
        if key in self:
            raise ValueError("Info.plist: duplicate key")
        super().__setitem__(key, value)


def check_plist(path: Path, version: str | None = None) -> dict:
    try:
        plist = plistlib.loads(path.read_bytes(), dict_type=PlistDict)
    except (plistlib.InvalidFileException, ValueError, ExpatError) as exc:
        raise ValueError("invalid Info.plist") from exc
    if not isinstance(plist, dict):
        raise ValueError("Info.plist: expected a dictionary")
    fields = {"CFBundlePackageType": "APPL", "CFBundleDisplayName": "Flint"}
    if version is None:
        fields.update(
            CFBundleExecutable="$(EXECUTABLE_NAME)", CFBundleIdentifier="$(PRODUCT_BUNDLE_IDENTIFIER)",
            CFBundleName="$(PRODUCT_NAME)", CFBundleShortVersionString="$(FLUTTER_BUILD_NAME)",
            CFBundleVersion="$(FLUTTER_BUILD_NUMBER)", CFBundleIconFile="",
        )
    else:
        fields.update(
            CFBundleExecutable="flint", CFBundleIdentifier="dev.flint.desktop", CFBundleName="flint",
            CFBundleShortVersionString=version.partition("+")[0].partition("-")[0],
        )
        if not re.fullmatch(r"[0-9]+(?:\.[0-9]+){0,2}", str(plist.get("CFBundleVersion"))):
            raise ValueError("Info.plist: invalid CFBundleVersion")
    for field, expected in fields.items():
        if plist.get(field) != expected:
            raise ValueError(f"Info.plist: missing or inconsistent {field}")
    return plist


def check_macos(root: Path) -> None:
    runner = root / RUNNER
    check_plist(runner / "Info.plist")
    require_lines(runner / "Configs/AppInfo.xcconfig", "PRODUCT_NAME = flint",
                  "PRODUCT_BUNDLE_IDENTIFIER = dev.flint.desktop")
    project = (runner.parent / "Runner.xcodeproj/project.pbxproj").read_text(encoding="utf-8")
    if "ASSETCATALOG_COMPILER_APPICON_NAME = AppIcon;" not in project:
        raise ValueError("missing AppIcon build setting")
    icons = runner / "Assets.xcassets/AppIcon.appiconset"
    catalog = json.loads(source(icons / "Contents.json"), object_pairs_hook=RENDERER["unique_mapping"])
    images = catalog.get("images") if isinstance(catalog, dict) else None
    if not isinstance(images, list) or not images:
        raise ValueError("missing AppIcon images")
    for image in images:
        name = image.get("filename") if isinstance(image, dict) else None
        if not isinstance(name, str) or not re.fullmatch(r"app_icon_[0-9]+\.png", name):
            raise ValueError("invalid AppIcon filename")
        if not (icons / name).read_bytes().startswith(b"\x89PNG\r\n\x1a\n"):
            raise ValueError("invalid AppIcon image")
    require_lines(
        root / "packaging/macos/build-dmg.sh",
        'APP_BUNDLE="${APP_BUNDLE:-$REPO_ROOT/apps/desktop/build/macos/Build/Products/Release/flint.app}"',
        'DMG_NAME="flint-${VERSION}-macos-arm64.dmg"',
        'ditto "$APP_BUNDLE" "$stage_dir/payload/flint.app"',
        '--version="$VERSION" --out-dir "$OUT_DIR"',
        'codesign --verify --deep --strict "$stage_dir/payload/flint.app"',
        'codesign --sign "$identity" --timestamp=none "$stage_dir/$DMG_NAME"',
        'bash "$SCRIPT_DIR/verify-dmg.sh" --version "$VERSION" --out-dir "$stage_dir"',
    )
    require_lines(
        root / "packaging/macos/verify-dmg.sh", "set -euo pipefail",
        '--artifact-dir "$OUT_DIR" --desktop dmg --verify',
        'hdiutil verify "$DMG_PATH"', 'codesign --verify --strict "$DMG_PATH"',
    )


def check_payload(path: Path, app_root: Path | None = None) -> None:
    """Check everything copied by cp or ditto, including optional plugins."""
    info = path.lstat()
    if stat.S_ISLNK(info.st_mode):
        # macOS frameworks use relative links such as Versions/Current.
        if app_root and not path.readlink().anchor:
            try:
                target = path.resolve(strict=True)
            except (OSError, RuntimeError) as exc:
                raise ValueError(f"broken bundle link: {path.name}") from exc
            if target.is_relative_to(app_root):
                return
        raise ValueError(f"unsafe bundle link: {path.name}")
    if getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        raise ValueError(f"unexpected reparse point: {path.name}")
    if stat.S_ISDIR(info.st_mode):
        for child in path.iterdir():
            check_payload(child, app_root)
    elif not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
        raise ValueError(f"linked or special bundle file: {path.name}")


def check_bundle(bundle: Path, version: str) -> None:
    if bundle.suffix != ".app" or RENDERER["is_link"](bundle) or not bundle.is_dir():
        raise ValueError("expected a local .app directory")
    check_payload(bundle, bundle.resolve())
    contents = bundle / "Contents"
    for path in (contents, contents / "MacOS", contents / "Resources", contents / "Info.plist"):
        if path.is_symlink():
            raise ValueError("linked bundle input")
    if not (contents / "Info.plist").is_file():
        raise ValueError("expected a regular Info.plist")
    plist = check_plist(contents / "Info.plist", version)
    if plist.get("CFBundleIconFile") not in ("AppIcon", "AppIcon.icns"):
        raise ValueError("Info.plist: unexpected CFBundleIconFile")
    for name in ("MacOS/flint", "MacOS/flint-daemon", "Resources/AppIcon.icns"):
        path = contents / name
        if path.is_symlink() or not path.is_file() or not path.stat().st_size:
            raise ValueError(f"missing, empty or linked bundle file: {name}")
        if name.startswith("MacOS/") and not os.access(path, os.X_OK):
            raise ValueError(f"bundle file is not executable: {name}")


def check_staging(bundle: Path, output: Path, *, macos: bool) -> None:
    if RENDERER["is_link"](bundle) or not bundle.is_dir():
        raise ValueError("expected a local bundle directory")
    if RENDERER["is_link"](output) or (output.exists() and not output.is_dir()):
        raise ValueError("invalid output directory")
    # Copying into a source subtree would recursively package the staging area.
    sources = (bundle,) if macos else (bundle / "lib", bundle / "data")
    if not macos:
        for path in (bundle / "flint", bundle / "flint-daemon", *sources):
            if RENDERER["is_link"](path) or path.exists():
                check_payload(path)
    if any(output.resolve().is_relative_to(source.resolve()) for source in sources):
        raise ValueError("output directory overlaps the bundle payload")


def validate(root: Path) -> None:
    check_manifests(root / "packaging")
    check_windows(root)
    check_linux(root / "packaging/linux")
    check_macos(root)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    inputs = parser.add_mutually_exclusive_group()
    inputs.add_argument("--app-bundle", type=RENDERER["local_path"])
    inputs.add_argument("--binary-dir", type=RENDERER["local_path"])
    parser.add_argument("--out-dir", type=RENDERER["local_path"])
    parser.add_argument("--version", type=RENDERER["parse_version"])
    args = parser.parse_args()
    bundle = args.app_bundle or args.binary_dir
    if bool(bundle) != bool(args.version) or (args.out_dir and not bundle):
        parser.error("supply --version and a bundle together for a staging check")
    if args.binary_dir and not args.out_dir:
        parser.error("--binary-dir requires --out-dir")
    try:
        if args.out_dir:
            check_staging(bundle, args.out_dir, macos=bool(args.app_bundle))
        if args.app_bundle:
            check_bundle(args.app_bundle, args.version)
            print("OK: macOS application bundle")
        elif args.binary_dir:
            print("OK: Linux staging paths")
        else:
            validate(ROOT)
            print("OK: Winget, Scoop, Homebrew, NSIS, Linux desktop, AppDir, Debian and macOS templates")
    except (OSError, ValueError, configparser.Error, ET.ParseError) as exc:
        print(f"Packaging check failed: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
