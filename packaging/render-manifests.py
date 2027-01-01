#!/usr/bin/env python3
"""Render and validate Flint package-manager manifest templates offline."""

from __future__ import annotations

import argparse
import json
import re
import sys
import tempfile
from pathlib import Path
from urllib.parse import urlparse


ROOT = Path(__file__).resolve().parent
TEMPLATE_FILES = (
    Path("winget/basic409.Flint.yaml"),
    Path("scoop/flint.json"),
    Path("homebrew/flint.rb"),
)
VERSION_PATTERN = re.compile(r"[A-Za-z0-9][A-Za-z0-9._+\-]{0,63}\Z")
PLACEHOLDER_PATTERN = re.compile(r"\{\{([A-Z][A-Z0-9_]*)\}\}")
ALLOWED_PLACEHOLDERS = {"VERSION", "SHA256", "CLI_SHA256"}
SHA256_PATTERN = re.compile(r"[0-9a-fA-F]{64}\Z")
YAML_KEY_PATTERN = re.compile(r"[A-Za-z][A-Za-z0-9]*\Z")


class ManifestError(ValueError):
    """Raised when a template or rendered manifest is invalid."""


def fail(message: str) -> None:
    raise ManifestError(message)


def read_template(relative_path: Path) -> str:
    path = ROOT / relative_path
    try:
        text = path.read_text(encoding="utf-8")
    except UnicodeDecodeError as exc:
        fail(f"{relative_path} is not UTF-8: {exc}")
    except OSError as exc:
        fail(f"cannot read {relative_path}: {exc}")
    if any(ord(char) < 32 and char not in "\n\r\t" for char in text):
        fail(f"{relative_path} contains an illegal control character")
    placeholders = set(PLACEHOLDER_PATTERN.findall(text))
    unknown = placeholders - ALLOWED_PLACEHOLDERS
    if unknown:
        fail(f"{relative_path} contains unknown placeholders: {sorted(unknown)}")
    if "{{VERSION}}" not in text:
        fail(f"{relative_path} is missing the {{VERSION}} placeholder")
    return text


def parse_checksums(path: Path) -> dict[str, str]:
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except (OSError, UnicodeDecodeError) as exc:
        fail(f"cannot read checksums file {path}: {exc}")
    result: dict[str, str] = {}
    for number, line in enumerate(lines, 1):
        stripped = line.strip()
        if not stripped:
            continue
        parts = stripped.split(maxsplit=1)
        if len(parts) != 2 or not SHA256_PATTERN.fullmatch(parts[0]):
            fail(f"invalid SHA256 entry on line {number} of {path}")
        name = parts[1].lstrip("*").strip()
        if not name:
            fail(f"missing filename on line {number} of {path}")
        basename = Path(name).name
        if basename in result:
            fail(f"duplicate checksum filename: {basename}")
        result[basename] = parts[0].lower()
    return result


def artifact_names(text: str, version: str | None) -> list[str]:
    if version is not None:
        text = text.replace("{{VERSION}}", version)
        text = text.replace("#{version}", version)
    names: list[str] = []
    for url in re.findall(r"https?://[^\s\"']+", text):
        name = Path(urlparse(url).path).name
        if name and name not in names:
            names.append(name)
    return names


def checksum_for_placeholder(
    placeholder: str,
    names: list[str],
    checksums: dict[str, str],
) -> str | None:
    if placeholder == "CLI_SHA256":
        candidates = [name for name in names if "cli" in name.lower()]
    elif placeholder == "DMG_SHA256":
        candidates = [name for name in names if name.lower().endswith(".dmg")]
    else:
        candidates = names
    for name in candidates:
        if name in checksums:
            return checksums[name]
    return None


def render_text(
    relative_path: Path,
    source: str,
    version: str | None,
    checksums: dict[str, str] | None,
) -> tuple[str, list[str]]:
    rendered = source
    if version is not None:
        rendered = rendered.replace("{{VERSION}}", version)
    unresolved: list[str] = []
    names = artifact_names(source, version)
    checksums = checksums or {}
    for placeholder in sorted(set(PLACEHOLDER_PATTERN.findall(rendered))):
        if placeholder == "VERSION":
            unresolved.append("{{VERSION}}")
            continue
        value = checksum_for_placeholder(placeholder, names, checksums)
        token = "{{" + placeholder + "}}"
        if value is None:
            unresolved.append(token)
        else:
            rendered = rendered.replace(token, value)
    if checksums and unresolved:
        fail(f"{relative_path} has no matching checksum for: {', '.join(unresolved)}")
    return rendered, unresolved


def yaml_scalar_is_valid(value: str, path: Path, line_number: int) -> None:
    value = value.strip()
    if not value:
        return
    if value.startswith('"'):
        try:
            parsed = json.loads(value)
        except json.JSONDecodeError as exc:
            fail(f"invalid YAML quoted scalar in {path} line {line_number}: {exc}")
        if not isinstance(parsed, str):
            fail(f"invalid YAML string scalar in {path} line {line_number}")
    elif value.startswith("'"):
        if len(value) < 2 or not value.endswith("'"):
            fail(f"unterminated YAML quote in {path} line {line_number}")
    elif '"' in value or "'" in value:
        fail(f"unexpected quote in YAML scalar in {path} line {line_number}")


def validate_yaml(text: str, path: Path) -> None:
    if "\t" in text:
        fail(f"tabs are not valid indentation in {path}")
    documents = re.split(r"^---\s*$", text, flags=re.MULTILINE)
    if len(documents) != 3:
        fail(f"{path} must contain version, locale, and installer YAML documents")
    required = (
        {"PackageIdentifier", "PackageVersion", "DefaultLocale", "ManifestType", "ManifestVersion"},
        {"PackageIdentifier", "PackageVersion", "PackageLocale", "PackageName", "ManifestType", "ManifestVersion"},
        {"PackageIdentifier", "PackageVersion", "InstallerType", "Installers", "ManifestType", "ManifestVersion"},
    )
    for document_index, document in enumerate(documents):
        top_keys: set[str] = set()
        for line_number, line in enumerate(document.splitlines(), 1):
            if not line.strip() or line.lstrip().startswith("#"):
                continue
            if line.startswith(" "):
                stripped = line.lstrip()
                if stripped.startswith("- "):
                    item = stripped[2:].strip()
                    if not item:
                        fail(f"empty YAML list item in {path} line {line_number}")
                    if ":" in item:
                        key, value = item.split(":", 1)
                        if not YAML_KEY_PATTERN.fullmatch(key.strip()):
                            fail(f"invalid YAML key in {path} line {line_number}")
                        yaml_scalar_is_valid(value, path, line_number)
                    continue
                if ":" not in stripped:
                    fail(f"invalid YAML mapping in {path} line {line_number}")
                key, value = stripped.split(":", 1)
                if not YAML_KEY_PATTERN.fullmatch(key.strip()):
                    fail(f"invalid YAML key in {path} line {line_number}")
                yaml_scalar_is_valid(value, path, line_number)
                continue
            if ":" not in line:
                fail(f"invalid YAML mapping in {path} line {line_number}")
            key, value = line.split(":", 1)
            if not YAML_KEY_PATTERN.fullmatch(key.strip()):
                fail(f"invalid YAML key in {path} line {line_number}")
            top_keys.add(key.strip())
            yaml_scalar_is_valid(value, path, line_number)
        missing = required[document_index] - top_keys
        if missing:
            fail(f"{path} document {document_index + 1} is missing: {sorted(missing)}")


def validate_json(text: str, path: Path) -> None:
    try:
        value = json.loads(text)
    except json.JSONDecodeError as exc:
        fail(f"invalid JSON in {path}: {exc}")
    if not isinstance(value, dict):
        fail(f"{path} must contain a JSON object")
    for key in ("version", "url", "hash", "autoupdate"):
        if key not in value:
            fail(f"{path} is missing JSON key: {key}")


def validate_rendered(relative_path: Path, text: str) -> None:
    if relative_path.suffix == ".json":
        validate_json(text, relative_path)
    elif relative_path.suffix == ".yaml":
        validate_yaml(text, relative_path)
    elif relative_path.suffix == ".rb":
        if 'cask "flint"' not in text or 'resource "flint-cli"' not in text:
            fail(f"{relative_path} does not contain the Flint Cask and CLI resource")


def validate_templates() -> dict[Path, str]:
    sources: dict[Path, str] = {}
    for relative_path in TEMPLATE_FILES:
        source = read_template(relative_path)
        validate_rendered(relative_path, source)
        sources[relative_path] = source
    return sources


def parse_version(value: str) -> str:
    if not VERSION_PATTERN.fullmatch(value):
        raise argparse.ArgumentTypeError(
            "version must match [A-Za-z0-9][A-Za-z0-9._+-]{0,63}"
        )
    return value


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", type=parse_version, help="release version")
    parser.add_argument("--checksums", type=Path, help="SHA256SUMS-style checksum file")
    parser.add_argument("--output-dir", type=Path, help="directory for rendered manifests")
    parser.add_argument("--dry-run", action="store_true", help="validate without writing files")
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.version is None and not args.dry_run:
        parser.error("--version is required unless --dry-run is used")
    try:
        sources = validate_templates()
        checksums = parse_checksums(args.checksums) if args.checksums else None
        rendered: dict[Path, tuple[str, list[str]]] = {
            path: render_text(path, source, args.version, checksums)
            for path, source in sources.items()
        }
        for path, (text, _) in rendered.items():
            validate_rendered(path, text)
        if args.dry_run:
            print(f"Dry run OK: validated {len(sources)} manifest templates.")
            return 0
        output_dir = args.output_dir
        if output_dir is None:
            output_dir = Path(tempfile.mkdtemp(prefix="flint-manifests-"))
        output_dir.mkdir(parents=True, exist_ok=True)
        for relative_path, (text, _) in rendered.items():
            destination = output_dir / relative_path
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_text(text, encoding="utf-8", newline="\n")
        unresolved = sorted({token for _, (_, values) in rendered.items() for token in values})
        print(f"Rendered {len(rendered)} manifests to {output_dir}")
        if unresolved:
            print("Unresolved placeholders: " + ", ".join(unresolved), file=sys.stderr)
        return 0
    except ManifestError as exc:
        print(f"render-manifests.py: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
