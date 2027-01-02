#!/usr/bin/env python3
"""Offline checks for Flint's Markdown pages. Run from any working directory."""

from __future__ import annotations

from collections import Counter
import html
import os
from pathlib import Path
import posixpath
import re
import stat
import sys
import unicodedata
from urllib.parse import unquote


ROOT = Path(__file__).resolve().parents[1]
MARKDOWN = {".md", ".markdown", ".mdown"}
SKIP = {".git", ".dart_tool", ".venv", "__pycache__", "node_modules", ".flint"}
OUTPUT = {"target", "dist", "TMP", "apps/desktop/build"}
HOMES = ("README.md", "README.zh-CN.md")
GUIDES = (
    "USER_GUIDE", "FAQ", "CLI", "PROTOCOLS", "SECURITY", "ARCHITECTURE",
    "CROSS_PLATFORM_BUILD", "MCP_TEMPLATES", "HOOKS", "RELEASING", "SANDBOX",
)

# Scan raw text, including comments and code examples. Never print matching text.
RULES = {
    "internal terminology": re.compile(
        r"(?<![a-z0-9])l[ _-]?[123](?![a-z0-9])|(?<!\d)4\s*kib(?![a-z])"
        r"|(?:三|3)\s*级\s*(?:权\s*限|审\s*批)|\b(?:risk|permission)[_-]?level[123]\b"
        r"|(?<![a-z0-9])(?:askstate|taskstate|stepstate|workflowstagekind|sessionstatus|"
        r"desktop(?:reply|command)\w*|sessioncontroller|wireu64|awaiting(?:plan)?approval|"
        r"mcp_discovery_failed|workspace_verification_failed|budgetexceeded|failedcheck|"
        r"awaitingreview)(?![a-z0-9])|(?-i:Instance of '[A-Z]\w*')", re.I
    ),
    "private account name": re.compile(r"(?<![a-z0-9])administrator(?![a-z0-9])|管理员", re.I),
    "private document name": re.compile(
        r"(?<![a-z0-9])(?:agents?|handoff|claude|codex|internal|private|"
        r"roadmap|planning|plans?|tasks?|todo|swarm|backlog|sprint|wave[-_ ]?\d+)"
        r"(?:[-_.][\w.-]+)?\.(?:md|markdown|mdown|txt)(?![a-z0-9])"
        r"|(?<![a-z0-9])(?:\.codex|\.agents|tmp|internal)(?:[\\/][\w.-]+)+"
        r"\.(?:md|markdown|mdown)(?![a-z0-9])", re.I
    ),
    "internal iteration number": re.compile(r"(?<![a-z0-9])sprint[\s_#-]*\d+", re.I),
    "local absolute path": re.compile(
        r"(?<![a-z0-9])[a-z]:[\\/][^\s\x60]|file:[\\/]|\\\\[^\\\s]+\\"
        r"|(?<![:/])//[^/\s]+/(?:[a-z]\$|users|profiles)/"
        r"|(?<![a-z0-9_:./-])/(?:home|users|root|tmp|var|private|mnt|volumes|"
        r"opt|etc|usr|srv|media|work|workspaces?|projects?|data|path|repos?|"
        r"applications|library|code|builds|checkout)(?:/|(?=[\s\x60]|$))", re.I
    ),
    "possible credential": re.compile(
        r"(?<![a-zA-Z0-9])(?:sk-|rk-|gh[pousr]_|github_pat_|xox[baprs]-|AIza|AKIA|ASIA)[\w-]{10,}"
        r"|\beyJ[\w-]{8,}\.[\w-]+\.[\w-]+"
        r"|-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----"
        r"|://[^/\s:]+:[^/\s@]+@"
        r"|(?i:\b(?:bearer\s+(?!(?:authentication|authorization|credentials?)\b)"
        r"|authorization\s*:\s*basic\s+)[a-z0-9._~+/=-]{8,}"
        r"|(?:api[-_ ]?key|password|secret|token|access[-_ ]?key)['\"]?\s*[:=]\s*"
        r"['\"]?[a-z0-9._~+/=-]{6,})"
    ),
}

DIGEST = re.compile(r"[0-9a-f]{64}", re.I)
FENCE = re.compile(r"^ {0,3}(`{3,}|~{3,})")
SHELL_BLOCK = re.compile(r"^(`{3,}|~{3,})(?:sh|bash|powershell)[ \t]*\n(.*?)^\1[ \t]*$", re.M | re.S)
INLINE_CODE = re.compile(r"(?<!`)(`+)(?!`)[^\n]*?(?<!`)\1(?!`)")
HEADING = re.compile(r"^ {0,3}(#{1,6})[ \t]+(.+)")
ATTRIBUTE = r"""\s*=\s*("[^"]*"|'[^']*'|[^\s"'=<>]+)"""
EXPLICIT = re.compile(r"<[a-z][^>]*?\s(?:id|name)" + ATTRIBUTE, re.I)
BRACKET = re.compile(r"\\.|[\[\]]")
LINK_END = re.compile(r"""(?:\s+(?:"[^"]*"|'[^']*'|\([^)]*\)))?\s*\)""")
REFERENCE = re.compile(r"^ {0,3}\[([^\]\n]+)\]:[ \t]*(?:\n[ \t]*)?(<[^>\n]+>|\S+)", re.M)
REFERENCE_USE = re.compile(r"(?<!\\)\[([^\[\]\n]+)\]\[([^\[\]\n]*)\]")
SHORT_REFERENCE = re.compile(r"(?<![!\\\]])\[([^\[\]\n]+)\](?![:(\[])")
HTML_LINK = re.compile(r"<(?:a\b[^>]*?\shref|img\b[^>]*?\ssrc)" + ATTRIBUTE, re.I)


def is_link(path: Path) -> bool:
    # Windows directory junctions can point outside the tree without being symlinks.
    if os.name == "nt":
        return bool(path.lstat().st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT)
    return path.is_symlink()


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
            and not is_link(base / d)
        ]
        paths.add(relative.as_posix())
        for name in names:
            path = base / name
            if is_link(path):
                continue
            key = (relative / name).as_posix()
            paths.add(key)
            if path.suffix.lower() in MARKDOWN:
                pages[key] = path.read_text(encoding="utf-8-sig")
    return paths, pages


def prose(text: str) -> str:
    """Omit code blocks and HTML comments while preserving line numbers."""
    closing = None
    comment = False
    lines = []
    for line in text.splitlines():
        if closing:
            if closing.fullmatch(line):
                closing = None
            lines.append("")
            continue
        if not comment and (match := FENCE.match(line)):
            fence = match[1]
            closing = re.compile(rf" {{0,3}}{fence[0]}{{{len(fence)},}}\s*")
            lines.append("")
            continue
        if comment:
            _, end, line = line.partition("-->")
            comment = not end
        elif (not lines or not lines[-1].strip()) and line.startswith(("    ", "\t")):
            lines.append("")
            continue
        # A literal comment opener inside a code span must not hide later links.
        if "<!--" in line:
            line = INLINE_CODE.sub(lambda m: m[0].replace("<!--", "&lt;!--"), line)
        while "<!--" in line:
            before, _, rest = line.partition("<!--")
            _, end, after = rest.partition("-->")
            comment = not end
            line = before + after
        lines.append(line)
    return "\n".join(lines)


def slug(title: str) -> str:
    """GitHub-style heading IDs, retaining Unicode letters, numbers and marks."""
    title = re.sub(r"\s+#+\s*$", "", title)
    # Keep code text literal, including paired underscores and angle brackets.
    code = []

    def protect(match):
        code.append(match[0].strip("\x60").strip())
        return f"\0{len(code)-1}\0"

    title = INLINE_CODE.sub(protect, title.replace("\0", ""))
    title = re.sub(r"!?\[([^]]*)\](?:\((?:[^()]|\([^()]*\))*\)|\[[^]]*\])", r"\1", title)
    title = re.sub(r"<[^>]+>", "", title)
    title = re.sub(r"(?<!\w)_{1,2}(.+?)_{1,2}(?!\w)", r"\1", title)
    title = re.sub(r"\0(\d+)\0", lambda m: code[int(m[1])], html.unescape(title)).strip().lower()
    return "".join(
        c for c in title if c in " -_" or unicodedata.category(c)[0] in "LMN"
    ).replace(" ", "-")


def heading_lines(body: str):
    """Yield the first line, depth and title of ATX and Setext headings."""
    previous = ""
    for number, line in enumerate(body.splitlines(), 1):
        if match := HEADING.match(line):
            yield number, len(match[1]), match[2]
        elif previous and re.fullmatch(r" {0,3}(?:=+|-+)\s*", line):
            yield number - 1, 1 if line.lstrip().startswith("=") else 2, previous
        else:
            previous = line.strip()
            continue
        previous = ""


def headings(body: str) -> dict[str, int]:
    """Map heading IDs to levels in document order, including duplicate titles."""
    result = {}
    suffixes = {}
    for _, level, title in heading_lines(body):
        base = key = slug(title)
        n = suffixes.get(base, 0)
        while key in result:
            n += 1
            key = f"{base}-{n}"
        suffixes[base] = n
        result[key] = level
    return result


def explicit_ids(body: str) -> set[str]:
    return {html.unescape(value.strip("'\"")) for value in EXPLICIT.findall(INLINE_CODE.sub("", body))}


def inline_links(body: str, *, include_images: bool = True):
    """Match nested labels and balanced parentheses without treating escaped labels as links."""
    labels = []
    for match in BRACKET.finditer(body):
        if match[0] == "[":
            labels.append(match.start())
        elif match[0] == "]" and labels:
            start = labels.pop()
            if not include_images and start and body[start - 1] == "!":
                continue
            if not body.startswith("(", match.end()):
                continue
            start = match.end() + 1
            while start < len(body) and body[start].isspace():
                start += 1
            end = start
            if body.startswith("<", start):
                end = body.find(">", start) + 1
                if not end or "\n" in body[start:end]:
                    continue
            else:
                depth = 0
                while end < len(body):
                    char = body[end]
                    if char == "\\":
                        end += 2
                        continue
                    if char.isspace() or (char == ")" and not depth):
                        break
                    if char == "(":
                        depth += 1
                    elif char == ")":
                        depth -= 1
                    end += 1
            if end > start and LINK_END.match(body, end):
                yield match.start(), body[start:end].strip("<>")


def links(body: str, *, external: bool = False):
    # Keep inline code in headings for slug generation, but ignore example links.
    body = INLINE_CODE.sub("", body)
    matches = list(inline_links(body))
    matches.extend((m.start(), m[2].strip("<>")) for m in REFERENCE.finditer(body))
    matches.extend((m.start(), m[1].strip("'\"")) for m in HTML_LINK.finditer(body))
    for offset, raw in sorted(matches):
        target = html.unescape(raw).strip()
        remote = re.match(r"^(?:[a-z][a-z0-9+.-]*:|//)", target, re.I)
        local_file = re.match(r"^(?:[a-z]:[\\/]|file:)", target, re.I)
        if bool(remote and not local_file) == external:
            yield body.count("\n", 0, offset) + 1, re.sub(r"\\([()])", r"\1", target)


def label(value: str) -> str:
    return " ".join(value.casefold().split())


def missing_references(body: str):
    body = INLINE_CODE.sub("", body)
    defined = {label(m[1]) for m in REFERENCE.finditer(body)}
    for match in REFERENCE_USE.finditer(body):
        if label(match[2] or match[1]) not in defined:
            yield body.count("\n", 0, match.start()) + 1


def has_translation_link(source: str, body: str, counterpart: str) -> bool:
    """An image or an unused reference definition cannot switch languages."""
    body = INLINE_CODE.sub("", body)
    targets = [raw for _, raw in inline_links(body, include_images=False)]
    targets.extend(m[1].strip("'\"") for m in HTML_LINK.finditer(body)
                   if m[0].lower().startswith("<a"))
    refs = {label(m[1]): m[2].strip("<>") for m in REFERENCE.finditer(body)}
    targets.extend(refs[label(m[1])] for m in SHORT_REFERENCE.finditer(body) if label(m[1]) in refs)
    for match in REFERENCE_USE.finditer(body):
        if match.start() and body[match.start() - 1] == "!":
            continue
        key = label(match[2] or match[1])
        if key in refs:
            targets.append(refs[key])
    return any(destination(source, html.unescape(raw).strip())[0] == counterpart for raw in targets)


def destination(source: str, target: str) -> tuple[str, str]:
    path, _, fragment = target.partition("#")
    path = unquote(path.partition("?")[0]).replace("\\", "/")
    if re.match(r"^(?:[a-z]:|file:)", path, re.I):
        return "/", ""
    key = posixpath.join(posixpath.dirname(source), path) if path else source
    return posixpath.normpath(key), unquote(fragment)


def link_error(source: str, target: str, paths: set[str], ids: dict[str, set[str]]) -> str:
    key, fragment = destination(source, target)
    if key == ".." or key.startswith(("../", "/")):
        return "link outside repository"
    if key not in paths:
        return "missing link target or wrong case"
    if fragment:
        if key not in ids:
            key = posixpath.normpath(posixpath.join(key, "README.md"))
        if fragment not in ids.get(key, set()):
            return "missing anchor"
    return ""


def table_keys(body: str) -> list[list[str]]:
    """Check row order and literal first-column shortcuts, flags and commands."""
    rows = []
    for line in body.splitlines():
        if line.startswith("|"):
            first = re.split(r"(?<!\\)\|", line[1:], maxsplit=1)[0]
            rows.append([m[0] for m in INLINE_CODE.finditer(first)])
    return rows


def index_errors(indexes, pairs) -> list[str]:
    """Both home pages have an English and a Chinese column on each guide row."""
    if not all(home in indexes for home in HOMES):
        return []
    guides = {en: zh for en, zh in pairs if en.startswith("docs/")}
    english, chinese = (list(indexes[home].values()) for home in HOMES)
    if english != chinese:
        return ["README.md and README.zh-CN.md: different documentation indexes"]
    if any(len(row) != 2 or guides.get(row[0]) != row[1] for row in english):
        return ["README indexes must pair each English guide with its Chinese translation"]
    if {row[0] for row in english} != set(guides):
        return ["README indexes must cover all bilingual guides"]
    return []


def parity(pages, bodies, sections, local_links, pairs) -> list[str]:
    """Compare translated destinations by page and heading position."""
    indexes = {}
    for home in HOMES:
        if home not in bodies:
            continue
        lines = bodies[home].splitlines()
        rows = {}
        for number, target in local_links[home]:
            key, fragment = destination(home, target)
            if lines[number - 1].startswith("|") and key.startswith("docs/") and not fragment:
                rows.setdefault(number, []).append(key)
        indexes[home] = rows
    errors = index_errors(indexes, pairs)
    translations = dict(pairs)
    translations.update((zh, en) for en, zh in pairs)
    positions = {name: {key: i for i, key in enumerate(ids)} for name, ids in sections.items()}

    def navigation(source, translate):
        for number, target in local_links[source]:
            key, fragment = destination(source, target)
            if key in indexes.get(source, {}).get(number, []) and not fragment:
                continue  # Both indexes use the very same two columns.
            section = positions.get(key, {}).get(fragment, fragment) if fragment else None
            if translate:
                key = translations.get(key, key)
            yield key, section

    def external_targets(name):
        return [target for _, target in links(bodies[name], external=True)]

    def literals(name):
        # A flag moved to a different command section can leave the page-wide
        # multiset unchanged. Allow translations to reorder text within a section.
        body = bodies[name]
        starts = {number for number, _, _ in heading_lines(body)}
        section = 0
        result = Counter()
        for number, line in enumerate(body.splitlines(), 1):
            if number in starts:
                section += 1
            result.update((section, m[0]) for m in INLINE_CODE.finditer(line))
        return result

    for en, zh in pairs:
        label = f"{en} and {zh}"
        for source, counterpart in ((en, zh), (zh, en)):
            if not has_translation_link(source, bodies[source], counterpart):
                errors.append(f"{source}: missing translation link to {counterpart}")
        if list(sections[en].values()) != list(sections[zh].values()):
            errors.append(f"{label}: different heading structure")
        if list(navigation(en, True)) != list(navigation(zh, False)):
            errors.append(f"{label}: different local navigation")
        if external_targets(en) != external_targets(zh):
            errors.append(f"{label}: different external destinations")
        if table_keys(bodies[en]) != table_keys(bodies[zh]):
            errors.append(f"{label}: different table rows, shortcuts or commands")
        elif list(sections[en].values()) == list(sections[zh].values()) and literals(en) != literals(zh):
            errors.append(f"{label}: different inline code")
        if SHELL_BLOCK.findall(pages[en]) != SHELL_BLOCK.findall(pages[zh]):
            errors.append(f"{label}: different command examples")
    return errors


def content_errors(name: str, text: str):
    """Scan source and rendered escapes, including examples, without echoing matches."""
    previous = ""
    for number, line in enumerate(text.splitlines(), 1):
        decoded = unicodedata.normalize("NFKC", html.unescape(unquote(html.unescape(line))))
        decoded = re.sub("[\u200b-\u200d\ufeff]", "", decoded)
        forms = (line, decoded) if decoded != line else (line,)
        # The upstream archive checksum is part of this vendored source citation.
        citation = (
            name == "vendor/private-fs/FLINT-PATCH.md"
            and previous.startswith("Source: crates.io ") and previous.endswith("SHA-256")
            and re.fullmatch(r"`[0-9a-fA-F]{64}`\.", line)
        )
        if not citation and any(DIGEST.search(value) for value in forms):
            yield f"{name}:{number}: full digest"
        for reason, rule in RULES.items():
            if any(rule.search(value) for value in forms):
                yield f"{name}:{number}: {reason}"
        previous = line


def guide_pairs(pages: dict[str, str]) -> tuple[list[tuple[str, str]], list[str]]:
    """Accept either translation layout, but never silently choose between two copies."""
    en = set()
    zh = {}
    errors = []
    for name in sorted(pages):
        if not name.startswith(("docs/", "benches/")):
            continue
        base, ext = posixpath.splitext(name)
        if name.startswith("docs/zh-CN/"):
            original = "docs/" + name.removeprefix("docs/zh-CN/")
        elif base.endswith(".zh-CN"):
            original = base.removesuffix(".zh-CN") + ext
        else:
            en.add(name)
            continue
        if original in zh:
            errors.append(f"{original}: duplicate translations")
        zh[original] = name
    if not any(n.startswith("docs/") for n in en) or not any(n.startswith("docs/") for n in zh):
        errors.append("Missing English or Chinese documentation")
    for name in sorted(en ^ zh.keys()):
        missing = name
        if name in en:
            base, ext = posixpath.splitext(name)
            missing = (base + ".zh-CN" + ext if name.startswith("benches/")
                       else name.replace("docs/", "docs/zh-CN/", 1))
        errors.append(f"{missing}: missing translation")
    return [(name, zh[name]) for name in sorted(en & zh.keys())], errors


def validate(paths: set[str], pages: dict[str, str]) -> tuple[list[str], int, int]:
    pairs, errors = guide_pairs(pages)
    pair_count = len(pairs)

    bodies = {name: prose(text) for name, text in pages.items()}
    sections = {name: headings(body) for name, body in bodies.items()}
    ids = {name: set(sections[name]) | explicit_ids(body) for name, body in bodies.items()}
    local_links = {name: list(links(body)) for name, body in bodies.items()}
    if all(home in pages for home in HOMES):
        pairs.append(HOMES)
    errors.extend(parity(pages, bodies, sections, local_links, pairs))

    count = 0
    for name in sorted(pages):
        errors.extend(content_errors(name, pages[name]))
        for number in missing_references(bodies[name]):
            errors.append(f"{name}:{number}: undefined link reference")
        for number, target in local_links[name]:
            count += 1
            if reason := link_error(name, target, paths, ids):
                errors.append(f"{name}:{number}: {reason}")
    return errors, pair_count, count


def check(root: Path) -> int:
    paths, pages = inventory(root)
    errors, pairs, count = validate(paths, pages)
    for name in HOMES + tuple(f"docs/{guide}.md" for guide in GUIDES):
        if name not in pages:
            errors.append(f"{name}: required documentation missing")
    for error in errors:
        print(error, file=sys.stderr)
    if errors:
        print(f"Documentation check failed ({len(errors)} errors)", file=sys.stderr)
        return 1
    print(f"OK: {len(pages)} Markdown files, {pairs} bilingual pairs, {count} local links")
    return 0


if __name__ == "__main__":
    raise SystemExit(check(ROOT))
