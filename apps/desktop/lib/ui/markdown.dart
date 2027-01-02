import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import '../markdown_blocks.dart';
import 'context_menu.dart';
import 'display_prefs.dart';
import 'primitives.dart';
import 'syntax.dart';
import 'tokens.dart';

final _hunkHeaderPattern = RegExp(
  r'^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@',
);

/// Computes added/removed line counts from a loaded diff body or from the
/// cumulative hunk header stored in an external blob preview.
({int added, int removed})? countDiffDelta(
  HistoryArtifact diff, {
  String? loadedBody,
}) {
  final text =
      loadedBody ??
      switch (diff.body) {
        HistoryBodyInline(:final text) => text.value,
        HistoryBodyExternal(:final blob) => blob.preview.value,
      };
  if (loadedBody != null || diff.body is HistoryBodyInline) {
    var added = 0;
    var removed = 0;
    var isDiff = false;
    for (final line in text.split('\n')) {
      if (line.startsWith('@@ ') ||
          line.startsWith('--- ') ||
          line.startsWith('+++ ')) {
        isDiff = true;
      } else if (line.startsWith('+')) {
        added++;
        isDiff = true;
      } else if (line.startsWith('-')) {
        removed++;
        isDiff = true;
      }
    }
    return isDiff ? (added: added, removed: removed) : null;
  }
  for (final line in text.split('\n')) {
    final m = _hunkHeaderPattern.firstMatch(line);
    if (m != null) {
      final removed = int.tryParse(m.group(2) ?? '1');
      final added = int.tryParse(m.group(4) ?? '1');
      if (removed != null && added != null) {
        return (added: added, removed: removed);
      }
    }
  }
  return null;
}

/// Crisp monochrome Markdown renderer with bordered fenced code blocks,
/// line numbers, tables, lists, quotes, selection-safe inline code pills,
/// and animated copy buttons.
class FlintMarkdown extends StatelessWidget {
  const FlintMarkdown({super.key, required this.text, this.compact = false});

  final String text;
  final bool compact;

  @override
  Widget build(BuildContext context) {
    final buffer = IncrementalBlockBuffer()..push('$text\n');
    final blocks = [...buffer.frozen];
    final tail = buffer.currentActive();
    if (tail != null && tail.text.trim().isNotEmpty) {
      blocks.add(tail);
    }
    if (blocks.isEmpty) {
      return Text(
        text,
        style:
            (compact ? FlintText.body.copyWith(fontSize: 13) : FlintText.body)
                .apply(fontSizeFactor: FlintDisplay.scaleOf(context)),
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: compact ? 6 : 14,
      children: [
        for (final block in blocks)
          if (block.kind == BlockKind.code)
            _CodeBlock(
              language: block.language,
              code: block.text,
              compact: compact,
            )
          else
            _RichParagraphs(text: block.text, compact: compact),
      ],
    );
  }
}

class _CodeBlock extends StatelessWidget {
  const _CodeBlock({
    required this.language,
    required this.code,
    this.compact = false,
  });

  final String language;
  final String code;
  final bool compact;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final dark = Theme.of(context).brightness == Brightness.dark;
    final cleanCode = code.endsWith('\n')
        ? code.substring(0, code.length - 1)
        : code;
    final lines = cleanCode.isEmpty ? const [''] : cleanCode.split('\n');
    final lineCount = lines.length;
    final scale = FlintDisplay.scaleOf(context);
    final fontSize = (compact ? 12.0 : 13.5) * scale;
    final gutterDigits = lineCount.toString().length.clamp(2, 5);
    final gutterWidth =
        FlintDisplay.lineNumberWidth(
          context,
          gutterDigits,
          fontSize,
          digitWidth: 8,
        ) +
        18;
    final label = language.trim().isEmpty ? 'code' : language.trim();

    final content = ClipRRect(
      borderRadius: BorderRadius.circular(10),
      child: Container(
        decoration: BoxDecoration(
          color: p.sidebar,
          borderRadius: BorderRadius.circular(10),
          border: p.hairline,
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            DecoratedBox(
              decoration: BoxDecoration(
                color: p.surface,
                borderRadius: const BorderRadius.vertical(
                  top: Radius.circular(9),
                ),
              ),
              child: Padding(
                padding: const EdgeInsets.fromLTRB(12, 4, 6, 4),
                child: Row(
                  spacing: 8,
                  children: [
                    Expanded(
                      child: Row(
                        spacing: 8,
                        children: [
                          Flexible(
                            child: Text(
                              label,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: FlintText.style(
                                size: 12,
                                weight: FontWeight.w500,
                                color: p.fg,
                                monospace: true,
                              ),
                            ),
                          ),
                          Text(
                            '$lineCount 行',
                            style: FlintText.style(
                              size: 11,
                              color: p.muted,
                              monospace: true,
                            ),
                          ),
                        ],
                      ),
                    ),
                    _CopyChip(text: cleanCode),
                  ],
                ),
              ),
            ),
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 10),
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  SelectionContainer.disabled(
                    child: Container(
                      width: gutterWidth,
                      padding: const EdgeInsets.only(right: 10),
                      child: Text(
                        [for (var i = 1; i <= lineCount; i++) '$i'].join('\n'),
                        textAlign: TextAlign.right,
                        softWrap: false,
                        style: FlintText.code.copyWith(
                          fontSize: fontSize,
                          height: 1.55,
                          color: p.muted,
                        ),
                      ),
                    ),
                  ),
                  Expanded(
                    child: SingleChildScrollView(
                      scrollDirection: Axis.horizontal,
                      padding: const EdgeInsets.symmetric(horizontal: 12),
                      child: Text.rich(
                        buildHighlightedCodeSpan(
                          cleanCode,
                          language: language,
                          dark: dark,
                          palette: p,
                          fontSize: fontSize,
                          height: 1.55,
                        ),
                        softWrap: false,
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
    return FlintMessageTarget(
      text: cleanCode,
      language: language,
      child: content,
    );
  }
}

class _CopyChip extends StatefulWidget {
  const _CopyChip({required this.text});
  final String text;

  @override
  State<_CopyChip> createState() => _CopyChipState();
}

class _CopyChipState extends State<_CopyChip> {
  bool _copied = false;
  bool _hovered = false;

  Future<void> _copy() async {
    await Clipboard.setData(ClipboardData(text: widget.text));
    if (!mounted) return;
    setState(() => _copied = true);
    await Future<void>.delayed(const Duration(milliseconds: 1200));
    if (mounted) setState(() => _copied = false);
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return SelectionContainer.disabled(
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        onEnter: (_) => setState(() => _hovered = true),
        onExit: (_) => setState(() => _hovered = false),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: _copy,
          child: AnimatedContainer(
            duration: FlintMotion.fast,
            height: FlintButtonSize.compact.height,
            padding: const EdgeInsets.symmetric(horizontal: 10),
            decoration: BoxDecoration(
              color: _hovered ? p.hover : p.hover.withValues(alpha: 0.0),
              borderRadius: BorderRadius.circular(7),
            ),
            child: AnimatedSwitcher(
              duration: FlintMotion.fast,
              transitionBuilder: (child, anim) =>
                  FadeTransition(opacity: anim, child: child),
              child: Row(
                key: ValueKey(_copied),
                mainAxisSize: MainAxisSize.min,
                spacing: 5,
                children: [
                  FlintIcon(
                    _copied ? FlintGlyph.check : FlintGlyph.copy,
                    size: 13,
                    color: _copied || _hovered ? p.fg : p.muted,
                  ),
                  Text(
                    _copied ? '已复制' : '复制',
                    style: FlintText.style(
                      size: 12,
                      color: _copied || _hovered ? p.fg : p.muted,
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _RichParagraphs extends StatelessWidget {
  const _RichParagraphs({required this.text, this.compact = false});
  final String text;
  final bool compact;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final scale = FlintDisplay.scaleOf(context);
    final base =
        (compact
                ? FlintText.body.copyWith(fontSize: 13, height: 1.5)
                : FlintText.body)
            .apply(color: p.fg, fontSizeFactor: scale);
    final lines = text.split('\n');
    final widgets = <Widget>[];
    var i = 0;

    while (i < lines.length) {
      final raw = lines[i];
      final trimmed = raw.trim();
      if (trimmed.isEmpty) {
        i++;
        continue;
      }
      if (trimmed == '---' || trimmed == '***' || trimmed == '___') {
        widgets.add(
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 8),
            child: ColoredBox(
              color: p.divider,
              child: const SizedBox(height: 1),
            ),
          ),
        );
        i++;
        continue;
      }
      final heading = _parseHeading(trimmed);
      if (heading != null) {
        final (level, title) = heading;
        final size = compact
            ? switch (level) {
                1 => 14.5,
                2 => 13.5,
                _ => 13.0,
              }
            : switch (level) {
                1 => 18.0,
                2 => 16.0,
                3 => 15.0,
                _ => 14.0,
              };
        widgets.add(
          Padding(
            padding: EdgeInsets.only(
              top: widgets.isEmpty ? 0 : (compact ? 6 : 10),
              bottom: compact ? 2 : 4,
            ),
            child: _inlineText(
              context,
              title,
              base.copyWith(
                fontSize: size * scale,
                fontWeight: FontWeight.w600,
                height: 1.35,
              ),
              p,
            ),
          ),
        );
        i++;
        continue;
      }
      if (i + 1 < lines.length &&
          _isTableRow(trimmed) &&
          _isTableSep(lines[i + 1].trim())) {
        final header = _splitRow(trimmed);
        i += 2;
        final rows = <List<String>>[];
        while (i < lines.length && _isTableRow(lines[i].trim())) {
          rows.add(_splitRow(lines[i].trim()));
          i++;
        }
        widgets.add(
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 6),
            child: _MarkdownTable(header: header, rows: rows, base: base),
          ),
        );
        continue;
      }
      if (trimmed.startsWith('>')) {
        final quotes = <String>[];
        while (i < lines.length && lines[i].trimLeft().startsWith('>')) {
          var q = lines[i].trimLeft().substring(1);
          if (q.startsWith(' ')) q = q.substring(1);
          quotes.add(q);
          i++;
        }
        widgets.add(
          Container(
            margin: const EdgeInsets.symmetric(vertical: 4),
            padding: const EdgeInsets.only(left: 12, top: 2, bottom: 2),
            decoration: BoxDecoration(
              border: Border(left: BorderSide(color: p.active, width: 2)),
            ),
            child: _inlineText(
              context,
              quotes.join('\n'),
              base.copyWith(color: p.muted),
              p,
            ),
          ),
        );
        continue;
      }
      final list = _parseList(raw);
      if (list != null) {
        final (indent, marker, content) = list;
        final markerWidth = marker == '•' ? 16.0 : 22.0;
        final label = Text(marker, style: base.copyWith(color: p.muted));
        widgets.add(
          Padding(
            padding: EdgeInsets.only(left: indent * 14.0, top: 1, bottom: 3),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                if (scale == 1)
                  SizedBox(width: markerWidth, child: label)
                else
                  Container(
                    constraints: BoxConstraints(minWidth: markerWidth),
                    padding: const EdgeInsets.only(right: 4),
                    child: label,
                  ),
                Expanded(child: _inlineText(context, content, base, p)),
              ],
            ),
          ),
        );
        i++;
        continue;
      }
      final para = <String>[];
      while (i < lines.length) {
        final cur = lines[i];
        final t = cur.trim();
        if (t.isEmpty ||
            t == '---' ||
            t == '***' ||
            t == '___' ||
            _parseHeading(t) != null ||
            t.startsWith('>') ||
            _parseList(cur) != null ||
            (i + 1 < lines.length &&
                _isTableRow(t) &&
                _isTableSep(lines[i + 1].trim()))) {
          break;
        }
        para.add(cur);
        i++;
      }
      if (para.isNotEmpty) {
        widgets.add(
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 2),
            child: _inlineText(context, para.join('\n'), base, p),
          ),
        );
      }
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: widgets,
    );
  }
}

class _MarkdownTable extends StatelessWidget {
  const _MarkdownTable({
    required this.header,
    required this.rows,
    required this.base,
  });

  final List<String> header;
  final List<List<String>> rows;
  final TextStyle base;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final scale = FlintDisplay.scaleOf(context);
    final cell = base.copyWith(fontSize: 13 * scale);
    final table = ClipRRect(
      borderRadius: BorderRadius.circular(8),
      child: Table(
        defaultVerticalAlignment: TableCellVerticalAlignment.middle,
        border: TableBorder(horizontalInside: BorderSide(color: p.divider)),
        children: [
          TableRow(
            decoration: BoxDecoration(color: p.surface),
            children: [
              for (final h in header)
                Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 10,
                    vertical: 7,
                  ),
                  child: _inlineText(
                    context,
                    h,
                    cell.copyWith(fontWeight: FontWeight.w500),
                    p,
                  ),
                ),
            ],
          ),
          for (final row in rows)
            TableRow(
              children: [
                for (var c = 0; c < header.length; c++)
                  Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 10,
                      vertical: 7,
                    ),
                    child: _inlineText(
                      context,
                      c < row.length ? row[c] : '',
                      cell,
                      p,
                    ),
                  ),
              ],
            ),
        ],
      ),
    );
    if (scale == 1) return table;
    // Keep at least three glyphs and the horizontal padding in each cell.
    final glyph = MediaQuery.textScalerOf(context).scale(cell.fontSize!);
    final minWidth = header.length * (20 + 3 * glyph);
    return LayoutBuilder(
      builder: (context, bounds) => bounds.maxWidth >= minWidth
          ? table
          : SingleChildScrollView(
              scrollDirection: Axis.horizontal,
              child: SizedBox(width: minWidth, child: table),
            ),
    );
  }
}

Widget _inlineText(
  BuildContext context,
  String text,
  TextStyle base,
  FlintPalette p,
) {
  return Text.rich(
    TextSpan(style: base, children: _parseInline(context, text, base, p)),
  );
}

List<InlineSpan> _parseInline(
  BuildContext context,
  String text,
  TextStyle base,
  FlintPalette p,
) {
  final spans = <InlineSpan>[];
  var i = 0;
  final plain = StringBuffer();
  void flush() {
    if (plain.isNotEmpty) {
      spans.add(TextSpan(text: plain.toString()));
      plain.clear();
    }
  }

  while (i < text.length) {
    final ch = text.codeUnitAt(i);
    if (ch == 96) {
      final end = text.indexOf('`', i + 1);
      if (end > i + 1) {
        flush();
        final dark = Theme.of(context).brightness == Brightness.dark;
        // Narrow no-break spaces keep left/right padding symmetric even before
        // CJK punctuation or line wraps, while keeping selection seamless.
        spans.add(
          TextSpan(
            text: '\u202F${text.substring(i + 1, end)}\u202F',
            style: base.copyWith(
              fontFamily: FlintText.mono,
              fontFamilyFallback: FlintText.monoFallback,
              fontSize: (base.fontSize ?? 14) - FlintDisplay.scaleOf(context),
              fontWeight: FontWeight.w500,
              backgroundColor: p.fg.withValues(alpha: dark ? 0.075 : 0.04),
            ),
          ),
        );
        i = end + 1;
        continue;
      }
    }
    if (ch == 42 && i + 1 < text.length && text.codeUnitAt(i + 1) == 42) {
      final end = text.indexOf('**', i + 2);
      if (end > i + 2) {
        flush();
        final inner = text.substring(i + 2, end);
        final boldStyle = base.copyWith(fontWeight: FontWeight.w600);
        if (inner.contains('`')) {
          spans.add(
            TextSpan(
              style: boldStyle,
              children: _parseInline(context, inner, boldStyle, p),
            ),
          );
        } else {
          spans.add(TextSpan(text: inner, style: boldStyle));
        }
        i = end + 2;
        continue;
      }
    }
    if (ch == 126 && i + 1 < text.length && text.codeUnitAt(i + 1) == 126) {
      final end = text.indexOf('~~', i + 2);
      if (end > i + 2) {
        flush();
        spans.add(
          TextSpan(
            text: text.substring(i + 2, end),
            style: base.copyWith(
              decoration: TextDecoration.lineThrough,
              color: p.muted,
            ),
          ),
        );
        i = end + 2;
        continue;
      }
    }
    if (ch == 91) {
      final closeB = text.indexOf(']', i + 1);
      if (closeB > i + 1 &&
          closeB + 1 < text.length &&
          text.codeUnitAt(closeB + 1) == 40) {
        final closeP = text.indexOf(')', closeB + 2);
        if (closeP > closeB + 2) {
          flush();
          spans.add(
            TextSpan(
              text: text.substring(i + 1, closeB),
              style: base.copyWith(decoration: TextDecoration.underline),
            ),
          );
          i = closeP + 1;
          continue;
        }
      }
    }
    if (ch == 42) {
      final end = text.indexOf('*', i + 1);
      if (end > i + 1 && !text.substring(i + 1, end).contains('\n')) {
        flush();
        spans.add(
          TextSpan(
            text: text.substring(i + 1, end),
            style: base.copyWith(fontStyle: FontStyle.italic),
          ),
        );
        i = end + 1;
        continue;
      }
    }
    plain.writeCharCode(ch);
    i++;
  }
  flush();
  return spans;
}

(int, String)? _parseHeading(String line) {
  var h = 0;
  while (h < line.length && h < 4 && line.codeUnitAt(h) == 35) {
    h++;
  }
  if (h > 0 && h < line.length && line.codeUnitAt(h) == 32) {
    return (h, line.substring(h + 1).trim());
  }
  return null;
}

(int, String, String)? _parseList(String raw) {
  var spaces = 0;
  while (spaces < raw.length && raw.codeUnitAt(spaces) == 32) {
    spaces++;
  }
  final line = raw.substring(spaces);
  final indent = (spaces ~/ 2).clamp(0, 4);
  if (line.startsWith('- ') || line.startsWith('* ')) {
    return (indent, '•', line.substring(2));
  }
  final dot = line.indexOf('. ');
  if (dot > 0 && dot <= 3) {
    final prefix = line.substring(0, dot);
    if (int.tryParse(prefix) != null) {
      return (indent, '$prefix.', line.substring(dot + 2));
    }
  }
  return null;
}

bool _isTableRow(String line) =>
    line.startsWith('|') && line.endsWith('|') && line.length > 2;

bool _isTableSep(String line) {
  if (!_isTableRow(line)) return false;
  final cells = _splitRow(line);
  return cells.isNotEmpty &&
      cells.every(
        (c) =>
            c.contains('-') &&
            c.replaceAll(':', '').replaceAll('-', '').trim().isEmpty,
      );
}

List<String> _splitRow(String line) => [
  for (final s in line.substring(1, line.length - 1).split('|')) s.trim(),
];

enum _DiffRowKind { context, added, removed, hunk, meta }

final class _DiffRow {
  const _DiffRow({
    required this.kind,
    required this.text,
    this.oldLine,
    this.newLine,
  });

  final _DiffRowKind kind;
  final String text;
  final int? oldLine;
  final int? newLine;
}

List<_DiffRow> _parseDiffRows(String text, {bool includeHeaders = false}) {
  final rawLines = text.split('\n');
  final filtered = [
    for (final line in rawLines)
      if (!line.startsWith('--- ') &&
          !line.startsWith('+++ ') &&
          !line.startsWith('diff --git '))
        line,
  ];
  final lines = !includeHeaders && filtered.any((l) => l.trim().isNotEmpty)
      ? filtered
      : rawLines;
  // Trim single trailing empty element produced by a final newline.
  final end = lines.length > 1 && lines.last.isEmpty
      ? lines.length - 1
      : lines.length;
  final rows = <_DiffRow>[];
  int? oldCur;
  int? newCur;
  for (var i = 0; i < end; i++) {
    final line = lines[i];
    if (line.startsWith('@@')) {
      final m = _hunkHeaderPattern.firstMatch(line);
      if (m != null) {
        oldCur = int.tryParse(m.group(1)!);
        newCur = int.tryParse(m.group(3)!);
      }
      rows.add(_DiffRow(kind: _DiffRowKind.hunk, text: line));
      continue;
    }
    if (line.startsWith('diff --git') ||
        (oldCur == null && line.startsWith('--- ')) ||
        (newCur == null && line.startsWith('+++ ')) ||
        line.startsWith(r'\ No newline')) {
      rows.add(_DiffRow(kind: _DiffRowKind.meta, text: line));
      continue;
    }
    if (line.startsWith('+')) {
      final n = newCur;
      if (newCur != null) newCur = newCur + 1;
      rows.add(_DiffRow(kind: _DiffRowKind.added, text: line, newLine: n));
      continue;
    }
    if (line.startsWith('-')) {
      final o = oldCur;
      if (oldCur != null) oldCur = oldCur + 1;
      rows.add(_DiffRow(kind: _DiffRowKind.removed, text: line, oldLine: o));
      continue;
    }
    final o = oldCur;
    final n = newCur;
    if (oldCur != null) oldCur = oldCur + 1;
    if (newCur != null) newCur = newCur + 1;
    rows.add(
      _DiffRow(kind: _DiffRowKind.context, text: line, oldLine: o, newLine: n),
    );
  }
  return rows;
}

/// Semantic unified diff viewer with two-column old/new line numbers, full-row
/// background highlights (painted behind text so selection stays visible), and
/// non-wrapping horizontal scrolling.
class FlintDiffView extends StatelessWidget {
  const FlintDiffView({
    super.key,
    required this.text,
    this.maxHeight = 260,
    this.includeHeaders = false,
  });

  final String text;
  final double maxHeight;
  final bool includeHeaders;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final scale = FlintDisplay.scaleOf(context);
    final base = FlintText.code.copyWith(
      fontSize: 12 * scale,
      height: 1.5,
      color: p.fg,
    );
    final rows = _parseDiffRows(text, includeHeaders: includeHeaders);
    var maxNum = 99;
    for (final row in rows) {
      if (row.oldLine != null && row.oldLine! > maxNum) maxNum = row.oldLine!;
      if (row.newLine != null && row.newLine! > maxNum) maxNum = row.newLine!;
    }
    final digits = maxNum.toString().length;
    final colWidth =
        FlintDisplay.lineNumberWidth(context, digits, 11 * scale) + 10.0;
    final gutterStyle = FlintText.code.copyWith(
      fontSize: 11 * scale,
      height: 1.5,
      color: p.muted,
    );

    return ClipRRect(
      borderRadius: BorderRadius.circular(8),
      child: Container(
        decoration: BoxDecoration(
          color: p.bg,
          borderRadius: BorderRadius.circular(8),
          border: p.hairline,
        ),
        child: ConstrainedBox(
          constraints: BoxConstraints(maxHeight: maxHeight),
          child: LayoutBuilder(
            builder: (context, constraints) {
              final minWidth = constraints.maxWidth.isFinite
                  ? constraints.maxWidth
                  : 0.0;
              return SingleChildScrollView(
                padding: const EdgeInsets.only(bottom: 6),
                child: SingleChildScrollView(
                  scrollDirection: Axis.horizontal,
                  child: ConstrainedBox(
                    constraints: BoxConstraints(minWidth: minWidth),
                    child: IntrinsicWidth(
                      child: SelectionArea(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            for (final row in rows)
                              _buildRow(row, base, gutterStyle, colWidth, p),
                          ],
                        ),
                      ),
                    ),
                  ),
                ),
              );
            },
          ),
        ),
      ),
    );
  }

  Widget _buildRow(
    _DiffRow row,
    TextStyle base,
    TextStyle gutterStyle,
    double colWidth,
    FlintPalette p,
  ) {
    final bg = switch (row.kind) {
      _DiffRowKind.added => p.diffAddBg,
      _DiffRowKind.removed => p.diffDelBg,
      _DiffRowKind.hunk => p.diffHunkBg,
      _DiffRowKind.context || _DiffRowKind.meta => null,
    };
    final style = switch (row.kind) {
      _DiffRowKind.added => base.copyWith(color: p.diffAddFg),
      _DiffRowKind.removed => base.copyWith(color: p.diffDelFg),
      _DiffRowKind.hunk => base.copyWith(
        color: p.muted,
        fontWeight: FontWeight.w500,
      ),
      _DiffRowKind.meta => base.copyWith(
        color: p.muted,
        fontWeight: FontWeight.w500,
      ),
      _DiffRowKind.context => base,
    };

    return DecoratedBox(
      decoration: bg != null ? BoxDecoration(color: bg) : const BoxDecoration(),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SelectionContainer.disabled(
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                SizedBox(
                  width: colWidth,
                  child: Padding(
                    padding: const EdgeInsets.only(right: 6),
                    child: Text(
                      row.oldLine?.toString() ?? '',
                      textAlign: TextAlign.right,
                      style: gutterStyle,
                    ),
                  ),
                ),
                SizedBox(
                  width: colWidth,
                  child: Padding(
                    padding: const EdgeInsets.only(right: 8),
                    child: Text(
                      row.newLine?.toString() ?? '',
                      textAlign: TextAlign.right,
                      style: gutterStyle,
                    ),
                  ),
                ),
              ],
            ),
          ),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 10),
            child: Text(row.text, softWrap: false, style: style),
          ),
        ],
      ),
    );
  }
}
