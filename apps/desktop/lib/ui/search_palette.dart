import 'dart:async';
import 'dart:convert';

import 'package:flutter/rendering.dart' show RenderAbstractViewport;
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import 'primitives.dart';
import 'session_search_dialog.dart';
import 'session_tags.dart';
import 'tokens.dart';

final class QuickPaletteCommand {
  const QuickPaletteCommand({
    required this.id,
    required this.label,
    required this.shortcut,
    required this.icon,
    required this.keywords,
    required this.onRun,
  });

  final String id;
  final String label;
  final String shortcut;
  final FlintGlyph icon;
  final String keywords;
  final VoidCallback onRun;
}

/// Global FTS5 search and quick-command palette.
/// Parses `U+0002` / `U+0003` highlight markers as plain text spans.
class FlintSearchPalette extends StatefulWidget {
  const FlintSearchPalette({
    super.key,
    required this.activeWorkspace,
    required this.commands,
    required this.tags,
    required this.onSearch,
    required this.onSelectHit,
    required this.onClose,
  });

  final Workspace? activeWorkspace;
  final List<QuickPaletteCommand> commands;
  final List<String> tags;

  /// A null response means the local index is still being prepared.
  final Future<List<SessionSearchHit>?> Function(
    String query,
    int? workspaceId,
    String? tag,
    bool pinnedOnly,
  )
  onSearch;
  final ValueChanged<SessionSearchHit> onSelectHit;
  final VoidCallback onClose;

  @override
  State<FlintSearchPalette> createState() => _FlintSearchPaletteState();
}

class _FlintSearchPaletteState extends State<FlintSearchPalette> {
  static final _searchable = RegExp(r'[\p{Alphabetic}\p{N}]', unicode: true);

  final _ctrl = TextEditingController();
  final _focus = FocusNode();
  final _scope = FocusScopeNode(
    traversalEdgeBehavior: TraversalEdgeBehavior.closedLoop,
  );

  final _selectedKey = GlobalKey();
  String _query = '';
  bool _composing = false;
  bool _pinnedOnly = false;
  String? _tag;
  Timer? _debounce;
  int _seq = 0;
  bool _scopeCurrentWorkspace = false;
  bool _loading = false;
  bool _indexing = false;
  String? _error;
  List<SessionSearchHit> _hits = const [];
  late List<_CommandMatch> _filteredCommands;
  int _selectedIndex = 0;
  bool _selectionMoved = false;

  @override
  void initState() {
    super.initState();
    _filteredCommands = _filterCommands();
    _ctrl.addListener(_onQueryChanged);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _focus.requestFocus();
    });
  }

  @override
  void dispose() {
    _debounce?.cancel();
    _ctrl.removeListener(_onQueryChanged);
    _ctrl.dispose();
    _focus.dispose();
    _scope.dispose();
    super.dispose();
  }

  List<_CommandMatch> _filterCommands() {
    if (_composing || _query.length > 256) return const [];
    return [for (final c in widget.commands) ?_matchCommand(c, _query)];
  }

  @override
  void didUpdateWidget(FlintSearchPalette oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.commands != widget.commands) {
      _filteredCommands = _filterCommands();
      if (_selectedIndex >= _hits.length + _filteredCommands.length) {
        _selectedIndex = 0;
        _selectionMoved = false;
      }
    }
    final previous = _tag;
    _tag = matchingSessionTag(widget.tags, previous);
    final lostTag = previous != null && _tag == null;
    if (lostTag ||
        (_scopeCurrentWorkspace &&
            oldWidget.activeWorkspace?.workspaceId !=
                widget.activeWorkspace?.workspaceId)) {
      if (widget.activeWorkspace == null) _scopeCurrentWorkspace = false;
      _schedule();
    }
  }

  void _onQueryChanged() {
    final q = _ctrl.text.trim();
    final composing = isComposingText(_ctrl.value);
    if (q == _query && _composing == composing) return;
    _query = q;
    _composing = composing;
    _filteredCommands = _filterCommands();
    _schedule();
  }

  void _schedule({bool immediate = false}) {
    // Invalidate in-flight responses at edit time, including during the timer
    // window, IME composition, and when the field becomes empty.
    final token = ++_seq;
    _debounce?.cancel();
    final q = _query;
    setState(() {
      _selectedIndex = 0;
      _selectionMoved = false;
      _error = null;
      _hits = const [];
      _indexing = false;
      _loading = false;
      if (_composing) return;
      // Both history search endpoints enforce a 256-byte UTF-8 limit.
      if (q.length > 256 || utf8.encode(q).length > 256) {
        _error = '搜索内容过长，请缩短后重试。';
      } else if (q.contains('\u0000')) {
        _error = '搜索内容含有无效字符，请修改后重试。';
      } else {
        _loading = _searchable.hasMatch(q);
      }
    });
    if (!_loading) return;
    if (immediate) {
      unawaited(_runSearch(q, token));
    } else {
      _debounce = Timer(const Duration(milliseconds: 160), () {
        unawaited(_runSearch(q, token));
      });
    }
  }

  Future<void> _runSearch(String query, int token) async {
    try {
      final wsId = _scopeCurrentWorkspace
          ? widget.activeWorkspace?.workspaceId
          : null;
      final hits = await widget.onSearch(query, wsId, _tag, _pinnedOnly);
      if (!mounted || token != _seq) return;
      if (hits == null) {
        if (!_indexing) setState(() => _indexing = true);
        _debounce = Timer(const Duration(milliseconds: 250), () {
          unawaited(_runSearch(query, token));
        });
        return;
      }
      setState(() {
        // Keep the selected command when results arrive above it.
        if (_selectionMoved) _selectedIndex += hits.length;
        _hits = hits;
        _loading = false;
      });
      if (_selectionMoved) _revealSelection();
    } on BackendErrorRejected {
      if (!mounted || token != _seq) return;
      setState(() {
        _hits = const [];
        _loading = false;
        _error = '无法搜索历史记录，请检查搜索内容后重试。';
      });
    } on Object {
      if (!mounted || token != _seq) return;
      setState(() {
        _hits = const [];
        _loading = false;
        _error = '搜索失败，请检查服务连接';
      });
    }
  }

  void _refilter(bool scope, String? tag, bool pinned) {
    _scopeCurrentWorkspace = scope;
    _tag = tag;
    _pinnedOnly = pinned;
    _focus.requestFocus();
    _schedule(immediate: true);
  }

  void _select(int index, {bool hover = false}) {
    _selectionMoved = true;
    if (hover && _selectedIndex == index) return;
    setState(() => _selectedIndex = index);
    if (!hover) _revealSelection();
  }

  void _revealSelection() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      final context = _selectedKey.currentContext;
      if (mounted && context != null) {
        // After manual scrolling even ArrowDown can target a row above view.
        final target = context.findRenderObject()!;
        final viewport = RenderAbstractViewport.of(target);
        final position = Scrollable.of(context).position;
        final top = viewport.getOffsetToReveal(target, 0).offset;
        unawaited(
          position.ensureVisible(
            target,
            alignmentPolicy: top < position.pixels
                ? ScrollPositionAlignmentPolicy.keepVisibleAtStart
                : ScrollPositionAlignmentPolicy.keepVisibleAtEnd,
          ),
        );
      }
    });
  }

  void _activate(int index) {
    if (index < _hits.length) {
      final hit = _hits[index];
      widget.onClose();
      widget.onSelectHit(hit);
      return;
    }
    final cmds = _filteredCommands;
    final cmdIdx = index - _hits.length;
    if (cmdIdx >= 0 && cmdIdx < cmds.length) {
      final cmd = cmds[cmdIdx].command;
      widget.onClose();
      cmd.onRun();
    }
  }

  KeyEventResult _handleKey(FocusNode _, KeyEvent event) {
    if (event is KeyUpEvent) return KeyEventResult.ignored;
    if (isComposingText(_ctrl.value)) {
      return KeyEventResult.skipRemainingHandlers;
    }
    final key = event.logicalKey;
    if (key == LogicalKeyboardKey.escape) {
      widget.onClose();
      return KeyEventResult.handled;
    }
    if (!_focus.hasPrimaryFocus) return KeyEventResult.ignored;
    final count = _hits.length + _filteredCommands.length;
    if (count == 0) return KeyEventResult.ignored;
    switch (key) {
      case LogicalKeyboardKey.arrowDown:
        _select((_selectedIndex + 1) % count);
      case LogicalKeyboardKey.arrowUp:
        _select((_selectedIndex - 1) % count);
      case LogicalKeyboardKey.home:
        _select(0);
      case LogicalKeyboardKey.end:
        _select(count - 1);
      case LogicalKeyboardKey.enter || LogicalKeyboardKey.numpadEnter:
        _activate(_selectedIndex);
      default:
        return KeyEventResult.ignored;
    }
    return KeyEventResult.handled;
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final cmds = _filteredCommands;
    final hits = _hits;
    // An edit or an async response can replace these lists before the next
    // frame. Pointer events still hit the rows from the previous layout.
    bool rowsAreCurrent() =>
        identical(hits, _hits) && identical(cmds, _filteredCommands);
    final hasQuery = _query.isNotEmpty && !_composing;
    final status =
        _error ??
        (_loading
            ? (_indexing ? '正在准备历史索引…' : '正在检索…')
            : hasQuery && hits.isEmpty && cmds.isEmpty
            ? '没有匹配的历史记录或命令'
            : null);

    Widget row(int index, Widget child) {
      final selected = index == _selectedIndex;
      final item = index < hits.length
          ? hits[index]
          : cmds[index - hits.length].command.id;
      return Semantics(
        key: ValueKey((index, item)),
        button: true,
        selected: selected,
        liveRegion: selected,
        child: MouseRegion(
          cursor: SystemMouseCursors.click,
          // A stationary pointer must not steal selection during key scrolling.
          onHover: (_) {
            if (rowsAreCurrent()) _select(index, hover: true);
          },
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: () {
              if (rowsAreCurrent()) _activate(index);
            },
            child: DecoratedBox(
              // Only move the scroll target, never a pending tap recognizer.
              key: selected ? _selectedKey : null,
              // Switch immediately, so even mid-frame only one row is lit.
              decoration: BoxDecoration(
                color: selected ? p.popoverActive : Colors.transparent,
                borderRadius: BorderRadius.circular(8),
              ),
              child: Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: 10,
                  vertical: 8,
                ),
                child: child,
              ),
            ),
          ),
        ),
      );
    }

    Widget heading(String text, {String? hint}) => Padding(
      padding: const EdgeInsets.fromLTRB(10, 8, 10, 6),
      child: Row(
        spacing: 12,
        children: [
          Semantics(
            header: true,
            child: Text(
              text,
              style: FlintText.style(
                size: 12,
                color: p.muted,
                weight: FontWeight.w600,
              ),
            ),
          ),
          if (hint != null)
            Expanded(
              child: Text(
                hint,
                textAlign: TextAlign.end,
                style: FlintText.style(size: 12, color: p.muted),
              ),
            ),
        ],
      ),
    );

    return FocusScope(
      node: _scope,
      onKeyEvent: _handleKey,
      child: FlintSessionSearchDialog(
        controller: _ctrl,
        focus: _focus,
        workspace: widget.activeWorkspace,
        tags: widget.tags,
        currentWorkspaceOnly: _scopeCurrentWorkspace,
        tag: _tag,
        pinnedOnly: _pinnedOnly,
        onFilter: _refilter,
        onClose: widget.onClose,
        child: SingleChildScrollView(
          // A new query or filter starts at the first row, even if results
          // arrive before the empty state has been laid out.
          key: ValueKey(_seq),
          padding: const EdgeInsets.fromLTRB(8, 4, 8, 8),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (status != null)
                Padding(
                  padding: const EdgeInsets.all(12),
                  child: Text(
                    status,
                    style: FlintText.style(
                      size: 13,
                      color: _error != null ? p.fg : p.muted,
                    ),
                  ),
                ),
              if (hits.isNotEmpty) ...[
                heading('历史对话匹配（${hits.length}）'),
                for (var i = 0; i < hits.length; i++)
                  row(i, _SearchHitTile(hit: hits[i], query: _query)),
              ],
              if (cmds.isNotEmpty) ...[
                heading('快捷命令', hint: hasQuery ? null : '输入关键词，搜索会话标题与全文'),
                for (var i = 0; i < cmds.length; i++)
                  row(hits.length + i, _CommandTile(match: cmds[i])),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

class _SearchHitTile extends StatelessWidget {
  const _SearchHitTile({required this.hit, required this.query});

  final SessionSearchHit hit;
  final String query;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 10,
      children: [
        Padding(
          padding: const EdgeInsets.only(top: 2),
          child: FlintIcon(
            hit.pinned ? FlintGlyph.pin : FlintGlyph.quote,
            size: 15,
            color: p.muted,
          ),
        ),
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 3,
            children: [
              Row(
                spacing: 8,
                children: [
                  Expanded(
                    child: Text.rich(
                      _highlight(
                        hit.title,
                        _literalMatches(hit.title, query),
                        p,
                      ),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: FlintText.style(
                        size: 14,
                        height: 1.4,
                        color: p.fg,
                      ),
                    ),
                  ),
                  if (hit.archived)
                    Text(
                      '已归档',
                      style: FlintText.style(size: 11, color: p.muted),
                    ),
                  Text(
                    hit.turnNo == 0 ? '标题匹配' : '第 ${hit.turnNo} 轮',
                    style: FlintText.style(size: 11.5, color: p.muted),
                  ),
                ],
              ),
              if (hit.snippet.isNotEmpty)
                RichText(
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  text: _snippet(hit.snippet, p),
                ),
            ],
          ),
        ),
      ],
    );
  }
}

typedef _CommandMatch = ({QuickPaletteCommand command, List<TextRange> ranges});

_CommandMatch? _matchCommand(QuickPaletteCommand cmd, String query) {
  if (query.isEmpty) return (command: cmd, ranges: const []);
  final ranges = _fuzzyMatches(cmd.label, query);
  if (ranges.isEmpty &&
      !cmd.keywords.toLowerCase().contains(query.toLowerCase()) &&
      !cmd.keywords
          .split(' ')
          .any((word) => _fuzzyMatches(word, query).isNotEmpty)) {
    return null;
  }
  return (command: cmd, ranges: ranges);
}

List<TextRange> _literalMatches(String text, String query) => [
  for (final match in RegExp(
    RegExp.escape(query),
    caseSensitive: false,
    unicode: true,
  ).allMatches(text))
    TextRange(start: match.start, end: match.end),
];

// Prefer whole phrases. For an abbreviation, match in order and keep each
// grapheme intact, including combining marks and multi-code-unit characters.
List<TextRange> _fuzzyMatches(String text, String query) {
  final ranges = _literalMatches(text, query);
  if (ranges.isNotEmpty) return ranges;
  final needle = query.toLowerCase().characters.iterator;
  if (!needle.moveNext()) return ranges;
  var offset = 0;
  for (final char in text.characters) {
    final end = offset + char.length;
    if (char.toLowerCase() == needle.current) {
      ranges.add(TextRange(start: offset, end: end));
      if (!needle.moveNext()) return ranges;
    }
    offset = end;
  }
  return const [];
}

TextSpan _snippet(String marked, FlintPalette p) {
  final text = StringBuffer();
  final ranges = <TextRange>[];
  int? start;
  for (final unit in marked.codeUnits) {
    if (unit == 2) {
      start = text.length;
    } else if (unit == 3) {
      if (start != null) ranges.add(TextRange(start: start, end: text.length));
      start = null;
    } else {
      text.writeCharCode(unit);
    }
  }
  return _highlight(
    text.toString(),
    ranges,
    p,
    style: FlintText.style(size: 13, height: 1.45, color: p.muted),
  );
}

TextSpan _highlight(
  String text,
  List<TextRange> ranges,
  FlintPalette p, {
  TextStyle? style,
}) {
  if (ranges.isEmpty) return TextSpan(text: text, style: style);
  final spans = <TextSpan>[];
  var cursor = 0;
  for (final range in ranges) {
    if (range.start > cursor) {
      spans.add(TextSpan(text: text.substring(cursor, range.start)));
    }
    spans.add(
      TextSpan(
        text: range.textInside(text),
        style: TextStyle(
          fontWeight: FontWeight.w700,
          fontVariations: const [FontVariation.weight(700)],
          color: p.fg,
          backgroundColor: Colors.transparent,
        ),
      ),
    );
    cursor = range.end;
  }
  if (cursor < text.length) spans.add(TextSpan(text: text.substring(cursor)));
  return TextSpan(style: style, children: spans);
}

class _CommandTile extends StatelessWidget {
  const _CommandTile({required this.match});

  final _CommandMatch match;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final cmd = match.command;
    return Row(
      spacing: 10,
      children: [
        FlintIcon(cmd.icon, size: 15, color: p.muted),
        Expanded(
          child: Text.rich(
            _highlight(cmd.label, match.ranges, p),
            style: FlintText.style(size: 14, height: 1.4, color: p.fg),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
          ),
        ),
        if (cmd.shortcut.isNotEmpty) FlintKeycap(cmd.shortcut),
      ],
    );
  }
}
