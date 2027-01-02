"""Offline release-template mutations and desktop staging tests."""

import configparser
import hashlib
import os
from pathlib import Path
import plistlib
import runpy
import shutil
import subprocess
import tempfile
import unittest
from xml.etree.ElementTree import ParseError


SCRIPTS = Path(__file__).resolve().parent
ROOT = SCRIPTS.parent
PACKAGING = ROOT / "packaging"
checker = runpy.run_path(str(SCRIPTS / "check-packaging-templates.py"))
renderer = checker["RENDERER"]
BASH = runpy.run_path(str(PACKAGING / "test_packaging.py"))["BASH"]


def macos_bundle(app):
    contents = app / "Contents"
    for name in ("MacOS/flint", "MacOS/flint-daemon", "Resources/AppIcon.icns"):
        file = contents / name
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_bytes(b"fixture")
        file.chmod(0o755)
    fields = {
        "CFBundleDisplayName": "Flint", "CFBundlePackageType": "APPL",
        "CFBundleName": "flint", "CFBundleExecutable": "flint",
        "CFBundleIdentifier": "dev.flint.desktop", "CFBundleIconFile": "AppIcon.icns",
        "CFBundleShortVersionString": "1.2.3", "CFBundleVersion": "7",
    }
    (contents / "Info.plist").write_bytes(plistlib.dumps(fields, fmt=plistlib.FMT_BINARY))
    return fields


class TemplateTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(dir=SCRIPTS)
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.directory = self.root / "packaging"

    def change(self, name, old, new):
        path = self.directory / name
        path.parent.mkdir(parents=True, exist_ok=True)
        text = (PACKAGING / name).read_text(encoding="utf-8")
        self.assertIn(old, text)
        path.write_text(text.replace(old, new, 1), encoding="utf-8", newline="\n")

    def test_repository_templates(self):
        checker["validate"](ROOT)

    @unittest.skipUnless(BASH, "requires Bash")
    def test_packaging_script_syntax(self):
        for path in sorted(PACKAGING.glob("*/*.sh")):
            with self.subTest(path=path.name):
                source = path.read_bytes()
                self.assertNotIn(b"\r", source)
                self.assertIn(b"set -euo pipefail", source.splitlines())
                subprocess.run([BASH, "-n", path.relative_to(ROOT).as_posix()], cwd=ROOT, check=True)
        for path in PACKAGING.glob("*.py"):
            compile(path.read_bytes(), str(path), "exec")

    def test_bad_manifests(self):
        for key in ("WINGET", "SCOOP", "HOMEBREW"):
            path = renderer[key]
            (self.directory / path.parent).mkdir(parents=True)
            shutil.copyfile(PACKAGING / path, self.directory / path)
        for key, old, new, error in (
            ("WINGET", "Tags:", "Tags: [", "YAML"),
            ("WINGET", "Scope: user", "Scope: user\nScope: machine", "duplicate"),
            ("WINGET", "Scope: user", "Scope: machine", "Scope"),
            ("WINGET", "Publisher: basic409", "Publisher:", "Publisher"),
            ("WINGET", "License: MIT", "License: false", "License"),
            ("WINGET", "ShortDescription:", "ShortDescription: #", "ShortDescription"),
            ("WINGET", "PackageVersion: \"{{VERSION}}\"", 'PackageVersion: "1.2.3-rc.1+build.7"', "PackageVersion"),
            ("WINGET", "{{SHA256}}", "{{HASH}}", "placeholder"),
            ("WINGET", "Silent: /S", "Silent: /wrong", "InstallerSwitches"),
            ("SCOOP", '"url":', '"url"', "JSON"),
            ("SCOOP", '"bin":', '"bin": [], "bin":', "duplicate"),
            ("SCOOP", '"license": "MIT"', '"license": null', "license"),
            ("SCOOP", "bin/flint.exe", "flint.exe", "bin"),
            ("SCOOP", "Flint-v$version", "Flint-v{{VERSION}}", "url"),
            ("SCOOP", "{{SHA256}}", "e" * 64, "literal SHA256"),
            ("HOMEBREW", 'version "{{VERSION}}"', 'version "1.2.3-rc.1+build.7"', "version"),
            ("HOMEBREW", "bin/flint-daemon", "bin/daemon", "Ruby"),
            ("HOMEBREW", "MACOS_CLI_SHA256", "LINUX_CLI_SHA256", "SHA256"),
            ("HOMEBREW", "on_linux do", "on_linux", "Ruby"),
        ):
            with self.subTest(key=key, case=old):
                path = renderer[key]
                self.change(path, old, new)
                with self.assertRaisesRegex(ValueError, error):
                    checker["check_manifests"](self.directory)
                shutil.copyfile(PACKAGING / path, self.directory / path)

    def test_desktop_icon_and_execution_contract(self):
        linux = self.directory / "linux"
        shutil.copytree(PACKAGING / "linux", linux)
        for filename, old, new in (
            ("flint.desktop", "Exec=flint", "Exec=flint %U"),
            ("flint.desktop", "Icon=flint", "Icon=other"),
            ("flint.desktop", "Icon=flint", "Icon=flint\nIcon=flint"),
            ("flint.desktop", "Type=Application", "type=Application"),
            ("flint.desktop", "Development;", ""),
            ("flint.svg", "<svg ", "<broken "),
            ("build-appdir.sh", "$HERE/usr/lib/flint/flint", "$HERE/usr/lib/flint/other"),
            ("build-appdir.sh", '"$APPDIR/flint.svg"', '"$APPDIR/Flint.svg"'),
            ("build-deb.sh", "Version: $DEB_VERSION", "Version: 0.1.0"),
            ("desktop-bundle.sh", 'cp -R', '# cp -R'),
            ("desktop-bundle.sh", 'install -m 0644 "$SCRIPT_DIR/flint.svg"', 'install -m 0644 "other.svg"'),
        ):
            with self.subTest(filename=filename, change=new):
                self.change("linux/" + filename, old, new)
                with self.assertRaises((ValueError, configparser.Error, ParseError)):
                    checker["check_linux"](linux)
                shutil.copyfile(PACKAGING / "linux" / filename, linux / filename)

    def test_installer_paths_and_version(self):
        for old, new in (
            ("RequestExecutionLevel user", "RequestExecutionLevel admin"),
            ('"DisplayVersion" "${FLINT_VERSION}"', '"DisplayVersion" "0.1.0"'),
            (r'"$INSTDIR\flint.exe",0', r'"$INSTDIR\bin\flint.exe",0'),
            (r'CreateShortcut "$DESKTOP', r';CreateShortcut "$DESKTOP'),
        ):
            with self.subTest(old=old):
                self.change("windows/flint.nsi", old, new)
                with self.assertRaisesRegex(ValueError, "flint.nsi"):
                    checker["check_windows"](self.root)

    def test_plist_template_keys_and_build_placeholders(self):
        source = (ROOT / checker["RUNNER"] / "Info.plist").read_text(encoding="utf-8")
        path = self.root / "Info.plist"
        for old, new in (
            ("$(FLUTTER_BUILD_NAME)", "1.2.3"),
            ("$(EXECUTABLE_NAME)", "Flint"),
            ("$(FLUTTER_BUILD_NUMBER)", "$(FLUTTER_BUILD_NAME)"),
            ("CFBundleIdentifier", "CFBundleDisplayName"),
            ("<dict>", "<array>"),
        ):
            with self.subTest(old=old):
                path.write_text(source.replace(old, new), encoding="utf-8")
                with self.assertRaisesRegex(ValueError, "Info.plist"):
                    checker["check_plist"](path)

    def test_resolved_plist_and_payload(self):
        app = self.root / "flint.app"
        contents = app / "Contents"
        path = contents / "Info.plist"
        fields = macos_bundle(app)
        checker["check_bundle"](app, "1.2.3-rc.1+build.7")
        for key, wrong in (
            ("CFBundleVersion", "$(FLUTTER_BUILD_NUMBER)"),
            ("CFBundleShortVersionString", "1.2.2"),
            ("CFBundleExecutable", "Flint"),
            ("CFBundleIconFile", "Missing.icns"),
        ):
            with self.subTest(key=key):
                path.write_bytes(plistlib.dumps({**fields, key: wrong}))
                with self.assertRaisesRegex(ValueError, key):
                    checker["check_bundle"](app, "1.2.3")
        path.write_bytes(plistlib.dumps(fields))
        (contents / "MacOS/flint-daemon").unlink()
        with self.assertRaisesRegex(ValueError, "flint-daemon"):
            checker["check_bundle"](app, "1.2.3")

    def test_app_framework_links_must_stay_in_the_bundle(self):
        app = self.root / "flint.app"
        macos_bundle(app)
        framework = app / "Contents/Frameworks/Plugin.framework"
        versions = framework / "Versions"
        (versions / "A").mkdir(parents=True)
        current = versions / "Current"
        try:
            current.symlink_to("A", target_is_directory=True)
        except OSError as exc:
            self.skipTest(f"directory symlinks unavailable: {exc}")
        checker["check_bundle"](app, "1.2.3")
        current.unlink()
        current.symlink_to(os.path.relpath(self.root, versions), target_is_directory=True)
        with self.assertRaisesRegex(ValueError, "unsafe bundle link"):
            checker["check_bundle"](app, "1.2.3")

    def test_bundle_payload_rejects_hardlinks_in_optional_assets(self):
        external = self.root / "original"
        external.write_bytes(b"fixture")
        for macos in (True, False):
            bundle = self.root / ("flint.app" if macos else "bundle")
            if macos:
                macos_bundle(bundle)
            assets = bundle / ("Contents/Resources" if macos else "data")
            assets.mkdir(exist_ok=True, parents=True)
            (assets / "extra").hardlink_to(external)
            with self.assertRaisesRegex(ValueError, "linked or special"):
                if macos:
                    checker["check_bundle"](bundle, "1.2.3")
                else:
                    checker["check_staging"](bundle, self.root / "out", macos=False)


@unittest.skipUnless(BASH, "requires Bash")
class LinuxStagingTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(dir=SCRIPTS)
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).relative_to(ROOT)
        self.bundle = self.root / "test bundle"
        self.out = self.root / "out"
        self.bundle.mkdir()
        for name in ("flint", "flint-daemon"):
            binary = self.bundle / name
            binary.write_bytes(b'#!/bin/sh\nprintf "%s\\n" "$@"\n')
            binary.chmod(0o755)

    def flutter_files(self):
        for name in ("lib/libflutter_linux_gtk.so", "lib/libapp.so", "lib/plugin.so",
                     "data/icudtl.dat", "data/flutter_assets/AssetManifest.bin"):
            path = self.bundle / name
            path.parent.mkdir(exist_ok=True, parents=True)
            path.write_bytes(name.encode())

    def build(self, kind, *options, version="1.2.3-rc.1+build.7"):
        return subprocess.run([
            BASH, "--noprofile", "--norc", "-c", 'umask 077; exec bash "$@"', "stage",
            f"packaging/linux/build-{kind}.sh",
            "--binary-dir", self.bundle.as_posix(), "--out-dir", self.out.as_posix(),
            "--version", version, *options,
        ], cwd=ROOT, capture_output=True, text=True)

    def test_headless_validation_cannot_stage_an_incomplete_desktop(self):
        for kind in ("appdir", "deb"):
            with self.subTest(kind=kind):
                self.assertEqual(self.build(kind, "--dry-run").returncode, 0)
                self.assertNotEqual(self.build(kind).returncode, 0)
                self.assertNotEqual(self.build(kind, "--dry-run", version="1.0").returncode, 0)
                self.assertFalse(self.out.exists())
        self.flutter_files()
        (self.bundle / "data/icudtl.dat").write_bytes(b"")
        self.assertNotEqual(self.build("appdir", "--dry-run").returncode, 0)
        self.assertFalse(self.out.exists())

    def test_invalid_staging_paths_do_not_modify_the_bundle(self):
        self.flutter_files()
        for output in (self.bundle / "data/out", self.bundle / "lib", self.out / "../other"):
            with self.subTest(output=output):
                result = self.build("appdir", "--out-dir", output.as_posix())
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse((output / "Flint.AppDir").exists())
        self.assertFalse(self.out.exists())

    def check_modes(self, stage):
        if os.name == "posix":
            for path in [stage, *stage.rglob("*")]:
                if not path.is_symlink():
                    executable = path.is_dir() or path.name in ("AppRun", "flint", "flint-daemon")
                    self.assertEqual(path.stat().st_mode & 0o7777, 0o755 if executable else 0o644, path)

    def test_appdir_stages_complete_bundle_and_forwards_arguments(self):
        self.flutter_files()
        (self.bundle / "lib/plugin.so").chmod(0o777)
        (self.bundle / "data/icudtl.dat").chmod(0o600)
        result = self.build("appdir")
        self.assertEqual(result.returncode, 0, result.stderr)
        stage = self.out / "Flint.AppDir"
        self.check_modes(stage)
        for name in ("flint.desktop", "flint.svg"):
            self.assertEqual((stage / name).read_bytes(), (PACKAGING / "linux" / name).read_bytes())
        for path in self.bundle.rglob("*"):
            if path.is_file():
                installed = stage / "usr/lib/flint" / path.relative_to(self.bundle)
                self.assertEqual(installed.read_bytes(), path.read_bytes())
        self.assertTrue((stage / "usr/bin/flint").is_file())
        result = subprocess.run(
            [BASH, "-c", """bash "$1" "one two" '*'""", "launch", (stage / "AppRun").as_posix()],
            cwd=ROOT, text=True, capture_output=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "one two\n*\n")
        (stage / "keep").touch()
        self.assertNotEqual(self.build("appdir").returncode, 0)
        self.assertTrue((stage / "keep").exists())

    def test_debian_stage_and_prerelease_ordering(self):
        self.flutter_files()
        # Exercise the actual staging script without a Debian toolchain.
        # A shell function checks the packager arguments, no .deb is built.
        result = subprocess.run([
            BASH, "--noprofile", "--norc", "-c",
            'dpkg-deb() { [[ "$1" == --build && "$2" == --root-owner-group && "$4" == "$3.deb" ]] '
            '&& printf fixture > "$4"; }; source packaging/linux/build-deb.sh "$@"',
            "stage", "--binary-dir", self.bundle.as_posix(), "--out-dir", self.out.as_posix(),
            "--version", "1.2.3-rc.1+build.7",
        ], cwd=ROOT, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        stage = self.out / "flint_1.2.3-rc.1+build.7_amd64"
        self.check_modes(stage)
        checksum = self.out / (stage.name + ".deb.sha256")
        self.assertEqual(checksum.read_bytes(), f"{hashlib.sha256(b'fixture').hexdigest()}  {stage.name}.deb\n".encode())
        control = (stage / "DEBIAN/control").read_text(encoding="utf-8")
        self.assertIn("Version: 1.2.3~rc.1+build.7\n", control)
        self.assertTrue((stage / "usr/share/applications/flint.desktop").is_file())
        self.assertTrue((stage / "usr/lib/flint/lib/libapp.so").is_file())
        self.assertTrue((stage / "usr/lib/flint/data/icudtl.dat").is_file())


@unittest.skipUnless(BASH, "requires Bash")
class DiskImageTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(dir=SCRIPTS)
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).relative_to(ROOT)
        self.app = self.root / "input files/flint.app"
        macos_bundle(self.app)
        self.out = self.root / "disk images"
        self.dmg = self.out / "flint-1.2.3-macos-arm64.dmg"
        self.log = self.root / "tools.log"
        # Keep the real staging, checksum and verification scripts. Replace only
        # the native Apple commands, including those in the child Bash process.
        for tool, body in {
            "uname": "echo Darwin",
            "lipo": '[[ "$1" == -verify_arch && "$2" == arm64 && -f "$3" ]]',
            "ditto": 'cp -R "$1" "$2"',
            "hdiutil": '''
if [[ "$1" == create ]]; then
  [[ "$3" == "Flint 1.2.3" && -d "$5/flint.app" && "$7" == UDZO ]]
  printf image > "$8"
else
  [[ "$1" == verify && -s "$2" && "$FAIL_TOOL" != verify ]]
fi''',
            "codesign": '''
if [[ "$1" == --sign ]]; then
  [[ "$2" == "Local Test" && "$3" == --timestamp=none && -s "$4" && "$FAIL_TOOL" != sign ]]
  printf signed >> "$4"
else
  [[ "$1" == --verify && -e "${!#}" && "$FAIL_TOOL" != signature ]]
fi''',
        }.items():
            path = self.root / tool
            program = '#!/usr/bin/env bash\nset -euo pipefail\necho "${0##*/} $*" >> "$TOOL_LOG"\n'
            path.write_bytes((program + body + "\n").encode())
            path.chmod(0o755)

    def invoke(self, action="build", *options, identity="", fail=""):
        args = ["--app-bundle", self.app.as_posix()] if action == "build" else []
        return subprocess.run([
            BASH, "--noprofile", "--norc", "-c", 'export PATH="$PWD/$1:$PATH"; shift; exec bash "$@"',
            "test", self.root.as_posix(), f"packaging/macos/{action}-dmg.sh",
            "--version", "1.2.3", "--out-dir", self.out.as_posix(), *args, *options,
        ], env={**os.environ, "TOOL_LOG": self.log.as_posix(), "FAIL_TOOL": fail,
                "FLINT_MACOS_SIGN_IDENTITY": identity}, cwd=ROOT, capture_output=True, text=True)

    def test_community_image_and_checksum_before_native_verification(self):
        result = self.invoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Skipping signing", result.stdout)
        self.assertEqual(self.dmg.read_bytes(), b"image")
        log = self.log.read_text()
        self.assertEqual(log.count("lipo -verify_arch arm64"), 2)
        self.assertIn("hdiutil verify", log)
        self.assertNotIn("codesign", log)
        self.dmg.write_bytes(b"changed")
        result = self.invoke("verify")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("SHA256 mismatch", result.stderr)
        self.assertEqual(self.log.read_text(), log)

    def test_signed_image_hashes_final_bytes_and_can_be_checked_separately(self):
        result = self.invoke(identity="Local Test")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.dmg.read_bytes(), b"imagesigned")
        log = self.log.read_text()
        self.assertLess(log.index("codesign --verify --deep"), log.index("hdiutil create"))
        self.assertLess(log.index("codesign --sign"), log.index("hdiutil verify"))
        self.assertIn("codesign --verify --strict", log)
        result = self.invoke("verify", "--require-signature", fail="signature")
        self.assertNotEqual(result.returncode, 0)

    def test_failed_signing_and_verification_leave_no_image(self):
        for tool in ("sign", "verify", "signature"):
            with self.subTest(tool=tool):
                result = self.invoke(identity="Local Test", fail=tool)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(list(self.out.iterdir()), [])

    def test_dry_run_and_invalid_inputs_never_start_native_tools(self):
        result = self.invoke("build", "--dry-run", identity="Local Test")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("sign the image", result.stdout)
        for identity in ("--help", " ", "invalid\nidentity"):
            self.assertNotEqual(self.invoke(identity=identity).returncode, 0)
        for options in (("--version", "1.2.3/other"), ("--out-dir", self.app.as_posix()),
                        ("--app-bundle", ""), ("--version",), ("--out-dir", "--dry-run")):
            with self.subTest(options=options):
                self.assertNotEqual(self.invoke("build", *options).returncode, 0)
        self.assertFalse(self.out.exists())
        self.assertFalse(self.log.exists())


if __name__ == "__main__":
    unittest.main()
