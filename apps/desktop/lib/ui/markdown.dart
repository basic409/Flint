import 'dart:convert';
import 'dart:math' as math;

import 'package:flutter/foundation.dart' show compute;
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import '../markdown_blocks.dart';
import 'context_menu.dart';
import 'primitives.dart';
import 'syntax.dart';
import 'tokens.dart';

final _hunkHeaderPattern = RegExp(
  r'^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@',
);

/// File headers are metadata only outside a hunk. Lines in the patch can
/// themselves begin with "++ " or "-- ".
({int added, int removed})? diffStats(String text) {
  var added = 0;
  var removed = 0;
  var inHunk = false;
  for (final line in const LineSplitter().convert(text)) {
    if (line.startsWith('@@')) {
      inHunk = true;
    } else if (line.startsWith('diff --git ')) {
      inHunk = false;
    } else if (line.startsWith('+') && (inHunk || !line.startsWith('+++ '))) {
      added++;
    } else if (line.startsWith('-') && (inHunk || !line.startsWith('--- '))) {
      removed++;
    }
  }
  return added == 0 && removed == 0 ? null : (added: added, removed: removed);
}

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
    return diffStats(text);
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

/// Provides the host's preview action to fences, including those nested in
/// expanded reasoning and plan notes. Standalone Markdown needs no inspector.
class FlintCodeScope extends InheritedWidget {
  const FlintCodeScope({
    super.key,
    required this.onOpen,
    this.onQuote,
    required super.child,
  });

  final void Function(String code, String language, String? path)? onOpen;
  final ValueChanged<String>? onQuote;

  @override
  bool updateShouldNotify(FlintCodeScope oldWidget) =>
      onOpen != oldWidget.onOpen || onQuote != oldWidget.onQuote;
}

class FlintMarkdown extends StatefulWidget {
  const FlintMarkdown({
    super.key,
    required this.text,
    this.compact = false,
    this.streaming = false,
  });

  final String text;
  final bool compact;
  final bool streaming;

  @override
  State<FlintMarkdown> createState() => _FlintMarkdownState();
}

class _FlintMarkdownState extends State<FlintMarkdown> {
  final _buffer = IncrementalBlockBuffer();
  final _closed = <Widget>[];
  int _consumed = 0;
  int? _fence;
  final _code = StringBuffer();

  @override
  void initState() {
    super.initState();
    _append(widget.text);
  }

  @override
  void didUpdateWidget(FlintMarkdown oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.compact == oldWidget.compact &&
        widget.streaming == oldWidget.streaming &&
        widget.text == oldWidget.text) {
      return;
    }
    if (oldWidget.streaming &&
        widget.compact == oldWidget.compact &&
        widget.text.startsWith(oldWidget.text)) {
      _append(widget.text.substring(oldWidget.text.length));
    } else {
      _closed.clear();
      _consumed = 0;
      _buffer.clear();
      _code.clear();
      _fence = null;
      _append(widget.text);
    }
  }

  void _append(String delta) {
    _buffer.push(delta);
    if (!widget.streaming) _buffer.finish();
    while (_consumed < _buffer.frozen.length) {
      final block = _buffer.frozen[_consumed++];
      if (block.kind == BlockKind.code) {
        // The parser bounds active text by chunking long fences. Keep one
        // header and one exact copy/open target per original fence.
        if (block.languageStart == _fence) {
          _closed.removeLast();
          _code.writeln();
        } else {
          _code.clear();
          _fence = block.languageStart;
        }
        _code.write(block.text);
        while (_consumed < _buffer.frozen.length) {
          final next = _buffer.frozen[_consumed];
          if (next.kind != BlockKind.code || next.languageStart != _fence) {
            break;
          }
          _code
            ..writeln()
            ..write(next.text);
          _consumed++;
        }
        _closed.add(
          _CodeBlock(
            language: block.language,
            code: _code.toString(),
            compact: widget.compact,
          ),
        );
      } else {
        _closed.add(_RichParagraphs(text: block.text, compact: widget.compact));
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final tail = _buffer.currentActive();
    if (_closed.isEmpty && tail == null) {
      return Text(
        widget.text,
        style: widget.compact
            ? FlintText.body.copyWith(fontSize: 13)
            : FlintText.body,
      );
    }
    final continued =
        tail?.kind == BlockKind.code && tail!.languageStart == _fence;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: widget.compact ? 6 : 10,
      children: [
        // Reuse the same immutable widget instances across tail deltas.
        ...(continued ? _closed.take(_closed.length - 1) : _closed),
        if (tail != null && tail.text.trim().isNotEmpty)
          if (tail.kind == BlockKind.code)
            _CodeBlock(
              language: tail.language,
              code: continued ? '$_code\n${tail.text}' : tail.text,
              compact: widget.compact,
            )
          else
            _RichParagraphs(text: tail.text, compact: widget.compact),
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
    final fontSize = compact ? 12.5 : 13.0;
    final style = FlintText.code.copyWith(fontSize: fontSize, height: 1.6);
    final strut = StrutStyle.fromTextStyle(style, forceStrutHeight: true);
    final gutterWidth =
        lineCount.toString().length.clamp(2, 10) *
            MediaQuery.textScalerOf(context).scale(fontSize) +
        12;
    final info = parseFenceInfo(language);
    final scope = context.dependOnInheritedWidgetOfExactType<FlintCodeScope>();
    final open = scope?.onOpen;

    return FlintContextMenu(
      items: [
        FlintContextMenuItem(
          label: '复制代码',
          icon: FlintGlyph.copy,
          onSelected: () => Clipboard.setData(ClipboardData(text: cleanCode)),
        ),
        if (scope?.onQuote case final quote?)
          FlintContextMenuItem(
            label: '引用代码',
            icon: FlintGlyph.quote,
            onSelected: () => quote(cleanCode),
          ),
        if (open != null)
          FlintContextMenuItem(
            label: '在检查器中打开',
            icon: FlintGlyph.sidebarRight,
            onSelected: () => open(cleanCode, info.language, info.path),
          ),
      ],
      child: ClipRRect(
        borderRadius: BorderRadius.circular(10),
        child: ColoredBox(
          key: const ValueKey('code-body'),
          color: p.surface,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              SelectionContainer.disabled(
                child: ColoredBox(
                  key: const ValueKey('code-toolbar'),
                  color: p.elevated,
                  child: Padding(
                    padding: const EdgeInsets.fromLTRB(12, 4, 6, 4),
                    child: Row(
                      spacing: 8,
                      children: [
                        Flexible(
                          flex: 2,
                          child: Text(
                            info.language,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: FlintText.style(
                              size: 12,
                              weight: FontWeight.w600,
                              color: p.fg,
                              monospace: true,
                            ),
                          ),
                        ),
                        if (info.path case final path?)
                          Expanded(
                            flex: 5,
                            child: Tooltip(
                              message: path,
                              child: Text(
                                path,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: FlintText.style(
                                  size: 12,
                                  color: p.fg,
                                  monospace: true,
                                ),
                              ),
                            ),
                          )
                        else
                          const Spacer(flex: 5),
                        Text(
                          '$lineCount 行',
                          style: FlintText.style(
                            size: 11.5,
                            color: p.muted,
                            monospace: true,
                          ),
                        ),
                        _CopyChip(text: cleanCode),
                        if (open != null)
                          FlintButton(
                            size: FlintButtonSize.compact,
                            icon: FlintGlyph.sidebarRight,
                            tooltip: '在检查器中打开',
                            onPressed: () =>
                                open(cleanCode, info.language, info.path),
                          ),
                      ],
                    ),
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
                          [for (var i = 1; i <= lineCount; i++) '$i']
                              .join('\n'),
                          textAlign: TextAlign.right,
                          strutStyle: strut,
                          style: style.copyWith(color: p.muted),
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
                            language: info.language,
                            dark: dark,
                            palette: p,
                            fontSize: fontSize,
                            height: 1.6,
                          ),
                          strutStyle: strut,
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
      ),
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
    final base = compact
        ? FlintText.body.copyWith(fontSize: 13, height: 1.5, color: p.fg)
        : FlintText.body.copyWith(color: p.fg);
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
        widgets.add(const SizedBox(height: 16));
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
                fontSize: size,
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
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
            decoration: BoxDecoration(
              color: p.surface,
              borderRadius: BorderRadius.circular(8),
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
        widgets.add(
          Padding(
            padding: EdgeInsets.only(left: indent * 14.0, top: 1, bottom: 3),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                SizedBox(
                  width: marker == '•' ? 16 : 22,
                  child: Text(marker, style: base.copyWith(color: p.muted)),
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
    return ClipRRect(
      borderRadius: BorderRadius.circular(8),
      child: Table(
        defaultVerticalAlignment: TableCellVerticalAlignment.middle,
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
                    base.copyWith(fontSize: 13, fontWeight: FontWeight.w500),
                    p,
                  ),
                ),
            ],
          ),
          for (final (index, row) in rows.indexed)
            TableRow(
              decoration: BoxDecoration(color: index.isEven ? p.bg : p.surface),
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
                      base.copyWith(fontSize: 13),
                      p,
                    ),
                  ),
              ],
            ),
        ],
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
        // Text selection is painted behind the span, so this inline marker
        // must leave the selection visible on both themes.
        final dark = Theme.of(context).brightness == Brightness.dark;
        // Narrow no-break spaces keep left/right padding symmetric even before
        // CJK punctuation or line wraps, while keeping selection seamless.
        spans.add(
          TextSpan(
            text: '\u202F${text.substring(i + 1, end)}\u202F',
            style: base.copyWith(
              fontFamily: FlintText.mono,
              fontFamilyFallback: FlintText.monoFallback,
              fontSize: (base.fontSize ?? 14) - 1,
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

typedef _DiffIndex = ({List<_DiffRow> rows, int digits, int columns});

_DiffIndex _indexDiff(({String text, bool includeHeaders}) input) {
  final rows = <_DiffRow>[];
  int? oldCur;
  int? newCur;
  var maxNum = 99;
  var columns = 0;
  for (final line in const LineSplitter().convert(input.text)) {
    final fileStart = line.startsWith('diff --git ');
    if (fileStart) oldCur = newCur = null;
    final header =
        fileStart ||
        (oldCur == null &&
            newCur == null &&
            (line.startsWith('--- ') || line.startsWith('+++ ')));
    if (header && !input.includeHeaders) continue;
    var cells = 0;
    for (final unit in line.codeUnits) {
      cells += unit == 9 ? 8 : (unit > 255 ? 2 : 1);
    }
    columns = math.max(columns, cells);
    if (line.startsWith('@@')) {
      final m = _hunkHeaderPattern.firstMatch(line);
      oldCur = int.tryParse(m?[1] ?? '');
      newCur = int.tryParse(m?[3] ?? '');
      rows.add(_DiffRow(kind: _DiffRowKind.hunk, text: line));
      continue;
    }
    if (header || line.startsWith(r'\ No newline')) {
      rows.add(_DiffRow(kind: _DiffRowKind.meta, text: line));
      continue;
    }
    final added = line.startsWith('+');
    final removed = line.startsWith('-');
    rows.add(
      _DiffRow(
        kind: added
            ? _DiffRowKind.added
            : removed
            ? _DiffRowKind.removed
            : _DiffRowKind.context,
        text: line,
        oldLine: added ? null : oldCur,
        newLine: removed ? null : newCur,
      ),
    );
    if (!added && oldCur != null) maxNum = math.max(maxNum, oldCur++);
    if (!removed && newCur != null) maxNum = math.max(maxNum, newCur++);
  }
  return (rows: rows, digits: maxNum.toString().length, columns: columns);
}

/// Large patches are indexed once off the UI isolate. A shared horizontal
/// viewport contains only the vertical list's visible fixed-height rows.
class FlintDiffView extends StatefulWidget {
  const FlintDiffView({
    super.key,
    required this.text,
    this.maxHeight = 260,
    this.monochrome = false,
    this.includeHeaders = false,
  });

  final String text;
  final double maxHeight;
  final bool monochrome;
  final bool includeHeaders;

  @override
  State<FlintDiffView> createState() => _FlintDiffViewState();
}

class _FlintDiffViewState extends State<FlintDiffView> {
  _DiffIndex? _index;
  Future<_DiffIndex>? _pending;

  @override
  void initState() {
    super.initState();
    _parse();
  }

  @override
  void didUpdateWidget(FlintDiffView oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.text != widget.text ||
        oldWidget.includeHeaders != widget.includeHeaders) {
      _parse();
    }
  }

  void _parse() {
    final input = (text: widget.text, includeHeaders: widget.includeHeaders);
    if (widget.text.length > 32 * 1024) {
      _index = null;
      _pending = compute(_indexDiff, input, debugLabel: 'flint-diff');
    } else {
      _pending = null;
      _index = _indexDiff(input);
    }
  }

  @override
  Widget build(BuildContext context) {
    final index = _index;
    if (index != null) return _viewport(context, index);
    return FutureBuilder(
      future: _pending,
      builder: (context, snapshot) {
        if (snapshot.connectionState == ConnectionState.done &&
            snapshot.hasData) {
          return _viewport(context, snapshot.requireData);
        }
        return Padding(
          padding: const EdgeInsets.all(12),
          child: Text(
            snapshot.hasError ? '无法加载差异' : '正在整理差异…',
            style: FlintText.style(
              size: 12,
              color: FlintPalette.of(context).muted,
            ),
          ),
        );
      },
    );
  }

  Widget _viewport(BuildContext context, _DiffIndex index) {
    final p = FlintPalette.of(context);
    final base = FlintText.code.copyWith(
      fontSize: 12.5,
      height: 1.6,
      color: p.fg,
    );
    final gauge = TextPainter(
      text: TextSpan(text: '0', style: base),
      textDirection: TextDirection.ltr,
      textScaler: MediaQuery.textScalerOf(context),
    )..layout();
    final cell = gauge.width;
    final rowHeight = gauge.height.ceilToDouble() + 2;
    gauge.dispose();
    final colWidth = index.digits * cell + 12;
    final gutter = base.copyWith(color: p.muted);
    return ClipRRect(
      borderRadius: BorderRadius.circular(8),
      child: ColoredBox(
        color: p.bg,
        child: LayoutBuilder(
          builder: (context, constraints) {
            final height = math.min(
              widget.maxHeight,
              rowHeight * index.rows.length,
            );
            final width = math.max(
              constraints.hasBoundedWidth ? constraints.maxWidth : 0.0,
              index.columns * cell + colWidth * 2 + 24,
            );
            return SizedBox(
              height: height,
              child: SelectionArea(
                child: SingleChildScrollView(
                  primary: false,
                  scrollDirection: Axis.horizontal,
                  child: SizedBox(
                    width: width,
                    child: ListView.builder(
                      primary: false,
                      itemExtent: rowHeight,
                      itemCount: index.rows.length,
                      itemBuilder: (context, i) =>
                          _buildRow(index.rows[i], base, gutter, colWidth, p),
                    ),
                  ),
                ),
              ),
            );
          },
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
      _DiffRowKind.added => widget.monochrome ? p.active : p.diffAddBg,
      _DiffRowKind.removed => widget.monochrome ? p.surface : p.diffDelBg,
      _DiffRowKind.hunk => p.diffHunkBg,
      _DiffRowKind.context || _DiffRowKind.meta => null,
    };
    final style = switch (row.kind) {
      _DiffRowKind.added => base.copyWith(
        color: widget.monochrome ? p.fg : p.diffAddFg,
      ),
      _DiffRowKind.removed => base.copyWith(
        color: widget.monochrome ? p.muted : p.diffDelFg,
      ),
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
        crossAxisAlignment: CrossAxisAlignment.center,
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
          Expanded(
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 10),
              child: Text(row.text, maxLines: 1, softWrap: false, style: style),
            ),
          ),
        ],
      ),
    );
  }
}
