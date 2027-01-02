"""Exercise the release inventory and manifest commands with local binary fixtures."""

import hashlib
import json
from pathlib import Path
import re
import runpy
import subprocess
import sys
import tempfile
import unittest
from zipfile import ZipFile


ROOT = Path(__file__).resolve().parents[1]
PACKAGING = ROOT / "packaging"
RENDERER = runpy.run_path(str(PACKAGING / "render-manifests.py"))


class ReleaseChecksumsTest(unittest.TestCase):
    version = "1.2.3-rc.1+build.7"

    def setUp(self):
        temporary = tempfile.TemporaryDirectory(dir=ROOT / "scripts")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.directory = self.root / "release files"
        self.directory.mkdir()
        self.sums = self.directory / "SHA256SUMS.txt"
        self.output = self.root / "manifests"
        self.names = [f"Flint-v{self.version}-{suffix}" for suffix in (
            "windows-x64.zip", "windows-x64-setup.exe",
            "macos-arm64-cli.tar.gz", "linux-x86_64-cli.tar.gz",
        )]
        self.archive = f"Flint-v{self.version}-manifests.zip"
        for index, name in enumerate(self.names):
            (self.directory / name).write_bytes(bytes([index]) * (1024 * 1024 + 1 - index))

    def command(self, script, *args, error=None):
        result = subprocess.run(
            [sys.executable, str(PACKAGING / script), *args], cwd=self.root,
            text=True, capture_output=True,
        )
        if error is None:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0)
            self.assertNotIn("Traceback", result.stderr)
            self.assertIn(error, result.stderr)

    def checksums(self, *args, **options):
        self.command("release-checksums.py", "--version", self.version,
                     "--artifact-dir", str(self.directory), *args, **options)

    def render(self, *args, **options):
        self.command("render-manifests.py", "--version", self.version,
                     "--checksums-file", str(self.sums), "--output-dir", str(self.output),
                     "--verify-output", *args, **options)

    def digest(self, name):
        return hashlib.sha256((self.directory / name).read_bytes()).hexdigest()

    def test_four_then_five_files_match_release_workflow(self):
        (self.directory / "unrelated.txt").touch()
        self.checksums()
        self.checksums("--verify")
        self.checksums("--include-manifests", "--verify", error="missing entries")
        initial = self.sums.read_bytes()
        self.checksums("--include-manifests", error=self.archive)
        self.assertEqual(initial, self.sums.read_bytes())
        self.render()
        with ZipFile(self.directory / self.archive, "w") as archive:
            for file in self.output.glob("*/*"):
                archive.write(file, file.relative_to(self.output))
            self.assertEqual(len(archive.namelist()), 3)
        self.checksums("--include-manifests")
        self.checksums("--include-manifests", "--verify")
        self.render()
        self.checksums("--verify", error="unexpected")
        ordered = sorted([*self.names, self.archive])
        expected = "".join(f"{self.digest(name)}  {name}\n" for name in ordered)
        self.assertEqual(self.sums.read_bytes(), expected.encode())

    def test_split_manifests_use_the_correct_bytes_and_are_reproducible(self):
        self.checksums()
        self.render("--split-winget")
        files = {p.relative_to(self.output): p.read_bytes() for p in self.output.rglob("*") if p.is_file()}
        self.assertEqual(len(files), 5)
        for suffix, kind in (("", "version"), (".installer", "installer"), (".locale.en-US", "defaultLocale")):
            data = files[Path(f"winget/basic409.Flint{suffix}.yaml")]
            doc, = RENDERER["read_yaml"](data.decode())
            self.assertEqual(doc["PackageVersion"], self.version)
            self.assertEqual(doc["ManifestType"], kind)
            if kind == "installer":
                self.assertEqual(doc["Installers"][0]["InstallerSha256"], self.digest(self.names[1]))
            if kind == "defaultLocale":
                self.assertTrue(doc["ReleaseNotesUrl"].endswith("/v" + self.version))
        scoop = json.loads(files[Path("scoop/flint.json")])
        self.assertEqual(scoop["hash"], self.digest(self.names[0]))
        regex = scoop["autoupdate"]["hash"]["regex"]
        regex = regex.replace("$sha256", "([0-9a-f]{64})").replace("$basename", re.escape(self.names[0]))
        self.assertEqual(re.findall(regex, self.sums.read_text()), [scoop["hash"]])
        self.assertFalse(re.search(regex, f'{scoop["hash"]}  {self.names[0]}.bak'))
        brew = files[Path("homebrew/flint.rb")].decode()
        for name in self.names[2:]:
            self.assertIn(f'/{name}"\n    sha256 "{self.digest(name)}"', brew)
        self.checksums()
        self.render("--split-winget")
        self.render(error="unexpected file")
        for path, data in files.items():
            self.assertNotIn(b"{{", data)
            self.assertNotIn(b"\r", data)
            self.assertEqual((self.output / path).read_bytes(), data)

    def test_missing_empty_and_changed_files_never_replace_checksums(self):
        self.checksums()
        original = self.sums.read_bytes()
        asset = self.directory / self.names[0]
        for content in (None, b"", b"changed"):
            with self.subTest(content=content):
                if content is None:
                    asset.unlink()
                else:
                    asset.write_bytes(content)
                self.checksums("--verify", error=asset.name)
                self.checksums(error=asset.name)
                self.assertEqual(self.sums.read_bytes(), original)

    def test_parser_verifies_binary_format_and_rejects_ambiguous_names(self):
        lines = [f"{self.digest(name).upper()} *./{name}" for name in self.names]
        self.sums.write_bytes("\r\n".join(lines).encode("utf-8-sig"))
        self.checksums("--verify")
        invalid = ("../file", "C:\\file", "/file", "NUL.txt", "com2", "x.", "x\x00", "x\rY")
        for name, error in (
            *((name, "invalid filename") for name in invalid),
            (self.names[0].lower(), "duplicate checksum"),
            ("./" + self.names[1], "duplicate checksum"),
            ("extra", "unexpected"),
        ):
            with self.subTest(name=name):
                line = f"{self.digest(self.names[0])}  {name}"
                self.sums.write_bytes("\n".join([*lines, line]).encode())
                self.checksums("--verify", error=error)

    def test_invalid_version_path_and_linked_inventory(self):
        for version in ("../1.2.3", "1.0.0-01", "1.0.0+../file", "v1.0.0", "1.2.3\n"):
            self.command("release-checksums.py", "--version", version,
                         "--artifact-dir", str(self.directory), error="--version")
        for value in ("", "../output", r"..\output", "bad\npath"):
            self.command("release-checksums.py", "--version", self.version,
                         "--artifact-dir", value, error="--artifact-dir")
            self.command("render-manifests.py", "--dry-run", "--output-dir", value, error="--output-dir")
        self.assertFalse(self.sums.exists())
        self.sums.hardlink_to(self.directory / self.names[0])
        self.checksums(error="linked checksum")
        self.sums.unlink()
        (self.root / "linked").hardlink_to(self.directory / self.names[0])
        self.checksums(error="linked or empty artifact")
        self.assertFalse(self.sums.exists())

    def test_desktop_checksums_are_separate(self):
        for kind, name in (("deb", f"flint_{self.version}_amd64.deb"),
                           ("dmg", f"flint-{self.version}-macos-arm64.dmg"),
                           ("appdir", "Flint.AppDir.tar.gz")):
            with self.subTest(kind=kind):
                (self.directory / name).write_bytes(kind.encode())
                self.checksums("--desktop", kind)
                self.checksums("--desktop", kind, "--verify")
                expected = f"{self.digest(name)}  {name}\n".encode()
                self.assertEqual((self.directory / (name + ".sha256")).read_bytes(), expected)
        self.assertFalse(self.sums.exists())


if __name__ == "__main__":
    unittest.main()
