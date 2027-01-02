#!/usr/bin/env python3
"""Render and validate Flint package-manager manifest templates offline."""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path


ROOT = Path(__file__).resolve().parent
PROJECT = "https://github.com/basic409/Flint"
DOWNLOAD = f"{PROJECT}/releases/download"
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
CHECKSUM_ENTRY = re.compile(rf"({SHA256_PATTERN.pattern}) [ *](.*)")
DEVICE_NAME = re.compile(r"CON|PRN|AUX|NUL|COM[0-9]|LPT[0-9]", re.IGNORECASE)


class ManifestError(ValueError):
    """Raised when a checksum, template or rendered manifest is invalid."""


def parse_version(value: str) -> str:
    match = VERSION_PATTERN.fullmatch(value) if len(value) <= 64 else None
    if not match:
        raise argparse.ArgumentTypeError("expected a SemVer version without v (max 64 characters)")
    # The desktop updater parses each SemVer core number as a Rust u64.
    core = value.partition("+")[0].partition("-")[0]
    if any(int(part) >= 2**64 for part in core.split(".")):
        raise argparse.ArgumentTypeError("version component exceeds the updater's numeric range")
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


def is_link(path: Path) -> bool:
    # Path.is_symlink() alone misses Windows directory junctions on Python 3.10.
    try:
        info = path.lstat()
    except FileNotFoundError:
        return False
    return stat.S_ISLNK(info.st_mode) or bool(
        getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
    )


def local_path(value: str) -> Path:
    parts = re.split(r"[\\/]", value)
    if (
        not value.strip() or not value.isprintable() or re.match(r"[\\/]{2}", value)
        or any(part != "." and part.endswith((" ", ".")) for part in parts)
        or any(DEVICE_NAME.fullmatch(part.partition(".")[0].rstrip()) for part in parts)
        or ":" in re.sub(r"^[a-zA-Z]:(?=[\\/])", "", value)
    ):
        raise argparse.ArgumentTypeError("expected a local path without traversal or controls")
    path = Path(value)
    try:
        if any(is_link(parent) for parent in (*reversed(path.parents), path)):
            raise argparse.ArgumentTypeError("linked path component")
    except OSError as exc:
        raise argparse.ArgumentTypeError(f"inaccessible path: {exc}") from exc
    return path


def release_names(version: str) -> dict[str, str]:
    return {key: f"Flint-v{version}-{suffix}" for key, suffix in ASSETS.items()}


def parse_checksums(path: Path) -> dict[str, str]:
    if is_link(path) or not path.is_file() or path.stat().st_nlink != 1:
        raise ManifestError(f"expected a regular, unlinked checksum file: {path}")
    result: dict[str, str] = {}
    seen = set()
    # Accept LF or CRLF only. splitlines() also treats control characters as new lines.
    data = path.read_bytes()
    # Windows PowerShell 5.1 redirects formatted lines as UTF-16LE with a BOM.
    encoding = "utf-16" if data.startswith(b"\xff\xfe") else "utf-8-sig"
    text = data.decode(encoding).replace("\r\n", "\n")
    for number, line in enumerate(text.split("\n"), 1):
        if not line:
            continue
        entry = CHECKSUM_ENTRY.fullmatch(line)
        if not entry:
            raise ManifestError(f"invalid SHA256 entry in {path} line {number}")
        name = entry[2].removeprefix("./")
        if (
            not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._+-]*", name) or name.endswith(".")
            or DEVICE_NAME.fullmatch(name.partition(".")[0])
        ):
            raise ManifestError(f"invalid filename in {path} line {number}: {name!r}")
        if name.lower() in seen:
            raise ManifestError(f"duplicate checksum filename: {name}")
        seen.add(name.lower())
        result[name] = entry[1].lower()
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


def render(version: str, digests: dict[str, str], root: Path = ROOT) -> dict[Path, str]:
    replacements = {
        WINGET: {"SHA256": digests["windows_installer"]},
        SCOOP: {"SHA256": digests["windows_zip"]},
        HOMEBREW: {
            "MACOS_CLI_SHA256": digests["macos_cli"],
            "LINUX_CLI_SHA256": digests["linux_cli"],
        },
    }
    templates = {}
    for path, fields in replacements.items():
        text = (root / path).read_bytes().decode("utf-8")
        if any(not char.isprintable() and char != "\n" for char in text):
            raise ManifestError(f"illegal control character in {path}")
        stripped = text
        for key in ("VERSION", *fields):
            stripped = stripped.replace("{{" + key + "}}", "")
        if "{{" in stripped or "}}" in stripped:
            raise ManifestError(f"unresolved placeholder in {path}")
        if re.search(r"[0-9a-fA-F]{64}", text):
            raise ManifestError(f"literal SHA256 in {path}")
        templates[path] = text

    # Check each field before substitution too. A pinned release number or
    # swapped hash must fail even when the supplied values happen to match.
    tokens = {
        "windows_installer": "{{SHA256}}", "windows_zip": "{{SHA256}}",
        "macos_cli": "{{MACOS_CLI_SHA256}}", "linux_cli": "{{LINUX_CLI_SHA256}}",
    }
    names = release_names("{{VERSION}}")
    verify(templates, "{{VERSION}}", names, tokens)
    files = {}
    for path, fields in replacements.items():
        text = templates[path]
        for key, value in {"VERSION": version, **fields}.items():
            text = text.replace("{{" + key + "}}", value)
        files[path] = text
    return files


def unique_mapping(pairs: list) -> dict:
    record = {}
    for key, value in pairs:
        if not isinstance(key, str) or key in record:
            raise ManifestError(f"invalid or duplicate manifest key: {key!r}")
        record[key] = value
    return record


def read_yaml(text: str) -> list:
    try:
        import yaml
    except ImportError:
        # Hosted runners also have Ruby's standard YAML parser.
        if not shutil.which("ruby"):
            raise ManifestError("Winget validation requires PyYAML or Ruby") from None
        script = r"""
documents = STDIN.read.split(/^---$/, -1).map do |s|
  stream = YAML.parse_stream(s)
  abort "expected one document" unless stream.children.size == 1
  stream.each do |node|
    next unless node.is_a?(Psych::Nodes::Mapping)
    keys = node.children.each_slice(2).map { |key, _| key.value }
    abort "duplicate manifest key" unless keys.uniq == keys
  end
  YAML.safe_load(s)
end
puts JSON.generate(documents)
"""
        result = subprocess.run(
            ["ruby", "-ryaml", "-rjson", "-e", script],
            input=text,
            capture_output=True,
            encoding="utf-8",
        )
        if result.returncode:
            raise ManifestError(f"invalid YAML in {WINGET}: {result.stderr}")
        return json.loads(result.stdout)

    class ManifestLoader(yaml.SafeLoader):
        def construct_mapping(self, node, deep=False):
            return unique_mapping(self.construct_pairs(node, deep=deep))

    try:
        return list(yaml.load_all(text, Loader=ManifestLoader))
    except yaml.YAMLError as exc:
        raise ManifestError(f"invalid YAML in {WINGET}: {exc}") from exc


def require_fields(path: Path, record: object, **expected: object) -> None:
    for key, value in expected.items():
        if not isinstance(record, dict) or record.get(key) != value:
            raise ManifestError(f"{path}: missing or inconsistent {key}")


def require_keys(path: Path, record: dict, *keys: str) -> None:
    if record.keys() != set(keys):
        raise ManifestError(f"{path}: missing or unexpected manifest fields")


def require_description(path: Path, record: dict, field: str) -> None:
    value = record.get(field)
    if not isinstance(value, str) or not value.strip() or "{{" in value:
        raise ManifestError(f"{path}: missing or invalid {field}")


def verify_winget(text: str, version: str, url: str, digest: str) -> None:
    documents = read_yaml(text)
    if len(documents) != 3:
        raise ManifestError(f"{WINGET} must contain three YAML documents")
    for doc, kind in zip(documents, ("version", "defaultLocale", "installer")):
        require_fields(
            WINGET, doc, PackageIdentifier="basic409.Flint", PackageVersion=version,
            ManifestType=kind, ManifestVersion="1.6.0",
        )
    common = ("PackageIdentifier", "PackageVersion", "ManifestType", "ManifestVersion")
    require_fields(WINGET, documents[0], DefaultLocale="en-US")
    require_keys(WINGET, documents[0], *common, "DefaultLocale")
    locale = documents[1]
    require_fields(
        WINGET, locale, PackageLocale="en-US", PackageName="Flint", Publisher="basic409",
        PublisherUrl="https://github.com/basic409", PublisherSupportUrl=f"{PROJECT}/issues",
        Author="basic409", PackageUrl=PROJECT, License="MIT", LicenseUrl=f"{PROJECT}/blob/main/LICENSE",
        Moniker="flint", ReleaseNotesUrl=f"{PROJECT}/releases/tag/v{version}",
    )
    require_keys(
        WINGET, locale, *common, "PackageLocale", "PackageName", "Publisher", "PublisherUrl",
        "PublisherSupportUrl", "Author", "PackageUrl", "License", "LicenseUrl", "Moniker",
        "ShortDescription", "Description", "Tags", "ReleaseNotesUrl",
    )
    for key in ("ShortDescription", "Description"):
        require_description(WINGET, locale, key)
    tags = locale["Tags"]
    if not isinstance(tags, list) or not tags or not all(
        isinstance(tag, str) and re.fullmatch("[a-zA-Z0-9-]+", tag) for tag in tags
    ):
        raise ManifestError(f"{WINGET}: invalid Tags")
    require_fields(
        WINGET, documents[2], InstallerType="nullsoft", Scope="user",
        AppsAndFeaturesEntries=[{"DisplayName": "Flint", "Publisher": "Flint"}],
    )
    require_keys(
        WINGET, documents[2], *common, "InstallerType", "Scope", "AppsAndFeaturesEntries", "Installers",
    )
    installers = documents[2].get("Installers")
    if not isinstance(installers, list) or len(installers) != 1:
        raise ManifestError(f"{WINGET} must have one installer")
    require_fields(
        WINGET, installers[0], Architecture="x64", InstallerUrl=url, InstallerSha256=digest,
        InstallerSwitches={"Silent": "/S", "SilentWithProgress": "/S"},
    )
    require_keys(
        WINGET, installers[0], "Architecture", "InstallerUrl", "InstallerSha256", "InstallerSwitches",
    )


def verify_scoop(text: str, version: str, url: str, digest: str) -> None:
    def reject_constant(value: str) -> None:
        raise ManifestError(f"invalid JSON constant in {SCOOP}: {value}")

    try:
        manifest = json.loads(text, object_pairs_hook=unique_mapping, parse_constant=reject_constant)
    except json.JSONDecodeError as exc:
        raise ManifestError(f"invalid JSON in {SCOOP}: {exc}") from exc
    require_fields(
        SCOOP, manifest, version=version, url=url, hash=digest,
        extract_dir=f"Flint-v{version}-windows-x64",
        bin=[["bin/flint.exe", "flint"]], shortcuts=[["flint.exe", "Flint"]],
        checkver={"github": PROJECT}, homepage=PROJECT, license="MIT",
    )
    require_description(SCOOP, manifest, "description")
    require_keys(
        SCOOP, manifest, "version", "description", "homepage", "license", "url", "hash",
        "extract_dir", "bin", "shortcuts", "checkver", "autoupdate",
    )
    update = manifest.get("autoupdate")
    require_fields(
        SCOOP, update, url=f"{DOWNLOAD}/v$version/Flint-v$version-windows-x64.zip",
        extract_dir="Flint-v$version-windows-x64",
    )
    require_fields(
        SCOOP, update.get("hash"), url=f"{DOWNLOAD}/v$version/SHA256SUMS.txt",
        regex=r"(?im)^$sha256 [ *](?:\./)?$basename\r?$",
    )
    require_keys(SCOOP, update, "url", "extract_dir", "hash")
    require_keys(SCOOP, update["hash"], "url", "regex")


def verify_homebrew(
    text: str, version: str, urls: dict[str, str], digests: dict[str, str]
) -> None:
    # Check the complete, small Formula syntax even on hosts without Ruby.
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    if (
        len(lines) < 2
        or lines[0] != "class Flint < Formula"
        or not re.fullmatch(r'desc "[^"\\#{}]+"', lines[1])
        or not lines[1][6:-1].strip()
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
    expected.extend([
        'def install', 'bin.install "bin/flint", "bin/flint-daemon"', "end",
        "test do", 'assert_predicate bin/"flint", :executable?',
        'assert_predicate bin/"flint-daemon", :executable?', "end", "end",
    ])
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


def split_winget(files: dict[Path, str]) -> None:
    documents = files.pop(WINGET).split("\n---\n")
    if len(documents) != 3:
        raise ManifestError("expected three Winget documents separated by ---")
    for suffix, document in zip(("", ".locale.en-US", ".installer"), documents):
        files[WINGET.with_name(f"{WINGET.stem}{suffix}.yaml")] = document.rstrip("\n") + "\n"


def check_destinations(output: Path, files: dict[Path, str], verify_output: bool) -> None:
    # The workflow archives these three subdirectories in full.
    if is_link(output) or (output.exists() and not output.is_dir()):
        raise ManifestError("unsafe output directory")
    root = output.resolve()
    if root == ROOT:
        raise ManifestError("refusing to write to the template directory")
    for path in files:
        target = root / path
        if (
            is_link(target.parent) or is_link(target) or target.resolve() != target
            or (target.parent.exists() and not target.parent.is_dir())
            or (target.exists() and (not target.is_file() or target.stat().st_nlink != 1))
        ):
            raise ManifestError(f"unsafe output path: {path}")
    if verify_output:
        for directory in {path.parent for path in files}:
            if (root / directory).is_dir():
                names = {path.name for path in files if path.parent == directory}
                for child in (root / directory).iterdir():
                    if child.name not in names:
                        raise ManifestError(f"unexpected file in output: {child.name!r}")


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--version", type=parse_version, help="release version without leading v")
    parser.add_argument(
        "--check-version", action="store_true", help="check only the version before building",
    )
    parser.add_argument("--checksums-file", "--checksums", type=local_path, help="release SHA256SUMS.txt")
    for key, suffix in ASSETS.items():
        parser.add_argument(
            "--" + key.replace("_", "-") + "-sha256", dest=key, type=parse_digest,
            help=f"override the SHA256 for {suffix}",
        )
    parser.add_argument("--output-dir", type=local_path, help="directory for rendered manifests")
    parser.add_argument(
        "--split-winget", action="store_true", help="write separate version, locale and installer YAML files",
    )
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
    if args.check_version:
        if not args.version or any((
            args.dry_run, args.verify_output, args.split_winget, args.checksums_file, args.output_dir, overrides,
        )):
            parser.error("--check-version requires --version alone")
        return 0
    if not args.version and (not args.dry_run or args.checksums_file or overrides):
        parser.error("--version is required except for a template-only --dry-run")
    version = args.version or "0.0.0"
    names = release_names(version)
    try:
        digests = resolve_digests(names, args.checksums_file, overrides, args.dry_run)
        files = render(version, digests)
        verify(files, version, names, digests)
        if args.split_winget:
            split_winget(files)
        if args.dry_run:
            print(f"Dry run OK: validated {len(files)} manifest templates.")
            return 0

        output = args.output_dir or Path(tempfile.mkdtemp(prefix="flint-manifests-"))
        check_destinations(output, files, args.verify_output)
        if not output.exists():
            output.mkdir(parents=True)
            output.chmod(0o755)
        for path, text in files.items():
            destination = output / path
            if not destination.parent.exists():
                destination.parent.mkdir()
                destination.parent.chmod(0o755)
            destination.write_text(text, encoding="utf-8", newline="\n")
            destination.chmod(0o644)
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
