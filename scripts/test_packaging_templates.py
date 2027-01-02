"""Offline release-template mutations and desktop staging tests."""

import configparser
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
        path.write_bytes(plistlib.dumps(fields, fmt=plistlib.FMT_BINARY))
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
            BASH, "--noprofile", "--norc", f"packaging/linux/build-{kind}.sh",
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

    def test_appdir_stages_complete_bundle_and_forwards_arguments(self):
        self.flutter_files()
        result = self.build("appdir")
        self.assertEqual(result.returncode, 0, result.stderr)
        stage = self.out / "Flint.AppDir"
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
        control = (stage / "DEBIAN/control").read_text(encoding="utf-8")
        self.assertIn("Version: 1.2.3~rc.1+build.7\n", control)
        self.assertTrue((stage / "usr/share/applications/flint.desktop").is_file())
        self.assertTrue((stage / "usr/lib/flint/lib/libapp.so").is_file())
        self.assertTrue((stage / "usr/lib/flint/data/icudtl.dat").is_file())


if __name__ == "__main__":
    unittest.main()
