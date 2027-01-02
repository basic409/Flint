#!/usr/bin/env python3
"""Generate or verify SHA256SUMS.txt from local Flint release artifacts."""

from __future__ import annotations

import argparse
import hashlib
from pathlib import Path
import runpy
import stat
import sys
import tempfile


ROOT = Path(__file__).resolve().parent
RENDERER = runpy.run_path(str(ROOT / "render-manifests.py"))
DESKTOP = {
    "deb": "flint_{version}_amd64.deb",
    "appdir": "Flint.AppDir.tar.gz",
    "dmg": "flint-{version}-macos-arm64.dmg",
}


def digest(path: Path) -> str:
    info = path.lstat()
    if (
        not stat.S_ISREG(info.st_mode) or not info.st_size or info.st_nlink != 1
        or RENDERER["is_link"](path)
    ):
        raise ValueError(f"missing, linked or empty artifact: {path.name}")
    sha = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            sha.update(block)
    return sha.hexdigest()


def write_sums(path: Path, sums: dict[str, str]) -> None:
    data = "".join(f"{sums[name]}  {name}\n" for name in sorted(sums))
    # Finish hashing every input before replacing the previous inventory.
    with tempfile.TemporaryDirectory(dir=path.parent) as staging:
        temporary = Path(staging) / path.name
        temporary.write_bytes(data.encode("ascii"))
        temporary.chmod(0o644)
        temporary.replace(path)


def process(args: argparse.Namespace) -> None:
    directory = args.artifact_dir
    if directory.is_symlink() or not directory.is_dir():
        raise ValueError(f"expected an artifact directory: {directory}")
    archive = f"Flint-v{args.version}-manifests.zip"
    if args.desktop:
        name = DESKTOP[args.desktop].format(version=args.version)
        names = {name}
        path = directory / f"{name}.sha256"
    else:
        names = set(RENDERER["release_names"](args.version).values())
        if args.include_manifests:
            names.add(archive)
        path = directory / "SHA256SUMS.txt"

    # Never select files using paths from a supplied checksum list.
    if RENDERER["is_link"](path) or (path.exists() and path.stat().st_nlink != 1):
        raise ValueError(f"linked checksum file: {path.name}")
    expected = None
    if args.verify or path.exists():
        expected = RENDERER["parse_checksums"](path)
        # Allow the workflow's four-file list to grow by the manifest ZIP only.
        extending = args.include_manifests and not args.verify and set(expected) == names - {archive}
        if not extending and set(expected) != names:
            raise ValueError(f"unexpected or missing entries in {path.name}")

    # Windows and most macOS volumes can open a differently cased name.
    present = {entry.name for entry in directory.iterdir()}
    actual = {}
    for name in sorted(names):
        if name not in present:
            raise ValueError(f"missing artifact with exact filename: {name}")
        actual[name] = digest(directory / name)
        if expected is not None and name in expected and actual[name] != expected[name]:
            raise ValueError(f"SHA256 mismatch: {name}")
    if not args.verify:
        write_sums(path, actual)
    print(f"{'Verified' if args.verify else 'Generated'} {path}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--version", required=True, type=RENDERER["parse_version"])
    parser.add_argument("--artifact-dir", type=RENDERER["local_path"], default=str(ROOT.parent / "dist"))
    parser.add_argument("--verify", action="store_true", help="check the exact inventory and file contents")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--include-manifests", action="store_true", help="include the fifth release file")
    group.add_argument("--desktop", choices=DESKTOP, help="use a standalone desktop .sha256 sidecar")
    args = parser.parse_args()
    try:
        process(args)
    except (OSError, ValueError) as exc:
        print(f"release-checksums.py: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
