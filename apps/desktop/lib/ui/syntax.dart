import 'package:material_ui/material_ui.dart';

import 'tokens.dart';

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
  List<TextRange> changes = const [],
  Color? changeBackground,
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
  var change = 0;

  // Intersect ordered word edits with syntax tokens in one pass. A changed
  // substring can start mid-string or span several differently styled tokens.
  void emit(int start, int end, [TextStyle? style]) {
    while (change < changes.length && changes[change].start < end) {
      final range = changes[change];
      if (start < range.start) {
        spans.add(
          TextSpan(text: code.substring(start, range.start), style: style),
        );
        start = range.start;
      }
      final until = range.end.clamp(start, end);
      spans.add(
        TextSpan(
          text: code.substring(start, until),
          style: (style ?? const TextStyle()).copyWith(
            color: palette.fg,
            backgroundColor: changeBackground,
          ),
        ),
      );
      start = until;
      if (range.end <= end) change++;
      if (start == end) return;
    }
    spans.add(TextSpan(text: code.substring(start, end), style: style));
  }

  for (final m in _tokenPattern.allMatches(code)) {
    final start = m.start;
    final end = m.end;
    final comment = m.group(1);
    if (comment != null && comment.startsWith('#') && !useHashComment) {
      continue;
    }
    if (start > cursor) {
      emit(cursor, start);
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
    emit(
      start,
      end,
      color == null ? null : TextStyle(color: color, fontWeight: weight),
    );
    cursor = end;
  }

  if (cursor < code.length) {
    emit(cursor, code.length);
  }
  return TextSpan(style: base, children: spans);
}

final _diffWord = RegExp(r'[\w$]+|[ \t]+|.', unicode: true);

/// Longest common subsequence of whole tokens. Limit both the initial scan and
/// the matrix so generated lines degrade to the ordinary line tint.
({List<TextRange> removed, List<TextRange> added}) changedWordRanges(
  String before,
  String after,
) {
  const none = (removed: <TextRange>[], added: <TextRange>[]);
  if (before == after || before.length > 2048 || after.length > 2048) {
    return none;
  }
  final a = _diffWord.allMatches(before).take(129).toList();
  final b = _diffWord.allMatches(after).take(129).toList();
  if (a.length > 128 || b.length > 128) return none;
  final lengths = List.generate(
    a.length + 1,
    (_) => List.filled(b.length + 1, 0),
  );
  final oldWords = [for (final m in a) m[0]];
  final newWords = [for (final m in b) m[0]];
  for (var i = a.length - 1; i >= 0; i--) {
    for (var j = b.length - 1; j >= 0; j--) {
      final skipOld = lengths[i + 1][j];
      final skipNew = lengths[i][j + 1];
      lengths[i][j] = oldWords[i] == newWords[j]
          ? 1 + lengths[i + 1][j + 1]
          : skipOld > skipNew
          ? skipOld
          : skipNew;
    }
  }
  void mark(List<TextRange> ranges, Match word) {
    final start = ranges.isNotEmpty && ranges.last.end == word.start
        ? ranges.removeLast().start
        : word.start;
    ranges.add(TextRange(start: start, end: word.end));
  }

  final removed = <TextRange>[];
  final added = <TextRange>[];
  var i = 0, j = 0;
  while (i < a.length || j < b.length) {
    if (i < a.length && j < b.length && oldWords[i] == newWords[j]) {
      i++;
      j++;
    } else if (j == b.length ||
        (i < a.length && lengths[i + 1][j] >= lengths[i][j + 1])) {
      mark(removed, a[i++]);
    } else {
      mark(added, b[j++]);
    }
  }
  return (removed: removed, added: added);
}
