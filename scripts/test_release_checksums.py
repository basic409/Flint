"""Exercise the release inventory and manifest commands with local binary fixtures."""

import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest
from zipfile import ZipFile


ROOT = Path(__file__).resolve().parents[1]
PACKAGING = ROOT / "packaging"
RENDERER = runpy.run_path(str(PACKAGING / "render-manifests.py"))
BASH = runpy.run_path(str(PACKAGING / "test_packaging.py"))["BASH"]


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

    def test_case_insensitive_filesystem_cannot_mask_wrong_artifact_name(self):
        self.checksums()
        asset = self.directory / self.names[0]
        asset.rename(self.directory / "temporary").rename(self.directory / asset.name.lower())
        self.checksums("--verify", error="exact filename")

    def test_parser_verifies_binary_format_and_rejects_ambiguous_names(self):
        lines = [f"{self.digest(name).upper()} *./{name}" for name in self.names]
        self.sums.write_bytes("\r\n".join(lines).encode("utf-8-sig"))
        self.checksums("--verify")
        invalid = ("../file", "C:\\file", "/file", "NUL.txt", "com2", "LPT0.log", "x.", "x\x00", "x\rY")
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
        for value in ("", "../output", r"..\output", "bad\npath", ".. /output",
                      r"\/server\share", r"C:relative", "file:stream", "NUL.txt", "com1/subdir"):
            self.command("release-checksums.py", "--version", self.version,
                         "--artifact-dir", value, error="--artifact-dir")
            self.command("render-manifests.py", "--dry-run", "--output-dir", value, error="--output-dir")
        self.assertFalse(self.sums.exists())
        self.sums.hardlink_to(self.directory / self.names[0])
        self.checksums(error="linked checksum")
        self.render(error="unlinked checksum")
        self.sums.unlink()
        (self.root / "linked").hardlink_to(self.directory / self.names[0])
        self.checksums(error="linked or empty artifact")
        self.assertFalse(self.sums.exists())

    def test_linked_parent_cannot_redirect_writes(self):
        alias = self.root / "alias"
        try:
            alias.symlink_to(self.root, target_is_directory=True)
        except OSError as exc:
            self.skipTest(f"directory symlinks unavailable: {exc}")
        self.checksums("--artifact-dir", str(alias / self.directory.name), error="linked path")
        self.assertFalse(self.sums.exists())
        self.checksums()
        self.render("--output-dir", str(alias / self.output.name), error="linked path")
        self.assertFalse(self.output.exists())

    def test_windows_powershell_redirect_and_canonical_output(self):
        lines = [f"{self.digest(name).upper()}  {name}\r\n" for name in reversed(self.names)]
        self.sums.write_bytes(b"\xff\xfe" + "".join(lines).encode("utf-16le"))
        self.checksums("--verify")
        self.render()
        self.checksums()
        expected = "".join(f"{self.digest(n)}  {n}\n" for n in sorted(self.names))
        self.assertEqual(self.sums.read_bytes(), expected.encode("ascii"))

    @unittest.skipUnless(os.name == "nt", "requires Windows checksum tools")
    def test_windows_native_digests_match_release_list(self):
        self.checksums()
        sums = RENDERER["parse_checksums"](self.sums)
        for name in self.names:
            output = subprocess.check_output(
                ["certutil.exe", "-hashfile", name, "SHA256"], cwd=self.directory
            )
            # Only the digest is locale independent. Older versions add spaces.
            self.assertIn(sums[name].encode(), output.replace(b" ", b"").lower().splitlines())
        result = subprocess.check_output([
            shutil.which("pwsh") or "powershell.exe", "-NoProfile", "-NonInteractive", "-Command",
            "Get-ChildItem -File -Filter 'Flint-*' | ForEach-Object { "
            "$hash = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash; "
            "'{0}  {1}' -f $hash, $_.Name }",
        ], cwd=self.directory)
        self.sums.write_bytes(result)
        self.checksums("--verify")

    @unittest.skipUnless(BASH, "requires Bash")
    def test_unix_checksum_tools_read_and_generate_release_list(self):
        self.checksums()
        commands = subprocess.check_output([
            BASH, "--noprofile", "--norc", "-c",
            "for tool in sha256sum shasum; do if command -v $tool >/dev/null; then echo $tool; fi; done",
        ], cwd=self.directory, text=True).split()
        if not commands:
            self.skipTest("requires sha256sum or shasum")
        for tool in commands:
            with self.subTest(tool=tool):
                args = [tool] if tool == "sha256sum" else [tool, "-a", "256"]
                result = subprocess.run([
                    BASH, "--noprofile", "--norc", "-c",
                    '"$@" -c SHA256SUMS.txt >/dev/null && "$@" Flint-*', "hash", *args,
                ], cwd=self.directory, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.sums.write_bytes(result.stdout)
                self.checksums("--verify")
                self.checksums()

    @unittest.skipUnless(os.name == "posix", "requires Unix file modes")
    def test_manifest_permissions_do_not_depend_on_umask_or_previous_files(self):
        previous = os.umask(0o077)
        try:
            self.checksums()
            self.render()
            (self.output / RENDERER["HOMEBREW"]).chmod(0o777)
            self.render()
        finally:
            os.umask(previous)
        for path in (self.sums, self.output, *self.output.rglob("*")):
            self.assertEqual(path.stat().st_mode & 0o7777, 0o755 if path.is_dir() else 0o644, path)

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


class PlatformPackagingTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(dir=ROOT / "scripts")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        (self.root / "scripts").mkdir()
        self.dist = self.root / "dist"
        self.sums = self.dist / "SHA256SUMS.txt"

    @unittest.skipUnless(BASH, "requires Bash")
    def test_installer_rejects_traversal_and_quotes_shell_advice(self):
        shutil.copyfile(ROOT / "scripts/install.sh", self.root / "install.sh")
        (self.root / "bin").mkdir()
        for name in ("flint", "flint-daemon"):
            binary = self.root / "bin" / name
            binary.write_bytes(b"#!/bin/sh\nexit 0\n")
            binary.chmod(0o755)
        args = [BASH, "install.sh", "--prefix"]
        for prefix in ("tmp/../bad", "-option"):
            result = subprocess.run([*args, prefix], cwd=self.root, capture_output=True)
            self.assertEqual(result.returncode, 2)
        prefix = "user files $HOME"
        result = subprocess.run([*args, prefix], cwd=self.root, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((self.root / prefix / "bin/flint").is_file())
        self.assertIn(r"user\ files\ \$HOME/bin", result.stdout)

    @unittest.skipUnless(BASH, "requires Bash")
    def test_unix_archive_staging_and_exact_inventory(self):
        for script in ("package-unix.sh", "install.sh"):
            shutil.copyfile(ROOT / "scripts" / script, self.root / "scripts" / script)
        for doc in ("LICENSE", "README.md", "SECURITY.md"):
            (self.root / doc).write_bytes(b"fixture")
        target = "x86_64-unknown-linux-gnu"
        binaries = self.root / "target" / target / "release"
        binaries.mkdir(parents=True)
        for name in ("flint", "flint-daemon"):
            binary = binaries / name
            binary.write_bytes(b"#!/bin/sh\nexit 0\n")
            binary.chmod(0o755)

        def build(*options, version="local"):
            return subprocess.run([
                BASH, "--noprofile", "--norc", "-c",
                'uname() { if [[ "$1" == -s ]]; then echo Linux; else echo x86_64; fi; }; '
                'source scripts/package-unix.sh --version "$TEST_VERSION" "$@"', "build",
                "--target", target, "--skip-build", *options,
            ], cwd=self.root, capture_output=True, env={**os.environ, "TEST_VERSION": version})

        for invalid in ("../outside", "--help"):
            self.assertEqual(build("--target", invalid).returncode, 2)
        self.assertEqual(build(version="1.2.3\n").returncode, 2)
        self.assertFalse(self.dist.exists())
        previous = self.dist / "Flint-vlocal-linux-x86_64-cli" / "keep"
        previous.parent.mkdir(parents=True)
        previous.touch()
        result = build()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(previous.exists())
        name = previous.parent.name + ".tar.gz"
        digest = hashlib.sha256((self.dist / name).read_bytes()).hexdigest()
        self.assertEqual(RENDERER["parse_checksums"](self.sums), {name: digest})
        formatted = f"{digest.upper()} *./{name}\r\n".encode("utf-8-sig")
        self.sums.write_bytes(formatted)
        self.assertEqual(build("--validate-only").returncode, 0)
        self.sums.write_bytes(formatted + f"{digest}  {name}\n".encode())
        self.assertNotEqual(build("--validate-only").returncode, 0)
        self.assertNotEqual(build().returncode, 0)
        self.assertEqual(hashlib.sha256((self.dist / name).read_bytes()).hexdigest(), digest)

    @unittest.skipUnless(shutil.which("pwsh") and os.name == "nt", "requires PowerShell 7 on Windows")
    def test_windows_archive_accepts_binary_markers_and_rejects_duplicates(self):
        for script in ("package-release.ps1", "build-installer.ps1"):
            shutil.copyfile(ROOT / "scripts" / script, self.root / "scripts" / script)
        shutil.copytree(PACKAGING / "windows", self.root / "packaging/windows")
        bundle = "Flint-vci-smoke-windows-x64"
        self.dist.mkdir()
        archive = self.dist / (bundle + ".zip")
        files = [archive]
        with ZipFile(archive, "w") as package:
            for name in ("flint.exe", "flint_pipe.dll", "flutter_windows.dll", "data/app.so",
                         "data/icudtl.dat", "data/flutter_assets/AssetManifest.bin", "LICENSE",
                         "README.md", "SECURITY.md", "flint-daemon.exe", "bin/flint.exe"):
                path = self.dist / bundle / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(name.encode())
                package.write(path, path.relative_to(self.dist))
                files.append(path)
        lines = [f"{hashlib.sha256(path.read_bytes()).hexdigest().upper()} *./"
                 f"{path.relative_to(self.dist).as_posix()}\r\n" for path in files]
        args = ["pwsh", "-NoProfile", "-NonInteractive", "-File", "scripts/build-installer.ps1",
                "-Version", "ci-smoke", "-ValidateOnly"]
        self.sums.write_bytes("".join(lines).encode())
        first = subprocess.run(args, cwd=self.root, capture_output=True)
        self.assertEqual(first.returncode, 0, first.stderr)
        self.sums.write_bytes("".join(lines + [lines[0].replace(" *./", "  ")]).encode())
        self.assertNotEqual(subprocess.run(args, cwd=self.root, capture_output=True).returncode, 0)


if __name__ == "__main__":
    unittest.main()
