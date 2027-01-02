import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import 'primitives.dart';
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

/// Borderless, zero-shadow `Ctrl+K` global FTS5 search & quick-command palette.
/// Parses `U+0002` / `U+0003` highlight markers as plain text spans.
class FlintSearchPalette extends StatefulWidget {
  const FlintSearchPalette({
    super.key,
    required this.activeWorkspace,
    required this.commands,
    required this.onSearch,
    required this.onSelectHit,
    required this.onClose,
  });

  final Workspace? activeWorkspace;
  final List<QuickPaletteCommand> commands;
  final Future<List<SearchHit>> Function(String query, int? workspaceId)
  onSearch;
  final ValueChanged<SearchHit> onSelectHit;
  final VoidCallback onClose;

  @override
  State<FlintSearchPalette> createState() => _FlintSearchPaletteState();
}

class _FlintSearchPaletteState extends State<FlintSearchPalette> {
  final _ctrl = TextEditingController();
  final _focus = FocusNode();
  final _scroll = ScrollController();
  final _selectedRow = GlobalKey();
  bool _navigated = false;

  Timer? _debounce;
  int _seq = 0;
  bool _scopeCurrentWorkspace = false;
  bool _loading = false;
  String? _error;
  List<SearchHit> _hits = const [];
  int _selectedIndex = 0;

  @override
  void didUpdateWidget(FlintSearchPalette oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (_scopeCurrentWorkspace &&
        oldWidget.activeWorkspace?.workspaceId !=
            widget.activeWorkspace?.workspaceId) {
      _scopeCurrentWorkspace = widget.activeWorkspace != null;
      _search(immediate: true);
    }
    if (_selectedIndex >= _totalItems) _selectedIndex = 0;
  }

  @override
  void dispose() {
    _debounce?.cancel();
    _scroll.dispose();
    _ctrl.dispose();
    _focus.dispose();
    super.dispose();
  }

  List<QuickPaletteCommand> get _filteredCommands {
    final q = _ctrl.text.trim().toLowerCase();
    if (q.isEmpty) return widget.commands;
    return [
      for (final c in widget.commands)
        if (c.label.toLowerCase().contains(q) ||
            c.shortcut.toLowerCase().contains(q) ||
            c.keywords.toLowerCase().contains(q))
          c,
    ];
  }

  int get _totalItems => _hits.length + _filteredCommands.length;

  void _search({bool immediate = false}) {
    _debounce?.cancel();
    // Invalidate immediately, even while waiting for the next debounce or
    // clearing the field. Enter must never land on a previous query's hit.
    final token = ++_seq;
    final query = _ctrl.text.trim();
    _selectedIndex = 0;
    _navigated = false;
    _error = null;
    _hits = const [];
    _loading = query.isNotEmpty;
    if (_scroll.hasClients && _scroll.offset != 0) _revealSelection();
    if (query.isEmpty) return;
    if (immediate) {
      unawaited(_runSearch(query, token));
    } else {
      _debounce = Timer(const Duration(milliseconds: 120), () {
        unawaited(_runSearch(query, token));
      });
    }
  }

  Future<void> _runSearch(String query, int token) async {
    List<SearchHit> results = const [];
    String? error;
    try {
      final wsId = _scopeCurrentWorkspace
          ? widget.activeWorkspace?.workspaceId
          : null;
      results = await widget.onSearch(query, wsId);
    } on BackendErrorRejected catch (e) {
      error = e.reason;
    } on Object {
      error = '搜索失败，请检查本地服务连接';
    }
    if (!mounted || token != _seq) return;
    setState(() {
      _hits = results;
      _loading = false;
      _error = error;
      // Preserve a command the user has already chosen while FTS was running.
      if (_navigated) _selectedIndex += results.length;
    });
    if (_navigated) _revealSelection();
  }

  void _toggleScope() {
    setState(() {
      _scopeCurrentWorkspace = !_scopeCurrentWorkspace;
      _search(immediate: true);
    });
    _focus.requestFocus();
  }

  void _select(int index, {bool keyboard = false}) {
    _navigated = true;
    if (index != _selectedIndex) setState(() => _selectedIndex = index);
    if (keyboard) _revealSelection();
  }

  void _revealSelection() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !_scroll.hasClients) return;
      if (_selectedIndex == 0) {
        _scroll.jumpTo(0);
        return;
      }
      final row = _selectedRow.currentContext;
      if (row == null) return;
      // Both policies are no-ops for a row that already fits the viewport.
      for (final policy in [
        ScrollPositionAlignmentPolicy.keepVisibleAtStart,
        ScrollPositionAlignmentPolicy.keepVisibleAtEnd,
      ]) {
        unawaited(Scrollable.ensureVisible(row, alignmentPolicy: policy));
      }
    });
  }

  void _activateCurrent() {
    final cmds = _filteredCommands;
    if (_selectedIndex < _hits.length) {
      final hit = _hits[_selectedIndex];
      widget.onClose();
      widget.onSelectHit(hit);
      return;
    }
    final cmdIdx = _selectedIndex - _hits.length;
    if (cmdIdx >= 0 && cmdIdx < cmds.length) {
      final cmd = cmds[cmdIdx];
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
    final count = _totalItems;
    if (key == LogicalKeyboardKey.arrowDown && count > 0) {
      _select((_selectedIndex + 1) % count, keyboard: true);
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.arrowUp && count > 0) {
      _select((_selectedIndex - 1 + count) % count, keyboard: true);
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.enter ||
        key == LogicalKeyboardKey.numpadEnter) {
      if (event is KeyDownEvent && count > 0) _activateCurrent();
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final cmds = _filteredCommands;
    final message =
        _error ??
        (_loading
            ? '正在检索…'
            : _totalItems == 0 && _ctrl.text.trim().isNotEmpty
            ? '没有匹配的历史记录或命令'
            : null);

    Widget group(String title) => Semantics(
      header: true,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 10, 12, 6),
        child: Text(
          title,
          style: FlintText.style(
            size: 12,
            weight: FontWeight.w600,
            color: p.muted,
          ),
        ),
      ),
    );

    Widget row(int index, Widget child) {
      final selected = index == _selectedIndex;
      return Semantics(
        key: selected ? _selectedRow : null,
        selected: selected,
        button: true,
        child: MouseRegion(
          cursor: SystemMouseCursors.click,
          // Re-layout or scrolling under a stationary mouse fires onEnter.
          // Only actual pointer motion should take over keyboard selection.
          onHover: (_) => _select(index),
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: () {
              _select(index);
              _activateCurrent();
            },
            child: Container(
              key: ValueKey('palette-row-$index'),
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 9),
              decoration: BoxDecoration(
                color: selected ? p.popoverActive : null,
                borderRadius: BorderRadius.circular(FlintButtonSize.radius),
              ),
              child: child,
            ),
          ),
        ),
      );
    }

    return Focus(
      canRequestFocus: false,
      onKeyEvent: _handleKey,
      child: Stack(
        children: [
          Positioned.fill(
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: widget.onClose,
              child: ColoredBox(color: p.fg.withValues(alpha: 0.14)),
            ),
          ),
          Align(
            // Keep the field stationary when the async history group arrives.
            alignment: Alignment.topCenter,
            child: Padding(
              padding: EdgeInsets.fromLTRB(
                24,
                (MediaQuery.sizeOf(context).height * 0.14).clamp(16.0, 120.0),
                24,
                16,
              ),
              child: ConstrainedBox(
                constraints: const BoxConstraints(
                  maxWidth: 640,
                  maxHeight: 460,
                ),
                child: FlintHairline.menu(
                  palette: p,
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      ColoredBox(
                        color: p.surface,
                        child: Padding(
                          padding: const EdgeInsets.fromLTRB(
                            18,
                            FlintCorners.menuInset,
                            FlintCorners.menuInset,
                            FlintCorners.menuInset,
                          ),
                          child: Row(
                            spacing: 10,
                            children: [
                              FlintIcon(
                                FlintGlyph.search,
                                size: 18,
                                color: p.muted,
                              ),
                              Expanded(
                                child: TextField(
                                  key: const ValueKey('search-palette-input'),
                                  controller: _ctrl,
                                  focusNode: _focus,
                                  autofocus: true,
                                  onChanged: (_) => setState(_search),
                                  style: FlintText.style(size: 16, color: p.fg),
                                  cursorColor: p.fg,
                                  textAlignVertical: TextAlignVertical.center,
                                  decoration: InputDecoration(
                                    constraints: BoxConstraints.tightFor(
                                      height: FlintButtonSize.toolbar.height,
                                    ),
                                    isDense: true,
                                    border: InputBorder.none,
                                    hintText: '全文搜索历史对话或输入快捷命令…',
                                    hintStyle: FlintText.style(
                                      size: 15,
                                      color: p.muted,
                                    ),
                                    contentPadding: EdgeInsets.zero,
                                  ),
                                ),
                              ),
                              if (widget.activeWorkspace case final ws?)
                                ConstrainedBox(
                                  constraints: BoxConstraints(
                                    maxWidth:
                                        (MediaQuery.sizeOf(context).width * .20)
                                            .clamp(60.0, 148.0),
                                  ),
                                  child: FlintButton(
                                    size: FlintButtonSize.toolbar,
                                    label: _scopeCurrentWorkspace
                                        ? ws.displayName
                                        : '全部',
                                    tooltip: _scopeCurrentWorkspace
                                        ? '当前仅搜索 ${ws.displayName}，点击切换为全部'
                                        : '当前搜索全部工作区，点击限定到 ${ws.displayName}',
                                    selected: _scopeCurrentWorkspace,
                                    onPressed: _toggleScope,
                                  ),
                                ),
                              FlintButton(
                                size: FlintButtonSize.toolbar,
                                icon: FlintGlyph.close,
                                tooltip: '关闭 (Esc)',
                                onPressed: widget.onClose,
                              ),
                            ],
                          ),
                        ),
                      ),
                      Flexible(
                        // The shell requests at most 25 hits. Keep variable-height
                        // snippets mounted so wrapping selection can jump instantly.
                        child: SingleChildScrollView(
                          controller: _scroll,
                          padding: const EdgeInsets.fromLTRB(
                            FlintCorners.menuInset,
                            2,
                            FlintCorners.menuInset,
                            FlintCorners.menuInset,
                          ),
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.stretch,
                            children: [
                              if (message != null)
                                Padding(
                                  padding: const EdgeInsets.all(12),
                                  child: Text(
                                    message,
                                    style: FlintText.style(
                                      size: 13,
                                      color: p.muted,
                                    ),
                                  ),
                                ),
                              if (_hits.isNotEmpty) ...[
                                group('历史对话匹配（${_hits.length}）'),
                                for (final (i, hit) in _hits.indexed)
                                  row(i, _SearchHitTile(hit: hit)),
                              ],
                              if (cmds.isNotEmpty) ...[
                                group('快捷命令'),
                                for (final (i, cmd) in cmds.indexed)
                                  row(_hits.length + i, _CommandTile(cmd: cmd)),
                              ],
                            ],
                          ),
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _SearchHitTile extends StatelessWidget {
  const _SearchHitTile({required this.hit});
  final SearchHit hit;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 3,
      children: [
        Row(
          spacing: 8,
          children: [
            Expanded(
              child: Text(
                hit.title,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: FlintText.style(
                  size: 14,
                  weight: FontWeight.w600,
                  color: p.fg,
                ),
              ),
            ),
            Text(
              hit.turnNo == 0 ? '标题匹配' : '第 ${hit.turnNo} 轮',
              style: FlintText.style(size: 12, color: p.muted),
            ),
          ],
        ),
        if (hit.snippet.isNotEmpty)
          RichText(
            maxLines: 2,
            overflow: TextOverflow.ellipsis,
            text: TextSpan(
              style: FlintText.style(size: 13, color: p.muted, height: 1.45),
              children: _parseSnippetSpans(hit.snippet, p),
            ),
          ),
      ],
    );
  }
}

List<InlineSpan> _parseSnippetSpans(String snippet, FlintPalette p) {
  final spans = <InlineSpan>[];
  var cursor = 0;
  while (cursor < snippet.length) {
    final start = snippet.indexOf('\u0002', cursor);
    if (start < 0) {
      spans.add(TextSpan(text: snippet.substring(cursor)));
      break;
    }
    if (start > cursor) {
      spans.add(TextSpan(text: snippet.substring(cursor, start)));
    }
    final end = snippet.indexOf('\u0003', start + 1);
    if (end < 0) {
      spans.add(TextSpan(text: snippet.substring(start + 1)));
      break;
    }
    spans.add(
      TextSpan(
        text: snippet.substring(start + 1, end),
        style: FlintText.style(
          size: 12.5,
          weight: FontWeight.w600,
          color: p.fg,
        ).copyWith(backgroundColor: p.active),
      ),
    );
    cursor = end + 1;
  }
  return spans;
}

class _CommandTile extends StatelessWidget {
  const _CommandTile({required this.cmd});
  final QuickPaletteCommand cmd;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Row(
      spacing: 10,
      children: [
        FlintIcon(cmd.icon, size: 16, color: p.muted),
        Expanded(
          child: Text(
            cmd.label,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: FlintText.style(
              size: 14,
              weight: FontWeight.w500,
              color: p.fg,
            ),
          ),
        ),
        if (cmd.shortcut.isNotEmpty)
          Container(
            key: ValueKey('palette-shortcut-${cmd.id}'),
            constraints: const BoxConstraints(maxWidth: 160),
            padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
            decoration: BoxDecoration(
              color: p.surface,
              borderRadius: BorderRadius.circular(5),
            ),
            child: Text(
              cmd.shortcut,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: FlintText.style(size: 12, color: p.muted, monospace: true),
            ),
          ),
      ],
    );
  }
}
