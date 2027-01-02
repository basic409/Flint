import 'dart:async';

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

/// Monochrome Markdown with selectable paragraphs and scrollable tables and
/// fences. The surrounding SelectionArea owns selection across blocks.
class FlintMarkdown extends StatefulWidget {
  const FlintMarkdown({super.key, required this.text, this.compact = false});

  final String text;
  final bool compact;

  @override
  State<FlintMarkdown> createState() => _FlintMarkdownState();
}

class _FlintMarkdownState extends State<FlintMarkdown> {
  final _buffer = IncrementalBlockBuffer.forReading();
  final _completed = <Widget>[];
  List<(ContentBlock, Widget)> _tail = const [];

  @override
  void initState() {
    super.initState();
    _append(widget.text);
  }

  @override
  void didUpdateWidget(FlintMarkdown oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.compact != widget.compact ||
        !widget.text.startsWith(oldWidget.text)) {
      _buffer.clear();
      _completed.clear();
      _tail = const [];
      _append(widget.text);
    } else if (widget.text.length > oldWidget.text.length) {
      _append(widget.text.substring(oldWidget.text.length));
    }
  }

  void _append(String delta) {
    _buffer.push(delta);
    // Reuse widget instances so appending a token doesn't rerun highlighting,
    // inline parsing or intrinsic column sizing for completed blocks.
    var index = 0;
    Widget render(ContentBlock block) {
      final old = _tail.elementAtOrNull(index++);
      if (old != null && old.$1 == block) return old.$2;
      return _render(block);
    }

    _completed.addAll(_buffer.takeFrozen().map(render));
    _tail = [for (final block in _buffer.previewTail()) (block, render(block))];
  }

  Widget _render(ContentBlock block) => block.kind == BlockKind.code
      ? _CodeBlock(
          language: block.language,
          code: block.text,
          compact: widget.compact,
        )
      : _RichParagraphs(text: block.text, compact: widget.compact);

  @override
  Widget build(BuildContext context) {
    if (_completed.isEmpty && _tail.isEmpty) {
      return Text(
        widget.text,
        style: FlintText.body.copyWith(
          color: _readingPalette(context).fg,
          fontSize: (widget.compact ? 13 : 15) * FlintDisplay.scaleOf(context),
        ),
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: widget.compact ? 6 : 14,
      children: [..._completed, for (final (_, child) in _tail) child],
    );
  }
}

// Keep the theme's contrast without carrying the chrome's blue tint into
// syntax tokens, the line-number gutter or the table header.
FlintPalette _readingPalette(BuildContext context) {
  final p = FlintPalette.of(context);
  Color gray(Color c) => c.withValues(green: c.r, blue: c.r);
  return p.copyWith(
    bg: gray(p.bg),
    sidebar: gray(p.sidebar),
    surface: gray(p.surface),
    hover: gray(p.hover),
    active: gray(p.active),
    accentSurface: gray(p.accentSurface),
    fg: gray(p.fg),
    muted: gray(p.muted),
    divider: gray(p.divider),
  );
}

Widget _blockFrame(FlintPalette p, Color color, Widget child) => Container(
  decoration: BoxDecoration(
    color: color,
    borderRadius: BorderRadius.circular(10),
    border: p.hairline,
  ),
  child: ClipRRect(borderRadius: BorderRadius.circular(9), child: child),
);

/// A single draggable thumb, independent of the transcript's vertical scroll.
class _HorizontalScroll extends StatefulWidget {
  const _HorizontalScroll({required this.child, this.padding});

  final Widget child;
  final EdgeInsets? padding;

  @override
  State<_HorizontalScroll> createState() => _HorizontalScrollState();
}

class _HorizontalScrollState extends State<_HorizontalScroll> {
  final _controller = ScrollController();

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => ScrollConfiguration(
    behavior: ScrollConfiguration.of(context).copyWith(scrollbars: false),
    child: RawScrollbar(
      controller: _controller,
      thumbVisibility: true,
      interactive: true,
      thumbColor: const Color(0x73808080),
      thickness: 4,
      radius: const Radius.circular(2),
      crossAxisMargin: 3,
      mainAxisMargin: 6,
      child: SingleChildScrollView(
        controller: _controller,
        scrollDirection: Axis.horizontal,
        padding: widget.padding,
        child: widget.child,
      ),
    ),
  );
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
    final p = _readingPalette(context);
    final dark = Theme.of(context).brightness == Brightness.dark;
    // The block parser already consumes the newline before the closing fence.
    final lineCount = code.isEmpty ? 0 : '\n'.allMatches(code).length + 1;
    final fontSize = (compact ? 12.0 : 13.5) * FlintDisplay.scaleOf(context);
    final numberStyle = FlintText.code.copyWith(
      fontSize: fontSize,
      color: p.muted,
    );
    // CJK fallback glyphs and bold tokens must not shift the next line
    // relative to its number.
    final strut = StrutStyle.fromTextStyle(numberStyle, forceStrutHeight: true);
    final gutterWidth =
        FlintDisplay.lineNumberWidth(
          context,
          lineCount.toString().length.clamp(2, 5),
          fontSize,
          digitWidth: MediaQuery.textScalerOf(context).scale(fontSize * 0.65),
        ) +
        24;

    final content = _blockFrame(
      p,
      p.sidebar,
      Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          SelectionContainer.disabled(
            child: DecoratedBox(
              decoration: BoxDecoration(
                color: p.surface,
                border: Border(bottom: BorderSide(color: p.divider)),
              ),
              child: Padding(
                padding: const EdgeInsets.fromLTRB(14, 5, 6, 5),
                child: Row(
                  spacing: 10,
                  children: [
                    Expanded(
                      child: Row(
                        spacing: 10,
                        children: [
                          Flexible(
                            child: Text(
                              language.trim().isEmpty
                                  ? 'code'
                                  : language.trim(),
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
                          Text(
                            '$lineCount 行',
                            maxLines: 1,
                            style: FlintText.style(size: 11.5, color: p.muted),
                          ),
                        ],
                      ),
                    ),
                    _CopyChip(text: code, palette: p),
                  ],
                ),
              ),
            ),
          ),
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              SelectionContainer.disabled(
                child: Container(
                  width: gutterWidth,
                  margin: const EdgeInsets.symmetric(vertical: 12),
                  padding: const EdgeInsets.only(right: 11),
                  decoration: BoxDecoration(
                    border: Border(right: BorderSide(color: p.divider)),
                  ),
                  child: Text(
                    [for (var i = 1; i <= lineCount; i++) '$i'].join('\n'),
                    textAlign: TextAlign.right,
                    softWrap: false,
                    strutStyle: strut,
                    style: numberStyle,
                  ),
                ),
              ),
              Expanded(
                child: _HorizontalScroll(
                  // Reserve room inside the viewport for the thumb.
                  padding: const EdgeInsets.fromLTRB(14, 12, 14, 16),
                  child: Text.rich(
                    buildHighlightedCodeSpan(
                      code,
                      language: language,
                      dark: dark,
                      palette: p,
                      fontSize: fontSize,
                      height: numberStyle.height!,
                    ),
                    softWrap: false,
                    strutStyle: strut,
                    selectionColor: p.accentSurface,
                  ),
                ),
              ),
            ],
          ),
        ],
      ),
    );
    return FlintMessageTarget(text: code, language: language, child: content);
  }
}

class _CopyChip extends StatefulWidget {
  const _CopyChip({required this.text, required this.palette});
  final String text;
  final FlintPalette palette;

  @override
  State<_CopyChip> createState() => _CopyChipState();
}

class _CopyChipState extends State<_CopyChip> {
  bool _copied = false;
  bool _hovered = false;

  Timer? _reset;

  @override
  void didUpdateWidget(_CopyChip oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.text != oldWidget.text) {
      _reset?.cancel();
      _copied = false;
    }
  }

  @override
  void dispose() {
    _reset?.cancel();
    super.dispose();
  }

  Future<void> _copy() async {
    final text = widget.text;
    await Clipboard.setData(ClipboardData(text: text));
    if (!mounted || widget.text != text) return;
    _reset?.cancel();
    setState(() => _copied = true);
    _reset = Timer(const Duration(milliseconds: 1200), () {
      setState(() => _copied = false);
    });
  }

  @override
  Widget build(BuildContext context) {
    final p = widget.palette;
    final color = _copied || _hovered ? p.fg : p.muted;
    final duration = FlintMotion.resolve(
      context,
      const Duration(milliseconds: 160),
    );
    return Semantics(
      button: true,
      liveRegion: _copied,
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        onEnter: (_) => setState(() => _hovered = true),
        onExit: (_) => setState(() => _hovered = false),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: _copy,
          child: AnimatedContainer(
            duration: duration,
            height: FlintButtonSize.compact.height,
            // Reserve the longer label's width so the header stays still.
            width: 38 + MediaQuery.textScalerOf(context).scale(12) * 3,
            decoration: BoxDecoration(
              color: _hovered ? p.hover : p.hover.withValues(alpha: 0),
              borderRadius: BorderRadius.circular(7),
            ),
            child: AnimatedSwitcher(
              duration: duration,
              child: Row(
                key: ValueKey(_copied),
                mainAxisSize: MainAxisSize.min,
                spacing: 5,
                children: [
                  FlintIcon(
                    _copied ? FlintGlyph.check : FlintGlyph.copy,
                    size: 13,
                    color: color,
                  ),
                  Text(
                    _copied ? '已复制' : '复制',
                    maxLines: 1,
                    style: FlintText.style(size: 12, color: color),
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
    final p = _readingPalette(context);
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
      if (_tableHeader(lines, i) case (final header, final alignments)) {
        i += 2;
        final rows = <List<String>>[];
        while (i < lines.length && _isTableRow(lines[i].trim())) {
          rows.add(_splitRow(lines[i].trim()));
          i++;
        }
        widgets.add(
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 6),
            child: _MarkdownTable(
              header: header,
              rows: rows,
              alignments: alignments,
              base: base,
            ),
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
            _tableHeader(lines, i) != null) {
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
    required this.alignments,
    required this.base,
  });

  final List<String> header;
  final List<List<String>> rows;
  final List<TextAlign> alignments;
  final TextStyle base;

  @override
  Widget build(BuildContext context) {
    final p = _readingPalette(context);
    final size = 13 * FlintDisplay.scaleOf(context);
    final glyph = MediaQuery.textScalerOf(context).scale(size);
    final cell = base.copyWith(fontSize: size, color: p.fg);
    final heading = FlintText.style(
      size: size,
      weight: FontWeight.w600,
      height: base.height,
      color: p.fg,
    );

    TableRow buildRow(List<String> cells, {bool isHeader = false}) => TableRow(
      decoration: isHeader ? BoxDecoration(color: p.surface) : null,
      children: [
        for (var c = 0; c < header.length; c++)
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
            child: _inlineText(
              context,
              c < cells.length ? cells[c] : '',
              isHeader ? heading : cell,
              p,
              textAlign: alignments[c],
            ),
          ),
      ],
    );

    final table = Table(
      // Size to content, but wrap long identifiers and leave room for at
      // least seven full-width glyphs even at the smallest reading width.
      defaultColumnWidth: MaxColumnWidth(
        FixedColumnWidth(24 + 7.5 * glyph),
        MinColumnWidth(
          FixedColumnWidth(24 + 22 * glyph),
          const IntrinsicColumnWidth(),
        ),
      ),
      defaultVerticalAlignment: TableCellVerticalAlignment.middle,
      border: TableBorder(horizontalInside: BorderSide(color: p.divider)),
      children: [
        buildRow(header, isHeader: true),
        for (final row in rows) buildRow(row),
      ],
    );
    return _blockFrame(
      p,
      p.bg,
      LayoutBuilder(
        builder: (context, bounds) => _HorizontalScroll(
          child: ConstrainedBox(
            constraints: BoxConstraints(minWidth: bounds.maxWidth),
            child: table,
          ),
        ),
      ),
    );
  }
}

Widget _inlineText(
  BuildContext context,
  String text,
  TextStyle base,
  FlintPalette p, {
  TextAlign? textAlign,
}) {
  return Text.rich(
    TextSpan(style: base, children: _parseInline(context, text, base, p)),
    textAlign: textAlign,
    selectionColor: p.accentSurface,
  );
}

// A delimiter closes only a run of the same length. Table splitting and
// inline layout must skip exactly the same characters, including inner ticks.
(int, int) _codeDelimiter(String text, int start) {
  int runEnd(int i) {
    while (i < text.length && text.codeUnitAt(i) == 96) {
      i++;
    }
    return i;
  }

  final width = runEnd(start) - start;
  var next = text.indexOf('`', start + width);
  while (next != -1) {
    final end = runEnd(next);
    if (end - next == width) return (width, next);
    next = text.indexOf('`', end);
  }
  return (width, -1);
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
      final (width, end) = _codeDelimiter(text, i);
      if (end != -1) {
        flush();
        final dark = Theme.of(context).brightness == Brightness.dark;
        // Narrow no-break spaces keep left/right padding symmetric even before
        // CJK punctuation or line wraps, while keeping selection seamless.
        spans.add(
          TextSpan(
            text: '\u202F${text.substring(i + width, end)}\u202F',
            style: base.copyWith(
              fontFamily: FlintText.mono,
              fontFamilyFallback: FlintText.monoFallback,
              fontSize: (base.fontSize ?? 14) - FlintDisplay.scaleOf(context),
              fontWeight: FontWeight.w500,
              backgroundColor: p.fg.withValues(alpha: dark ? 0.075 : 0.04),
            ),
          ),
        );
        i = end + width;
      } else {
        plain.write(text.substring(i, i + width));
        i += width;
      }
      continue;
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
    line.startsWith('|') && line.endsWith('|') && line.length >= 2;

final _columnSeparator = RegExp(r'^:?-+:?$');

(List<String>, List<TextAlign>)? _tableHeader(List<String> lines, int index) {
  if (index + 1 >= lines.length || !_isTableRow(lines[index].trim())) {
    return null;
  }
  final separator = lines[index + 1].trim();
  if (!_isTableRow(separator)) return null;
  final cells = _splitRow(separator);
  if (!cells.every(_columnSeparator.hasMatch)) return null;
  final header = _splitRow(lines[index].trim());
  if (cells.length != header.length) return null;
  return (
    header,
    [
      for (final cell in cells)
        switch ((cell.startsWith(':'), cell.endsWith(':'))) {
          (true, true) => TextAlign.center,
          (false, true) => TextAlign.right,
          (true, false) => TextAlign.left,
          _ => TextAlign.start,
        },
    ],
  );
}

List<String> _splitRow(String line) {
  final cells = <String>[];
  var start = 1;
  // Skip escaped separators and pipes inside paired inline code markers.
  for (var i = 1; i < line.length; i++) {
    if (line[i] == '`') {
      final (width, end) = _codeDelimiter(line, i);
      i = (end == -1 ? i : end) + width - 1;
    } else if (line[i] == '\\' && i + 1 < line.length - 1) {
      i++;
    } else if (line[i] == '|') {
      cells.add(line.substring(start, i).trim().replaceAll(r'\|', '|'));
      start = i + 1;
    }
  }
  return cells;
}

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
