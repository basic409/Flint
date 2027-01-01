from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
PACKAGING = ROOT / "packaging"
RENDERER = PACKAGING / "render-manifests.py"
WINGET = Path("winget/basic409.Flint.yaml")
SCOOP = Path("scoop/flint.json")
HOMEBREW = Path("homebrew/flint.rb")
TEMPLATE_FILES = (
    PACKAGING / "linux/flint.desktop",
    PACKAGING / "linux/flint.svg",
    PACKAGING / "linux/build-deb.sh",
    PACKAGING / "linux/build-appdir.sh",
    PACKAGING / "macos/build-dmg.sh",
    PACKAGING / WINGET,
    PACKAGING / SCOOP,
    PACKAGING / HOMEBREW,
    RENDERER,
)
SHELL_FILES = (
    ROOT / "scripts/package-unix.sh",
    ROOT / "scripts/install.sh",
    PACKAGING / "linux/build-deb.sh",
    PACKAGING / "linux/build-appdir.sh",
    PACKAGING / "macos/build-dmg.sh",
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


class PackagingAssetsTest(unittest.TestCase):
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
        self.assertIn("Exec=flint %U", desktop)
        self.assertIn("Icon=flint", desktop)
        self.assertIn("Terminal=false", desktop)

    def test_all_shell_scripts_use_lf(self) -> None:
        for path in SHELL_FILES:
            self.assertNotIn(b"\r", path.read_bytes(), path)

    @unittest.skipUnless(BASH, "requires Bash")
    def test_shell_syntax(self) -> None:
        for path in SHELL_FILES:
            with self.subTest(path=path):
                subprocess.run(
                    [BASH, "-n", path.relative_to(ROOT).as_posix()], cwd=ROOT, check=True
                )

    @unittest.skipUnless(BASH, "requires Bash")
    def test_desktop_dry_runs_validate_layout_without_writing(self) -> None:
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            inputs = Path(tmp).relative_to(ROOT)
            (inputs / "flint").touch()
            (inputs / "flint-daemon").touch()
            app = inputs / "Flint.app"
            (app / "Contents/MacOS").mkdir(parents=True)
            (app / "Contents/MacOS/Flint").touch()
            (app / "Contents/Info.plist").touch()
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


class ManifestRendererTest(unittest.TestCase):
    version = "1.2.3-rc.1+build.7"
    suffixes = (
        "windows-x64-setup.exe", "windows-x64.zip",
        "macos-arm64-cli.tar.gz", "linux-x86_64-cli.tar.gz",
    )

    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory(dir=ROOT)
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

    def test_invalid_versions(self) -> None:
        for version in (
            "../bad", "v1.2.3", "abc", "1.2", "01.2.3", "1.2.3-01",
            "1.2.3-a..b", "1.2.3\n", "1.2.3+" + "x" * 59,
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
        ):
            with self.subTest(entry=line[:4]):
                self.write_sums([*self.lines, line])
                self.assert_rejected(self.render(), "line 5")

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
