#!/usr/bin/env python3
"""Render and validate Flint package-manager manifest templates offline."""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


ROOT = Path(__file__).resolve().parent
DOWNLOAD = "https://github.com/basic409/Flint/releases/download"
WINGET = Path("winget/basic409.Flint.yaml")
SCOOP = Path("scoop/flint.json")
HOMEBREW = Path("homebrew/flint.rb")
# Map exact release filenames to CLI options. Never infer a digest from URL order.
ASSETS = {
    "windows_installer": "windows-x64-setup.exe",
    "windows_zip": "windows-x64.zip",
    "macos_cli": "macos-arm64-cli.tar.gz",
    "linux_cli": "linux-x86_64-cli.tar.gz",
}
NUMBER = r"(?:0|[1-9][0-9]*)"
IDENTIFIERS = r"[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*"
VERSION_PATTERN = re.compile(
    rf"{NUMBER}\.{NUMBER}\.{NUMBER}(?:-({IDENTIFIERS}))?(?:\+{IDENTIFIERS})?"
)
SHA256_PATTERN = re.compile(r"[0-9a-fA-F]{64}")


class ManifestError(ValueError):
    """Raised when a checksum, template or rendered manifest is invalid."""


def parse_version(value: str) -> str:
    match = VERSION_PATTERN.fullmatch(value)
    if not match or len(value) > 64:
        raise argparse.ArgumentTypeError("expected a SemVer version without v (max 64 characters)")
    if match[1] and any(
        part.isdigit() and len(part) > 1 and part.startswith("0")
        for part in match[1].split(".")
    ):
        raise argparse.ArgumentTypeError("numeric prerelease identifiers cannot have leading zeros")
    return value


def parse_digest(value: str) -> str:
    if not SHA256_PATTERN.fullmatch(value):
        raise argparse.ArgumentTypeError("expected 64 hexadecimal digits")
    return value.lower()


def parse_checksums(path: Path) -> dict[str, str]:
    result: dict[str, str] = {}
    lines = path.read_text(encoding="utf-8-sig").splitlines()
    for number, line in enumerate(lines, 1):
        if not line.strip():
            continue
        parts = line.split(maxsplit=1)
        if len(parts) != 2 or not SHA256_PATTERN.fullmatch(parts[0]):
            raise ManifestError(f"invalid SHA256 entry in {path} line {number}")
        name = parts[1].removeprefix("*").removeprefix("./")
        # Retain relative paths so a file inside a bundle cannot stand in for a release.
        if (
            any(char in name for char in "\\:*")
            or any(part in ("", ".", "..") for part in name.split("/"))
        ):
            raise ManifestError(f"invalid filename in {path} line {number}")
        if name in result:
            raise ManifestError(f"duplicate checksum filename: {name}")
        result[name] = parts[0].lower()
    return result


def resolve_digests(
    names: dict[str, str], path: Path | None, overrides: dict[str, str], dry_run: bool
) -> dict[str, str]:
    # Use distinct in-memory samples only for a template-only dry run.
    if dry_run and not path and not overrides:
        return {key: hashlib.sha256(name.encode()).hexdigest() for key, name in names.items()}
    checksums = parse_checksums(path) if path else {}
    digests = {}
    for key, name in names.items():
        digest = overrides.get(key) or checksums.get(name)
        if not digest:
            raise ManifestError(f"missing SHA256 for {name}")
        digests[key] = digest
    return digests


def render(version: str, digests: dict[str, str]) -> dict[Path, str]:
    replacements = {
        WINGET: {"SHA256": digests["windows_installer"]},
        SCOOP: {"SHA256": digests["windows_zip"]},
        HOMEBREW: {
            "MACOS_CLI_SHA256": digests["macos_cli"],
            "LINUX_CLI_SHA256": digests["linux_cli"],
        },
    }
    files = {}
    for path, fields in replacements.items():
        text = (ROOT / path).read_text(encoding="utf-8")
        for key, value in {"VERSION": version, **fields}.items():
            token = "{{" + key + "}}"
            if token not in text:
                raise ManifestError(f"{path} is missing {token}")
            text = text.replace(token, value)
        if "{{" in text or "}}" in text:
            raise ManifestError(f"unresolved placeholder in {path}")
        if any(ord(char) < 32 and char != "\n" for char in text):
            raise ManifestError(f"illegal control character in {path}")
        files[path] = text
    return files


def read_yaml(text: str) -> list:
    try:
        import yaml
    except ImportError:
        # Hosted runners also have Ruby's standard YAML parser.
        if not shutil.which("ruby"):
            raise ManifestError("Winget validation requires PyYAML or Ruby") from None
        script = "puts JSON.generate(STDIN.read.split(/^---$/).map { |s| YAML.safe_load(s) })"
        result = subprocess.run(
            ["ruby", "-ryaml", "-rjson", "-e", script],
            input=text,
            capture_output=True,
            encoding="utf-8",
        )
        if result.returncode:
            raise ManifestError(f"invalid YAML in {WINGET}: {result.stderr}")
        return json.loads(result.stdout)
    try:
        return list(yaml.safe_load_all(text))
    except yaml.YAMLError as exc:
        raise ManifestError(f"invalid YAML in {WINGET}: {exc}") from exc


def require_fields(path: Path, record: object, **expected: str) -> None:
    for key, value in expected.items():
        if not isinstance(record, dict) or record.get(key) != value:
            raise ManifestError(f"{path}: missing or inconsistent {key}")


def verify_winget(text: str, version: str, url: str, digest: str) -> None:
    documents = read_yaml(text)
    if len(documents) != 3:
        raise ManifestError(f"{WINGET} must contain three YAML documents")
    for doc, kind in zip(documents, ("version", "defaultLocale", "installer")):
        require_fields(
            WINGET, doc, PackageIdentifier="basic409.Flint", PackageVersion=version,
            ManifestType=kind, ManifestVersion="1.6.0",
        )
    require_fields(WINGET, documents[0], DefaultLocale="en-US")
    require_fields(WINGET, documents[1], PackageLocale="en-US", PackageName="Flint")
    require_fields(WINGET, documents[2], InstallerType="exe")
    installers = documents[2].get("Installers")
    if not isinstance(installers, list) or len(installers) != 1:
        raise ManifestError(f"{WINGET} must have one installer")
    require_fields(
        WINGET, installers[0], Architecture="x64", InstallerUrl=url, InstallerSha256=digest
    )


def verify_scoop(text: str, version: str, url: str, digest: str) -> None:
    try:
        manifest = json.loads(text)
    except json.JSONDecodeError as exc:
        raise ManifestError(f"invalid JSON in {SCOOP}: {exc}") from exc
    require_fields(
        SCOOP, manifest, version=version, url=url, hash=digest,
        extract_dir=f"Flint-v{version}-windows-x64",
    )
    update = manifest.get("autoupdate")
    require_fields(
        SCOOP, update, url=f"{DOWNLOAD}/v$version/Flint-v$version-windows-x64.zip",
        extract_dir="Flint-v$version-windows-x64",
    )
    require_fields(
        SCOOP, update.get("hash"), url=f"{DOWNLOAD}/v$version/SHA256SUMS.txt",
        regex=r"(?i)$sha256\s+Flint-v$version-windows-x64\.zip",
    )


def verify_homebrew(
    text: str, version: str, urls: dict[str, str], digests: dict[str, str]
) -> None:
    # Check the complete, small Formula syntax even on hosts without Ruby.
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    if (
        len(lines) < 2
        or lines[0] != "class Flint < Formula"
        or not re.fullmatch(r'desc "[^"\\#]+"', lines[1])
    ):
        raise ManifestError(f"invalid Ruby formula header in {HOMEBREW}")
    expected = [
        'homepage "https://github.com/basic409/Flint"',
        f'version "{version}"',
        'license "MIT"',
    ]
    for system, arch in (("macos", "arm64"), ("linux", "x86_64")):
        key = f"{system}_cli"
        expected.extend([
            f"on_{system} do",
            f"depends_on arch: :{arch}",
            f'url "{urls[key]}"',
            f'sha256 "{digests[key]}"',
            "end",
        ])
    expected.extend(['def install', 'bin.install "bin/flint", "bin/flint-daemon"', "end", "end"])
    if lines[2:] != expected:
        raise ManifestError(
            f"invalid Ruby syntax or inconsistent version, URL or SHA256 in {HOMEBREW}"
        )


def verify(
    files: dict[Path, str], version: str, names: dict[str, str], digests: dict[str, str]
) -> None:
    urls = {key: f"{DOWNLOAD}/v{version}/{name}" for key, name in names.items()}
    verify_winget(files[WINGET], version, urls["windows_installer"], digests["windows_installer"])
    verify_scoop(files[SCOOP], version, urls["windows_zip"], digests["windows_zip"])
    verify_homebrew(files[HOMEBREW], version, urls, digests)


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", type=parse_version, help="release version without leading v")
    parser.add_argument("--checksums-file", "--checksums", type=Path, help="release SHA256SUMS.txt")
    for key, suffix in ASSETS.items():
        parser.add_argument(
            "--" + key.replace("_", "-") + "-sha256", dest=key, type=parse_digest,
            help=f"override the SHA256 for {suffix}",
        )
    parser.add_argument("--output-dir", type=Path, help="directory for rendered manifests")
    parser.add_argument("--dry-run", action="store_true", help="validate in memory without writing")
    parser.add_argument(
        "--verify-output", action="store_true",
        help="check syntax, versions, release URLs and digests and verify files after writing",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    overrides = {key: value for key in ASSETS if (value := getattr(args, key))}
    if not args.version and (not args.dry_run or args.checksums_file or overrides):
        parser.error("--version is required except for a template-only --dry-run")
    version = args.version or "0.0.0"
    names = {key: f"Flint-v{version}-{suffix}" for key, suffix in ASSETS.items()}
    try:
        digests = resolve_digests(names, args.checksums_file, overrides, args.dry_run)
        files = render(version, digests)
        verify(files, version, names, digests)
        if args.dry_run:
            print(f"Dry run OK: validated {len(files)} manifest templates.")
            return 0

        output = args.output_dir or Path(tempfile.mkdtemp(prefix="flint-manifests-"))
        for path, text in files.items():
            destination = output / path
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_text(text, encoding="utf-8", newline="\n")
        if args.verify_output:
            for path, text in files.items():
                if (output / path).read_bytes() != text.encode("utf-8"):
                    raise ManifestError(f"written output differs from verified manifest: {path}")
            print("Verified output against release version, URLs and checksums.")
        print(f"Rendered {len(files)} manifests to {output}")
        return 0
    except (ManifestError, OSError, UnicodeError) as exc:
        print(f"render-manifests.py: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
