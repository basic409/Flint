import 'package:material_ui/material_ui.dart';

import 'tokens.dart';

/// Common fence info forms include a language, a filename, or both.
/// Preserve the spelling of paths (including spaces in quoted filenames).
({String language, String? path}) parseFenceInfo(String info) {
  final raw = info.trim();
  if (raw.isEmpty) return (language: 'code', path: null);
  final first = raw.split(RegExp(r'\s+')).first;
  final pathOnly =
      first.contains('/') ||
      first.contains(r'\') ||
      first.contains('.') ||
      first.contains('=');
  final hint = pathOnly ? raw : raw.substring(first.length).trim();
  final match = RegExp(
    r'''^(?:(?:file(?:name)?|path|title)=)?(?:"([^"]+)"|'([^']+)'|(.+))$''',
    caseSensitive: false,
  ).firstMatch(hint);
  final candidate = match?[1] ?? match?[2] ?? match?[3];
  final path =
      candidate != null &&
          (candidate.contains(RegExp(r'[/\\.]')) ||
              hint.contains('=') ||
              const {'Makefile', 'Dockerfile'}.contains(candidate))
      ? candidate
      : null;
  final language = pathOnly ? inferLanguageFromPath(path) ?? 'code' : first;
  return (language: language, path: path);
}

/// Infer a normalized language identifier from a file path or fenced info string.
String? inferLanguageFromPath(String? pathOrHint) {
  if (pathOrHint == null || pathOrHint.trim().isEmpty) return null;
  var clean = pathOrHint.trim().toLowerCase();
  final hash = clean.indexOf(' #l');
  if (hash > 0) clean = clean.substring(0, hash).trim();
  final space = clean.indexOf(' ');
  if (space > 0 && !clean.contains('.') && !clean.contains('/')) {
    clean = clean.substring(0, space);
  }
  final dot = clean.lastIndexOf('.');
  final ext = dot >= 0 && dot + 1 < clean.length
      ? clean.substring(dot + 1)
      : clean;
  return switch (ext) {
    'rs' || 'rust' => 'rust',
    'dart' => 'dart',
    'ts' || 'tsx' || 'mts' || 'cts' || 'typescript' => 'ts',
    'js' || 'jsx' || 'mjs' || 'cjs' || 'javascript' => 'js',
    'py' || 'python' => 'py',
    'c' || 'h' || 'cc' || 'cpp' || 'cxx' || 'hpp' || 'c++' => 'cpp',
    'json' || 'jsonc' || 'jsonl' => 'json',
    'yaml' || 'yml' || 'toml' => 'yaml',
    'sh' || 'bash' || 'zsh' || 'ps1' || 'pwsh' || 'powershell' => 'sh',
    'css' || 'scss' || 'less' => 'css',
    'html' || 'htm' || 'xml' || 'svg' => 'html',
    'md' || 'markdown' => 'md',
    'sql' => 'sql',
    'patch' || 'diff' => 'diff',
    _ => null,
  };
}

/// Short crisp monochrome badge label for file rows (Antigravity-style).
String? fileTypeBadge(String? detail) {
  if (detail == null || detail.trim().isEmpty) return null;
  final lang = inferLanguageFromPath(detail);
  return switch (lang) {
    'rust' => 'RS',
    'dart' => 'DART',
    'ts' => 'TS',
    'js' => 'JS',
    'py' => 'PY',
    'cpp' => 'C++',
    'json' => 'JSON',
    'yaml' => 'YAML',
    'sh' => 'SH',
    'css' => 'CSS',
    'html' => 'HTML',
    'md' => 'MD',
    'sql' => 'SQL',
    _ => null,
  };
}

const _keywords = <String>{
  'abstract',
  'as',
  'async',
  'await',
  'bool',
  'break',
  'case',
  'catch',
  'class',
  'const',
  'continue',
  'crate',
  'default',
  'def',
  'defer',
  'do',
  'double',
  'dyn',
  'elif',
  'else',
  'enum',
  'export',
  'extends',
  'extern',
  'false',
  'final',
  'finally',
  'fn',
  'for',
  'from',
  'func',
  'function',
  'if',
  'impl',
  'implements',
  'import',
  'in',
  'int',
  'interface',
  'is',
  'late',
  'let',
  'loop',
  'match',
  'mixin',
  'mod',
  'move',
  'mut',
  'namespace',
  'new',
  'None',
  'null',
  'override',
  'package',
  'pass',
  'private',
  'protected',
  'pub',
  'public',
  'raise',
  'ref',
  'required',
  'return',
  'sealed',
  'self',
  'Self',
  'static',
  'String',
  'struct',
  'super',
  'switch',
  'template',
  'this',
  'throw',
  'trait',
  'true',
  'True',
  'False',
  'try',
  'type',
  'typedef',
  'typeof',
  'undefined',
  'unsafe',
  'use',
  'using',
  'var',
  'virtual',
  'void',
  'where',
  'while',
  'with',
  'yield',
};

const _shellCommands = <String>{
  'bash',
  'cargo',
  'cat',
  'cd',
  'chmod',
  'cp',
  'curl',
  'dart',
  'docker',
  'echo',
  'export',
  'flutter',
  'gh',
  'git',
  'go',
  'grep',
  'ls',
  'make',
  'mkdir',
  'mv',
  'node',
  'npm',
  'npx',
  'pip',
  'pnpm',
  'pwsh',
  'pytest',
  'python',
  'python3',
  'rg',
  'rm',
  'rustc',
  'sh',
  'sudo',
  'tar',
  'uv',
  'yarn',
};

final _tokenPattern = RegExp(
  // 1: line comment, 2: block comment, 3: string literal, 4: number,
  // 5: annotation/macro/shell-var, 6: shell flag, 7: identifier/type
  r'(//[^\n]*|#(?![0-9a-fA-F]{3,8}\b)[^\n]*)|'
  r'(/\*[\s\S]*?\*/)|'
  r'("(?:\\.|[^"\\\n])*"|'
  "'(?:\\\\.|[^'\\\\\\n])*'|"
  r'`(?:\\.|[^`\\])*`)|'
  r'(\b0x[0-9a-fA-F_]+\b|\b\d+(?:\.\d+)?\b)|'
  r'(@[A-Za-z_]\w*|#\[[^\]]+\]|\$\{?[A-Za-z_]\w*\}?)|'
  r'((?:^|(?<=\s))--?[A-Za-z][A-Za-z0-9_-]*)|'
  r'(\b[A-Za-z_]\w*\b)',
  multiLine: true,
);

/// Builds a fast, bounded, syntax-highlighted [TextSpan] for code blocks and
/// file-read outputs. Falls back gracefully to plain monospace for huge blobs.
TextSpan buildHighlightedCodeSpan(
  String code, {
  String? language,
  required bool dark,
  required FlintPalette palette,
  double fontSize = 13,
  double height = 1.55,
}) {
  final base = FlintText.code.copyWith(
    fontSize: fontSize,
    height: height,
    color: palette.fg,
  );
  if (code.isEmpty || code.length > 64 * 1024) {
    return TextSpan(text: code, style: base);
  }
  final lang = inferLanguageFromPath(language);
  final useHashComment = lang == 'py' || lang == 'sh' || lang == 'yaml';

  // Preserve the token hierarchy in monochrome using tone and weight.
  final commentColor = palette.muted;
  final keywordColor = palette.fg;
  final stringColor = Color.lerp(palette.fg, palette.muted, 0.7)!;
  final numberColor = dark ? Colors.white : Colors.black;
  final typeColor = Color.lerp(palette.fg, palette.muted, 0.25)!;
  final fnColor = Color.lerp(palette.fg, palette.muted, 0.45)!;

  final spans = <TextSpan>[];
  var cursor = 0;

  for (final m in _tokenPattern.allMatches(code)) {
    final start = m.start;
    final end = m.end;
    final comment = m.group(1);
    if (comment != null && comment.startsWith('#') && !useHashComment) {
      continue;
    }
    final text = code.substring(start, end);
    Color? color;
    FontWeight? weight;
    if (comment != null || m.group(2) != null) {
      color = commentColor;
    } else if (m.group(3) != null) {
      color = stringColor;
    } else if (m.group(4) != null) {
      color = numberColor;
    } else if (m.group(5) != null) {
      color = typeColor;
    } else if (m.group(6) != null) {
      if (lang == 'sh') {
        color = numberColor;
      }
    } else if (m.group(7) != null) {
      if (lang == 'sh' && _shellCommands.contains(text)) {
        color = fnColor;
        weight = FontWeight.w500;
      } else if (_keywords.contains(text)) {
        color = keywordColor;
        weight = FontWeight.w600;
      } else if (text.isNotEmpty &&
          text.codeUnitAt(0) >= 65 &&
          text.codeUnitAt(0) <= 90) {
        color = typeColor;
      } else if (end < code.length && code.codeUnitAt(end) == 40) {
        // Followed by '(' -> function call / definition
        color = fnColor;
        weight = FontWeight.w500;
      }
    }
    // Leave plain identifiers and surrounding whitespace in one run.
    if (color == null) continue;
    if (start > cursor) {
      spans.add(TextSpan(text: code.substring(cursor, start)));
    }
    spans.add(
      TextSpan(
        text: text,
        style: TextStyle(color: color, fontWeight: weight),
      ),
    );
    // Dense machine-generated input can be tiny in bytes but huge in spans.
    if (spans.length >= 4096) return TextSpan(text: code, style: base);
    cursor = end;
  }

  if (cursor < code.length) {
    spans.add(TextSpan(text: code.substring(cursor)));
  }
  return TextSpan(style: base, children: spans);
}
