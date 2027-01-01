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
TEMPLATE_FILES = (
    PACKAGING / "linux/flint.desktop",
    PACKAGING / "linux/flint.svg",
    PACKAGING / "linux/build-deb.sh",
    PACKAGING / "linux/build-appdir.sh",
    PACKAGING / "macos/build-dmg.sh",
    PACKAGING / "winget/basic409.Flint.yaml",
    PACKAGING / "scoop/flint.json",
    PACKAGING / "homebrew/flint.rb",
    RENDERER,
)
SHELL_FILES = (
    PACKAGING / "linux/build-deb.sh",
    PACKAGING / "linux/build-appdir.sh",
    PACKAGING / "macos/build-dmg.sh",
)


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
        manifest = json.loads((PACKAGING / "scoop/flint.json").read_text(encoding="utf-8"))
        self.assertEqual(manifest["version"], "{{VERSION}}")
        self.assertEqual(manifest["hash"], "{{SHA256}}")
        self.assertIn("autoupdate", manifest)
        self.assertIn("url", manifest["autoupdate"])

    def test_winget_yaml_and_desktop_fields_are_complete(self) -> None:
        winget = (PACKAGING / "winget/basic409.Flint.yaml").read_text(encoding="utf-8")
        self.assertEqual(winget.count("PackageIdentifier: basic409.Flint"), 3)
        self.assertEqual(winget.count('PackageVersion: "{{VERSION}}"'), 3)
        self.assertIn("DefaultLocale: en-US", winget)
        self.assertIn("PackageLocale: en-US", winget)
        self.assertIn("ManifestType: installer", winget)
        self.assertIn(
            "flint-{{VERSION}}-windows-x64-setup.exe",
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

    def run_renderer(self, *arguments: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, str(RENDERER), *arguments],
            cwd=ROOT,
            text=True,
            capture_output=True,
            check=False,
        )

    def test_renderer_dry_run_and_invalid_version(self) -> None:
        dry_run = self.run_renderer("--dry-run")
        self.assertEqual(dry_run.returncode, 0, dry_run.stderr)
        self.assertIn("Dry run OK", dry_run.stdout)

        invalid = self.run_renderer("--version", "../invalid", "--dry-run")
        self.assertNotEqual(invalid.returncode, 0)
        self.assertIn("version", invalid.stderr.lower())

    def test_renderer_writes_valid_manifests_with_checksums(self) -> None:
        digest = "a" * (32 + 32)
        version = "0.1.0"
        checksum_lines = "\n".join(
            (
                f"{digest}  flint-{version}-windows-x64-setup.exe",
                f"{digest}  flint-{version}-windows-x64.zip",
                f"{digest}  flint-{version}-macos-arm64.dmg",
                f"{digest}  Flint-v{version}-macos-arm64-cli.tar.gz",
            )
        )
        with tempfile.TemporaryDirectory() as temporary:
            temporary_path = Path(temporary)
            checksums = temporary_path / "SHA256SUMS.txt"
            output = temporary_path / "rendered"
            checksums.write_text(checksum_lines + "\n", encoding="utf-8", newline="\n")
            rendered = self.run_renderer(
                "--version",
                version,
                "--checksums",
                str(checksums),
                "--output-dir",
                str(output),
            )
            self.assertEqual(rendered.returncode, 0, rendered.stderr)

            winget = (output / "winget/basic409.Flint.yaml").read_text(encoding="utf-8")
            scoop_path = output / "scoop/flint.json"
            scoop = json.loads(scoop_path.read_text(encoding="utf-8"))
            homebrew = (output / "homebrew/flint.rb").read_text(encoding="utf-8")
            self.assertNotIn("{{", winget)
            self.assertNotIn("{{", scoop_path.read_text(encoding="utf-8"))
            self.assertNotIn("{{", homebrew)
            self.assertEqual(scoop["version"], version)
            self.assertEqual(scoop["hash"], digest)
            self.assertEqual(winget.count(digest), 1)
            self.assertEqual(homebrew.count(digest), 2)

    def test_shell_scripts_have_lf_dry_run_and_valid_bash_syntax(self) -> None:
        bash = shutil.which("bash")
        for path in SHELL_FILES:
            text = path.read_text(encoding="utf-8")
            self.assertNotIn(b"\r", path.read_bytes())
            self.assertIn("--dry-run", text)
            bash_is_windows_launcher = (
                os.name == "nt" and bash and Path(bash).name.lower() == "bash.exe"
            )
            if bash and not bash_is_windows_launcher:
                checked = subprocess.run(
                    [bash, "-n", str(path)],
                    cwd=ROOT,
                    text=True,
                    errors="replace",
                    capture_output=True,
                    check=False,
                )
                self.assertEqual(checked.returncode, 0, checked.stderr)
            else:
                self.assertEqual(text.count("'") % 2, 0, f"unclosed single quote in {path}")
                self.assertEqual(text.count('"') % 2, 0, f"unclosed double quote in {path}")


if __name__ == "__main__":
    unittest.main()
