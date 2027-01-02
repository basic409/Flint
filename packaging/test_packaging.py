from __future__ import annotations

import hashlib
import json
import os
import plistlib
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
PACKAGING = ROOT / "packaging"
RENDERER = PACKAGING / "render-manifests.py"
WORKFLOW = ROOT / ".github/workflows/release.yml"
WINGET = Path("winget/basic409.Flint.yaml")
SCOOP = Path("scoop/flint.json")
HOMEBREW = Path("homebrew/flint.rb")
TEMPLATE_FILES = (
    PACKAGING / "linux/flint.desktop",
    PACKAGING / "linux/flint.svg",
    PACKAGING / "linux/build-deb.sh",
    PACKAGING / "linux/build-appdir.sh",
    PACKAGING / "linux/desktop-bundle.sh",
    PACKAGING / "macos/build-dmg.sh",
    PACKAGING / "macos/verify-dmg.sh",
    PACKAGING / WINGET,
    PACKAGING / SCOOP,
    PACKAGING / HOMEBREW,
    RENDERER,
    PACKAGING / "release-checksums.py",
)
SHELL_FILES = (
    ROOT / "scripts/package-unix.sh",
    ROOT / "scripts/install.sh",
    PACKAGING / "linux/build-deb.sh",
    PACKAGING / "linux/build-appdir.sh",
    PACKAGING / "linux/desktop-bundle.sh",
    PACKAGING / "macos/build-dmg.sh",
    PACKAGING / "macos/verify-dmg.sh",
)


def find_bash() -> str | None:
    if os.name != "nt":
        return shutil.which("bash")
    # Avoid the Windows Subsystem for Linux launcher on machines with Git Bash.
    git = shutil.which("git")
    if git:
        bash = Path(git).parents[1] / "bin/bash.exe"
        if bash.is_file():
            return str(bash)
    return None


BASH = find_bash()
# The release steps run on Ubuntu. Git Bash also ships the GNU tools they use.
RELEASE_SHELL = BASH and (os.name == "nt" or shutil.which("sha256sum"))


class PackagingAssetsTest(unittest.TestCase):
    def test_cross_platform_templates(self) -> None:
        subprocess.run(
            [sys.executable, "scripts/check-packaging-templates.py"], cwd=ROOT, check=True
        )

    def test_templates_are_utf8_lf_and_free_of_illegal_controls(self) -> None:
        for path in TEMPLATE_FILES:
            self.assertTrue(path.is_file(), path)
            raw = path.read_bytes()
            self.assertNotIn(b"\r", raw, path)
            text = raw.decode("utf-8")
            for character in text:
                self.assertTrue(
                    ord(character) >= 32 or character == "\n",
                    f"illegal control character in {path}",
                )

    def test_scoop_json_is_valid(self) -> None:
        manifest = json.loads((PACKAGING / SCOOP).read_text(encoding="utf-8"))
        self.assertEqual(manifest["version"], "{{VERSION}}")
        self.assertEqual(manifest["hash"], "{{SHA256}}")
        self.assertIn("autoupdate", manifest)
        self.assertIn("url", manifest["autoupdate"])

    def test_winget_yaml_and_desktop_fields_are_complete(self) -> None:
        winget = (PACKAGING / WINGET).read_text(encoding="utf-8")
        self.assertEqual(winget.count("PackageIdentifier: basic409.Flint"), 3)
        self.assertEqual(winget.count('PackageVersion: "{{VERSION}}"'), 3)
        self.assertIn("DefaultLocale: en-US", winget)
        self.assertIn("PackageLocale: en-US", winget)
        self.assertIn("ManifestType: installer", winget)
        self.assertIn(
            "Flint-v{{VERSION}}-windows-x64-setup.exe",
            winget,
        )
        self.assertIn('InstallerSha256: "{{SHA256}}"', winget)

        desktop = (PACKAGING / "linux/flint.desktop").read_text(encoding="utf-8")
        fields = {
            line.split("=", 1)[0]
            for line in desktop.splitlines()
            if "=" in line and not line.startswith("#")
        }
        self.assertTrue(
            {
                "Type",
                "Name",
                "Exec",
                "Icon",
                "Terminal",
                "Categories",
            }.issubset(fields)
        )
        self.assertIn("Type=Application", desktop)
        self.assertIn("Exec=flint", desktop.splitlines())
        self.assertIn("Icon=flint", desktop)
        self.assertIn("Terminal=false", desktop)

    def test_no_literal_release_digests(self) -> None:
        sources = {WORKFLOW, *TEMPLATE_FILES, *PACKAGING.glob("*.py"), PACKAGING / "windows/flint.nsi"}
        for suffix in ("py", "sh", "ps1"):
            sources.update((ROOT / "scripts").glob(f"*.{suffix}"))
        for path in sources:
            self.assertNotRegex(path.read_bytes(), rb"[a-fA-F0-9]{64}", path)

    def test_all_shell_scripts_use_lf_and_strict_mode(self) -> None:
        for path in SHELL_FILES:
            data = path.read_bytes()
            self.assertNotIn(b"\r", data, path)
            self.assertIn(b"set -euo pipefail", data.splitlines(), path)

    @unittest.skipUnless(BASH, "requires Bash")
    def test_shell_syntax(self) -> None:
        for path in SHELL_FILES:
            with self.subTest(path=path):
                subprocess.run(
                    [BASH, "-n", path.relative_to(ROOT).as_posix()], cwd=ROOT, check=True
                )

    @unittest.skipUnless(BASH, "requires Bash")
    def test_desktop_dry_runs_validate_layout_without_writing(self) -> None:
        with tempfile.TemporaryDirectory(dir=PACKAGING) as tmp:
            inputs = Path(tmp).relative_to(ROOT)
            app = inputs / "flint.app"
            (app / "Contents/MacOS").mkdir(parents=True)
            for folder in (inputs, app / "Contents/MacOS"):
                for name in ("flint", "flint-daemon"):
                    file = folder / name
                    file.write_bytes(b"#!/bin/sh\nexit 0\n")
                    file.chmod(0o755)
            (app / "Contents/Resources").mkdir()
            (app / "Contents/Resources/AppIcon.icns").write_bytes(b"icns")
            (app / "Contents/Info.plist").write_bytes(plistlib.dumps({
                "CFBundleDisplayName": "Flint", "CFBundlePackageType": "APPL",
                "CFBundleName": "flint", "CFBundleExecutable": "flint",
                "CFBundleIdentifier": "dev.flint.desktop", "CFBundleIconFile": "AppIcon",
                "CFBundleShortVersionString": "1.2.3", "CFBundleVersion": "1",
            }))
            output = inputs / "out"
            for script, option, source, expected in (
                ("linux/build-deb.sh", "--binary-dir", inputs, "flint_1.2.3_amd64.deb"),
                ("linux/build-appdir.sh", "--binary-dir", inputs, "Flint.AppDir/AppRun"),
                ("macos/build-dmg.sh", "--app-bundle", app, "flint-1.2.3-macos-arm64.dmg"),
            ):
                with self.subTest(script=script):
                    result = subprocess.run(
                        [
                            BASH, f"packaging/{script}", "--dry-run", "--version", "1.2.3",
                            option, source.as_posix(), "--out-dir", output.as_posix(),
                        ],
                        cwd=ROOT,
                        capture_output=True,
                        text=True,
                    )
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIn(expected, result.stdout)
                    self.assertFalse(output.exists())


class ReleaseWorkflowTest(unittest.TestCase):
    version = "1.2.3-rc.1+build.7"
    platforms = {
        "windows-x64": (".zip", "-setup.exe"),
        "linux-x86_64": ("-cli.tar.gz",),
        "macos-arm64": ("-cli.tar.gz",),
    }

    @classmethod
    def setUpClass(cls) -> None:
        source = WORKFLOW.read_text(encoding="utf-8")
        try:
            import yaml
        except ImportError:
            result = subprocess.run(
                ["ruby", "-ryaml", "-rjson", "-e",
                 "puts JSON.generate(YAML.safe_load(STDIN.read, aliases: true))"],
                input=source, text=True, capture_output=True, check=True,
            )
            cls.workflow = json.loads(result.stdout)
        else:
            cls.workflow = yaml.safe_load(source)
        cls.jobs = cls.workflow["jobs"]

    def test_release_permissions_and_tag_gate(self) -> None:
        self.assertEqual(self.workflow["permissions"], {"contents": "read"})
        for name, job in self.jobs.items():
            rights = job.get("permissions", self.workflow["permissions"])
            self.assertEqual(rights, {"contents": "write" if name == "publish" else "read"})
            for step in job["steps"]:
                if step.get("uses", "").startswith("actions/checkout@"):
                    self.assertNotEqual(name, "publish")
                    self.assertIs(step["with"]["persist-credentials"], False)
        self.assertEqual(
            self.jobs["publish"]["if"],
            "github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')",
        )
        self.assertEqual(self.jobs["windows-x64"]["needs"], "prepare")
        self.assertIn("render-package-manifests", self.jobs["publish"]["needs"])

    def test_downloads_are_named_and_isolated(self) -> None:
        expected = {f"release-{platform}": f"builds/{platform}" for platform in self.platforms}
        uploads = [
            step["with"] for job in self.jobs.values() for step in job["steps"]
            if step.get("uses", "").startswith("actions/upload-artifact@")
        ]
        names = [upload["name"] for upload in uploads]
        self.assertEqual(len(names), len(set(names)))
        self.assertTrue(all(upload["if-no-files-found"] == "error" for upload in uploads))
        for name in ("render-package-manifests", "publish"):
            if name == "publish":
                expected["release-manifests"] = "verified"
            downloads = [
                step["with"] for step in self.jobs[name]["steps"]
                if step.get("uses", "").startswith("actions/download-artifact@")
            ]
            self.assertEqual(len(downloads), len(expected))
            self.assertEqual({step["name"]: step["path"] for step in downloads}, expected)
            self.assertTrue(expected.keys() <= set(names))

    def make_builds(self, root: Path) -> dict[str, bytes]:
        assets = {}
        for platform, suffixes in self.platforms.items():
            directory = root / "builds" / platform
            directory.mkdir(parents=True)
            lines = []
            for suffix in suffixes:
                name = f"Flint-v{self.version}-{platform}{suffix}"
                assets[name] = data = name.encode() + b"\r\n"
                (directory / name).write_bytes(data)
                lines.append(f"{hashlib.sha256(data).hexdigest()}  {name}")
            newline = "\r\n" if platform == "windows-x64" else "\n"
            (directory / f"SHA256SUMS-{platform}.txt").write_bytes(
                (newline.join(lines) + newline).encode()
            )
        return assets

    def run_step(self, job: str, prefix: str, root: Path) -> subprocess.CompletedProcess[str]:
        step = next(s for s in self.jobs[job]["steps"] if s.get("name", "").startswith(prefix))
        return subprocess.run(
            [BASH, "--noprofile", "--norc", "-c", step["run"]],
            cwd=root / step.get("working-directory", "."), env=dict(os.environ, VERSION=self.version),
            text=True, capture_output=True,
        )

    @unittest.skipUnless(RELEASE_SHELL, "requires Bash and sha256sum")
    def test_release_files_survive_staging_and_recheck(self) -> None:
        for job in ("render-package-manifests", "publish"):
            with self.subTest(job=job), tempfile.TemporaryDirectory(dir=PACKAGING) as tmp:
                root = Path(tmp)
                assets = self.make_builds(root)
                # A stray ZIP in a different artifact must not replace the Windows build.
                (root / "builds/linux-x86_64" / next(iter(assets))).write_bytes(b"other")
                result = self.run_step(job, "Stage only", root)
                self.assertEqual(result.returncode, 0, result.stderr)
                if job == "publish":
                    verified = root / "verified"
                    verified.mkdir()
                    name = f"Flint-v{self.version}-manifests.zip"
                    assets[name] = b"manifests"
                    (verified / name).write_bytes(assets[name])
                sums = "".join(
                    f"{hashlib.sha256(data).hexdigest()}  {name}\n"
                    for name, data in sorted(assets.items())
                ).encode()
                if job == "publish":
                    (verified / "SHA256SUMS.txt").write_bytes(sums)
                    result = self.run_step(job, "Recheck", root)
                    self.assertEqual(result.returncode, 0, result.stderr)
                staged = root / "release-artifacts"
                self.assertEqual((staged / "SHA256SUMS.txt").read_bytes(), sums)
                for name, data in assets.items():
                    self.assertEqual((staged / name).read_bytes(), data)

    @unittest.skipUnless(RELEASE_SHELL, "requires Bash and sha256sum")
    def test_publish_rejects_incomplete_final_checksums(self) -> None:
        with tempfile.TemporaryDirectory(dir=PACKAGING) as tmp:
            root = Path(tmp)
            self.make_builds(root)
            result = self.run_step("publish", "Stage only", root)
            self.assertEqual(result.returncode, 0, result.stderr)
            verified = root / "verified"
            verified.mkdir()
            (verified / f"Flint-v{self.version}-manifests.zip").write_bytes(b"manifests")
            shutil.copyfile(root / "release-artifacts/SHA256SUMS.txt", verified / "SHA256SUMS.txt")
            result = self.run_step("publish", "Recheck", root)
            self.assertNotEqual(result.returncode, 0)

    @unittest.skipUnless(RELEASE_SHELL, "requires Bash and sha256sum")
    def test_staging_rejects_invalid_fragments_and_assets(self) -> None:
        for case in ("missing", "empty", "changed", "path", "extra"):
            with self.subTest(case=case), tempfile.TemporaryDirectory(dir=PACKAGING) as tmp:
                root = Path(tmp)
                assets = self.make_builds(root)
                directory = root / "builds/windows-x64"
                archive = directory / next(iter(assets))
                sums = directory / "SHA256SUMS-windows-x64.txt"
                if case == "missing":
                    archive.unlink()
                elif case == "empty":
                    archive.write_bytes(b"")
                elif case == "changed":
                    archive.write_bytes(b"changed")
                elif case == "path":
                    sums.write_bytes(sums.read_bytes().replace(b"  Flint", b"  ../Flint"))
                else:
                    sums.write_bytes(sums.read_bytes() * 2)
                result = self.run_step("render-package-manifests", "Stage only", root)
                self.assertNotEqual(result.returncode, 0)


class ManifestRendererTest(unittest.TestCase):
    version = "1.2.3-rc.1+build.7"
    suffixes = (
        "windows-x64-setup.exe", "windows-x64.zip",
        "macos-arm64-cli.tar.gz", "linux-x86_64-cli.tar.gz",
    )

    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory(dir=PACKAGING)
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.output = self.root / "rendered"
        self.sums = self.root / "SHA256SUMS.txt"
        self.names = [f"Flint-v{self.version}-{suffix}" for suffix in self.suffixes]
        self.lines = [f"{letter * 64}  {name}" for letter, name in zip("abcd", self.names)]
        self.write_sums(self.lines)
        self.renderer = RENDERER

    def write_sums(self, lines: list[str]) -> None:
        self.sums.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")

    def run_renderer(self, *arguments: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, str(self.renderer), "--output-dir", str(self.output), *arguments],
            cwd=ROOT, text=True, capture_output=True,
        )

    def render(self, *arguments: str) -> subprocess.CompletedProcess[str]:
        return self.run_renderer(
            "--version", self.version, "--checksums-file", str(self.sums),
            "--verify-output", *arguments,
        )

    def assert_rejected(self, result: subprocess.CompletedProcess[str], reason: str) -> None:
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(reason, result.stderr)
        self.assertNotIn("Traceback", result.stderr)
        self.assertFalse(self.output.exists())

    def change_template(self, path: Path, before: str, after: str) -> None:
        # Run the real command against an isolated copy of the affected templates.
        self.renderer = self.root / RENDERER.name
        shutil.copyfile(RENDERER, self.renderer)
        for template in (WINGET, SCOOP, HOMEBREW):
            destination = self.root / template
            destination.parent.mkdir(exist_ok=True)
            text = (PACKAGING / template).read_text(encoding="utf-8")
            if template == path:
                self.assertIn(before, text)
                text = text.replace(before, after, 1)
            destination.write_text(text, encoding="utf-8", newline="\n")

    def test_template_only_dry_run(self) -> None:
        result = self.run_renderer("--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Dry run OK", result.stdout)
        self.assertFalse(self.output.exists())

    def test_verified_dry_run_does_not_write(self) -> None:
        result = self.render("--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(self.output.exists())

    def test_version_is_required_for_release(self) -> None:
        self.assert_rejected(self.run_renderer("--checksums-file", str(self.sums)), "--version")

    def test_build_preflight_needs_no_templates_or_yaml_parser(self) -> None:
        script = self.root / RENDERER.name
        shutil.copyfile(RENDERER, script)
        for version, valid in ((self.version, True), ("1.2.3\nextra", False)):
            result = subprocess.run(
                [sys.executable, "-S", str(script), "--version", version, "--check-version"],
                cwd=self.root, text=True, capture_output=True,
            )
            self.assertEqual(result.returncode == 0, valid, result.stderr)
        self.assert_rejected(self.render("--check-version"), "--check-version")

    def test_invalid_versions(self) -> None:
        for version in (
            "../bad", "v1.2.3", "abc", "1.2", "01.2.3", "1.2.3-01",
            "1.2.3-a..b", "1.2.3\n", "1.2.3+" + "x" * 59,
            '1.2.3-"', "1.2.3-#{version}", "1.2.3-$name", "1.2.3: tag",
            "1.2.3\\dir", "1.2.3-α", f"0.{2**64}.0",
        ):
            with self.subTest(version=version):
                result = self.run_renderer("--version", version, "--dry-run")
                self.assert_rejected(result, "version")

    def test_verified_output_uses_exact_urls_versions_and_hashes(self) -> None:
        # Re-render from a published checksum file that includes the manifest archive.
        archive = f"Flint-v{self.version}-manifests.zip"
        self.write_sums(["f" * 64 + "  " + archive, *reversed(self.lines)])
        result = self.render()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Verified output", result.stdout)
        winget, scoop, brew = [
            (self.output / path).read_text(encoding="utf-8") for path in (WINGET, SCOOP, HOMEBREW)
        ]
        for path in (WINGET, SCOOP, HOMEBREW):
            data = (self.output / path).read_bytes()
            self.assertNotIn(b"{{", data)
            self.assertNotIn(b"\r", data)
        base = f"https://github.com/basic409/Flint/releases/download/v{self.version}/"
        self.assertEqual(winget.count(f'PackageVersion: "{self.version}"'), 3)
        self.assertIn(f'InstallerUrl: "{base}{self.names[0]}"', winget)
        self.assertIn('InstallerSha256: "' + "a" * 64 + '"', winget)
        manifest = json.loads(scoop)
        self.assertEqual(manifest["version"], self.version)
        self.assertEqual(manifest["url"], base + self.names[1])
        self.assertEqual(manifest["hash"], "b" * 64)
        self.assertEqual(manifest["extract_dir"], self.names[1].removesuffix(".zip"))
        self.assertIn(f'version "{self.version}"', brew)
        for name, letter in zip(self.names[2:], "cd"):
            self.assertIn(f'url "{base}{name}"\n    sha256 "{letter * 64}"', brew)
        self.assertNotIn(".dmg", brew)

    def test_legacy_checksums_option(self) -> None:
        result = self.run_renderer("--version", self.version, "--checksums", str(self.sums))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((self.output / WINGET).is_file())

    def test_bom_crlf_blank_lines_binary_marker_and_uppercase(self) -> None:
        lines = ["", "A" * 64 + " *./" + self.names[0], *self.lines[1:], ""]
        self.sums.write_bytes("\r\n".join(lines).encode("utf-8-sig"))
        result = self.render()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("a" * 64, (self.output / WINGET).read_text(encoding="utf-8"))

    def test_missing_platform_or_installer_is_an_error(self) -> None:
        for index, name in enumerate(self.names):
            with self.subTest(name=name):
                self.write_sums(self.lines[:index] + self.lines[index + 1:])
                self.assert_rejected(self.render("--dry-run"), name)

    def test_wrong_version_or_nested_file_cannot_supply_hash(self) -> None:
        for wrong in (self.names[0].replace(self.version, "0.0.1"), "bundle/" + self.names[0]):
            with self.subTest(wrong=wrong):
                self.write_sums(["a" * 64 + "  " + wrong, *self.lines[1:]])
                self.assert_rejected(self.render(), self.names[0])

    def test_empty_checksum_file_does_not_select_sample_digests(self) -> None:
        self.write_sums([])
        self.assert_rejected(self.render("--dry-run"), "missing SHA256")

    def test_duplicate_checksum_even_with_dot_prefix(self) -> None:
        self.write_sums([*self.lines, "f" * 64 + "  ./" + self.names[0]])
        self.assert_rejected(self.render(), "duplicate checksum")

    def test_bad_checksum_entries_are_rejected(self) -> None:
        for line in (
            "a" * 63 + "  name", "x" * 64 + "  name", "a" * 64,
            "b" * 64 + "  ../other", "b" * 64 + " *",
            "a" * 65 + "  name", "a" * 64 + "  /absolute", "a" * 64 + "  C:\\file",
            "a" * 64 + "  name\0", "a" * 64 + "  name\rmore", "a" * 64 + "  name ",
            "a" * 64 + "  name\u2028", "a" * 64 + "  name extra", "a" * 64 + "  *name",
        ):
            with self.subTest(entry=line[-12:]):
                self.write_sums([*self.lines, line])
                self.assert_rejected(self.render(), "line 5")

    def test_only_text_or_binary_checksum_separators(self) -> None:
        for separator in (" ", "\t", "\u00a0", "   ", " **"):
            with self.subTest(separator=separator):
                self.write_sums(["a" * 64 + separator + self.names[0], *self.lines[1:]])
                self.assert_rejected(self.render(), "line 1")

    def test_invalid_utf8_in_checksums(self) -> None:
        self.sums.write_bytes(self.sums.read_bytes() + b"\xff")
        self.assert_rejected(self.render(), "decode")

    def test_explicit_digest_overrides_checksum_file(self) -> None:
        result = self.render("--windows-zip-sha256", "E" * 64)
        self.assertEqual(result.returncode, 0, result.stderr)
        scoop = json.loads((self.output / SCOOP).read_text(encoding="utf-8"))
        self.assertEqual(scoop["hash"], "e" * 64)

    def test_all_explicit_digests_without_file(self) -> None:
        result = self.run_renderer(
            "--version", "1.2.3", "--verify-output",
            "--windows-installer-sha256", "a" * 64, "--windows-zip-sha256", "b" * 64,
            "--macos-cli-sha256", "c" * 64, "--linux-cli-sha256", "d" * 64,
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_invalid_explicit_digest(self) -> None:
        self.assert_rejected(self.render("--macos-cli-sha256", "bad"), "hexadecimal")

    def test_output_requires_digests(self) -> None:
        self.assert_rejected(self.run_renderer("--version", "1.2.3"), "missing SHA256")

    def test_partial_override_dry_run_requires_other_digests(self) -> None:
        result = self.run_renderer(
            "--dry-run", "--version", self.version, "--windows-installer-sha256", "a" * 64
        )
        self.assert_rejected(result, self.names[1])

    def test_verify_rejects_unknown_placeholder(self) -> None:
        self.change_template(SCOOP, "workbench", "{{extra}}")
        self.assert_rejected(self.render(), "placeholder")

    def test_verify_rejects_invalid_yaml(self) -> None:
        self.change_template(WINGET, "Tags:", "Tags: [")
        self.assert_rejected(self.render(), "YAML")

    def test_verify_rejects_invalid_json(self) -> None:
        self.change_template(SCOOP, '"hash":', '"hash"')
        self.assert_rejected(self.render(), "JSON")

    def test_verify_rejects_invalid_ruby(self) -> None:
        self.change_template(HOMEBREW, "  end", "  en")
        self.assert_rejected(self.render(), "Ruby")

    def test_verify_rejects_duplicate_mapping_keys(self) -> None:
        for path, key, duplicate in (
            (WINGET, "    InstallerUrl:", "    InstallerUrl: other\n    InstallerUrl:"),
            (SCOOP, '"hash":', '"hash": "other", "hash":'),
        ):
            with self.subTest(path=path):
                self.change_template(path, key, duplicate)
                self.assert_rejected(self.render(), "duplicate manifest key")

    def test_verify_rejects_unexpected_installer_behavior(self) -> None:
        for path, before, after, reason in (
            (WINGET, "Silent: /S", "Silent: /other", "InstallerSwitches"),
            (SCOOP, '"bin":', '"pre_install": "extra", "bin":', "unexpected"),
            (SCOOP, '"bin/flint.exe"', '"other.exe"', "bin"),
            (SCOOP, '"MIT"', "NaN", "JSON"),
            (HOMEBREW, "Flint command", "#{version} command", "Ruby"),
        ):
            with self.subTest(path=path, before=before):
                self.change_template(path, before, after)
                self.assert_rejected(self.render(), reason)

    def test_verified_output_rejects_stale_files_before_writing(self) -> None:
        extra = self.output / "homebrew/stale.rb"
        extra.parent.mkdir(parents=True)
        extra.touch()
        result = self.render()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unexpected file", result.stderr)
        self.assertFalse((self.output / WINGET).exists())
        self.assertTrue(extra.is_file())

    def test_output_cannot_overwrite_a_linked_file(self) -> None:
        target = self.output / SCOOP
        target.parent.mkdir(parents=True)
        # Keep the input list independent so verification reaches the output check.
        original = self.root / "existing-file"
        original.write_bytes(b"preserve")
        target.hardlink_to(original)
        result = self.render()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unsafe output", result.stderr)
        self.assertEqual(original.read_bytes(), b"preserve")
        self.assertFalse((self.output / WINGET).exists())

    def test_verify_checks_each_winget_document_version(self) -> None:
        self.change_template(WINGET, 'PackageVersion: "{{VERSION}}"', 'PackageVersion: "0.0.1"')
        self.assert_rejected(self.render(), "PackageVersion")

    def test_verify_rejects_mismatched_scoop_download(self) -> None:
        self.change_template(SCOOP, "Flint-v{{VERSION}}", "flint-{{VERSION}}")
        self.assert_rejected(self.render(), "url")

    def test_verify_rejects_homebrew_platform_mixup(self) -> None:
        self.change_template(HOMEBREW, "macos-arm64-cli", "linux-x86_64-cli")
        self.assert_rejected(self.render(), "URL")

    def test_verify_rejects_swapped_hashes_in_valid_ruby(self) -> None:
        self.change_template(HOMEBREW, "LINUX_CLI", "TEMP")
        formula = self.root / HOMEBREW
        source = formula.read_text(encoding="utf-8")
        swapped = source.replace("MACOS_CLI", "LINUX_CLI").replace("TEMP", "MACOS_CLI")
        formula.write_text(swapped, encoding="utf-8", newline="\n")
        self.assert_rejected(self.render(), "SHA256")


if __name__ == "__main__":
    unittest.main()
