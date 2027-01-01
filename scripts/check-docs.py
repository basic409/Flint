#!/usr/bin/env python3
"""Offline checks for Flint's Markdown pages. Run from any working directory."""

from __future__ import annotations

import html
import os
from pathlib import Path
import posixpath
import re
import sys
import unicodedata
from urllib.parse import unquote


ROOT = Path(__file__).resolve().parents[1]
MARKDOWN = {".md", ".markdown", ".mdown"}
SKIP = {".git", ".dart_tool", ".venv", "__pycache__", "node_modules", ".flint"}
OUTPUT = {"target", "dist", "TMP", "apps/desktop/build"}

# Scan raw text, including comments and code examples. Never print matching text.
RULES = {
    "internal terminology": re.compile(
        r"(?<![a-z0-9])l[123](?![a-z0-9])|(?<!\d)4\s*kib(?![a-z])|三\s*级\s*权限", re.I
    ),
    "private document name": re.compile(
        r"(?<![a-z0-9])(?:agents?|handoff|claude|codex|internal|private|"
        r"roadmap|planning|plans?|tasks?|todo|swarm|wave[-_ ]?\d+)"
        r"(?:[-_.][\w.-]+)?\.md(?![a-z0-9])", re.I
    ),
    "local absolute path": re.compile(
        r"(?<![a-z0-9])[a-z]:[\\/][^\s\x60]|file://|\\\\[^\\\s]+\\"
        r"|(?<![a-z0-9_:/])/(?:home|users|root|tmp|var|private|mnt|volumes|"
        r"opt|etc|usr|srv|media|work|workspaces?|projects?|data|path|repos?)/", re.I
    ),
    "possible credential": re.compile(
        r"(?<![a-zA-Z0-9])(?:sk-|rk-|gh[pousr]_|github_pat_|xox[baprs]-|AIza|AKIA|ASIA)[\w-]{10,}"
        r"|\beyJ[\w-]{8,}\.[\w-]+\.[\w-]+"
        r"|-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----"
        r"|://[^/\s:]+:[^/\s@]+@"
        r"|(?i:\b(?:bearer|authorization\s*:\s*basic)\s+[a-z0-9._~+/=-]{8,}"
        r"|(?:api[-_ ]?key|password|secret|token|access[-_ ]?key)['\"]?\s*[:=]\s*"
        r"['\"]?[a-z0-9._~+/=-]{6,})"
    ),
}

DIGEST = re.compile(r"(?<![0-9a-f])[0-9a-f]{64}(?![0-9a-f])", re.I)
FENCE = re.compile(r"^ {0,3}(`{3,}|~{3,})")
INLINE_CODE = re.compile(r"(`+)[^`\n]*?\1")
HEADING = re.compile(r"^ {0,3}#{1,6}[ \t]+(.+)")
EXPLICIT = re.compile(r"""<[a-z][^>]*?\s(?:id|name)=["']([^"']+)["']""", re.I)
# Match the destination after the closing label, including nested linked images.
LINK = re.compile(
    r"(?<!\\)\]\(\s*(<[^>\n]+>|(?:\\.|[^()\s\\]|\((?:\\.|[^()\\])*\))+)"
    r"""(?:\s+(?:"[^"]*"|'[^']*'|\([^)]*\)))?\s*\)"""
)
REFERENCE = re.compile(r"^ {0,3}\[[^\]\n]+\]:[ \t]*(<[^>\n]+>|\S+)", re.M)
HTML_LINK = re.compile(r"""<(?:a|img)\b[^>]*?\s(?:href|src)=["']([^"']+)["']""", re.I)


def inventory(root: Path) -> tuple[set[str], dict[str, str]]:
    """Keep exact path spelling even when the host filesystem ignores case."""
    paths = {"."}
    pages = {}
    for directory, dirs, names in os.walk(root):
        base = Path(directory)
        relative = base.relative_to(root)
        dirs[:] = [
            d for d in dirs
            if d not in SKIP and (relative / d).as_posix() not in OUTPUT
            and not (base / d).is_symlink()
            and (base / d).resolve().is_relative_to(root)
        ]
        paths.add(relative.as_posix())
        for name in names:
            path = base / name
            if path.is_symlink():
                continue
            key = (relative / name).as_posix()
            paths.add(key)
            if path.suffix.lower() in MARKDOWN:
                pages[key] = path.read_text(encoding="utf-8-sig")
    return paths, pages


def prose(text: str) -> str:
    """Omit fenced examples and HTML comments while preserving line numbers."""
    closing = None
    lines = []
    for line in text.splitlines():
        if closing:
            if closing.fullmatch(line):
                closing = None
        elif match := FENCE.match(line):
            fence = match[1]
            closing = re.compile(rf" {{0,3}}{fence[0]}{{{len(fence)},}}\s*")
        else:
            lines.append(line)
            continue
        lines.append("")
    return re.sub(r"<!--.*?-->", lambda m: "\n" * m[0].count("\n"), "\n".join(lines), flags=re.S)


def slug(title: str) -> str:
    """GitHub-style heading IDs, retaining Unicode letters, numbers and marks."""
    title = re.sub(r"\s+#+\s*$", "", title)
    title = re.sub(r"!?\[([^]]*)\]\([^)]+\)", r"\1", title)
    title = re.sub(r"<[^>]+>", "", title)
    title = re.sub(r"(?<!\w)_{1,2}(.+?)_{1,2}(?!\w)", r"\1", title)
    title = html.unescape(title).strip().lower()
    return "".join(
        c for c in title if c in " -_" or unicodedata.category(c)[0] in "LMN"
    ).replace(" ", "-")


def anchors(body: str) -> set[str]:
    headings = set()
    previous = ""
    for line in body.splitlines():
        if match := HEADING.match(line):
            title = match[1]
        elif previous and re.fullmatch(r" {0,3}(?:=+|-+)\s*", line):
            title = previous
        else:
            previous = line.strip()
            continue
        previous = ""
        base = key = slug(title)
        n = 0
        while key in headings:
            n += 1
            key = f"{base}-{n}"
        headings.add(key)
    return headings.union(EXPLICIT.findall(INLINE_CODE.sub("", body)))


def links(body: str):
    # Keep inline code in headings for slug generation, but ignore example links.
    body = INLINE_CODE.sub("", body)
    for pattern in (LINK, REFERENCE, HTML_LINK):
        for match in pattern.finditer(body):
            target = html.unescape(match[1].strip("<>"))
            if re.match(r"^(?:[a-z][a-z0-9+.-]*:|//)", target, re.I):
                continue
            yield body.count("\n", 0, match.start()) + 1, re.sub(r"\\([()])", r"\1", target)


def link_error(source: str, target: str, paths: set[str], ids: dict[str, set[str]]) -> str:
    path, _, fragment = target.partition("#")
    path = unquote(path.partition("?")[0]).replace("\\", "/")
    key = source
    if path:
        key = posixpath.normpath(posixpath.join(posixpath.dirname(source), path))
        if key == ".." or key.startswith(("../", "/")):
            return "link outside repository"
        if key not in paths:
            return "missing link target or wrong case"
    if fragment:
        if key not in ids:
            key = posixpath.normpath(posixpath.join(key, "README.md"))
        if unquote(fragment) not in ids.get(key, set()):
            return "missing anchor"
    return ""


def validate(paths: set[str], pages: dict[str, str]) -> tuple[list[str], int, int]:
    docs = {p.removeprefix("docs/") for p in pages if p.startswith("docs/")}
    en = {p for p in docs if not p.startswith("zh-CN/")}
    zh = {p.removeprefix("zh-CN/") for p in docs if p.startswith("zh-CN/")}
    errors = []
    if not en or not zh:
        errors.append("Missing English or Chinese documentation")
    for name in sorted(en ^ zh):
        missing = "docs/zh-CN/" if name in en else "docs/"
        errors.append(f"{missing}{name}: missing translation")

    bodies = {name: prose(text) for name, text in pages.items()}
    ids = {name: anchors(body) for name, body in bodies.items()}
    # Both home pages list the same guides in the same order.
    indexes = []
    for home in ("README.md", "README.zh-CN.md"):
        if home in bodies:
            indexes.append([
                target for _, target in links(bodies[home])
                if target.startswith("docs/") and "#" not in target
            ])
    if len(indexes) == 2 and indexes[0] != indexes[1]:
        errors.append("README.md and README.zh-CN.md: different documentation indexes")

    count = 0
    for name in sorted(pages):
        lines = pages[name].splitlines()
        for number, line in enumerate(lines, 1):
            # Preserve upstream checksum citations in vendored source notes.
            citation = name.startswith("vendor/") and number > 1 and "SHA-256" in lines[number - 2]
            if not citation and DIGEST.search(line):
                errors.append(f"{name}:{number}: full digest")
            for reason, rule in RULES.items():
                if rule.search(line):
                    errors.append(f"{name}:{number}: {reason}")
        for number, target in links(bodies[name]):
            count += 1
            if reason := link_error(name, target, paths, ids):
                errors.append(f"{name}:{number}: {reason}")
    return errors, len(en & zh), count


def check(root: Path) -> int:
    paths, pages = inventory(root)
    errors, pairs, count = validate(paths, pages)
    for error in errors:
        print(error, file=sys.stderr)
    if errors:
        print(f"Documentation check failed ({len(errors)} errors)", file=sys.stderr)
        return 1
    print(f"OK: {len(pages)} Markdown files, {pairs} bilingual pairs, {count} local links")
    return 0


if __name__ == "__main__":
    raise SystemExit(check(ROOT))
