import 'dart:async';
import 'dart:convert';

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

  Timer? _debounce;
  int _seq = 0;
  String _query = '';
  bool _composing = false;
  static final _searchable = RegExp(r'[\p{Alphabetic}\p{N}]', unicode: true);
  bool _scopeCurrentWorkspace = false;
  bool _loading = false;
  String? _error;
  List<SearchHit> _hits = const [];
  int _selectedIndex = 0;

  @override
  void initState() {
    super.initState();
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
    super.dispose();
  }

  List<QuickPaletteCommand> get _filteredCommands {
    final q = _query.toLowerCase();
    if (q.isEmpty) return widget.commands;
    return [
      for (final c in widget.commands)
        if (c.label.toLowerCase().contains(q) ||
            c.keywords.toLowerCase().contains(q))
          c,
    ];
  }

  int get _totalItems => _hits.length + _filteredCommands.length;

  void _onQueryChanged() {
    final query = _ctrl.text.trim();
    final composing = isComposingText(_ctrl.value);
    if (query == _query && composing == _composing) return;
    _query = query;
    _composing = composing;
    _scheduleSearch();
  }

  void _scheduleSearch() {
    // Invalidate a pending reply even when the new query never leaves the window.
    _debounce?.cancel();
    final token = ++_seq;
    final q = _query;
    setState(() {
      _selectedIndex = 0;
      _hits = const [];
      _loading = false;
      _error = null;
      if (_composing) return;
      // Match the daemon's search_history byte limit without truncating a paste.
      if (q.length > 256 || utf8.encode(q).length > 256) {
        _error = '搜索内容过长，请缩短后重试。';
      } else if (q.contains('\u0000')) {
        _error = '搜索内容含有无效字符，请修改后重试。';
      }
    });
    if (_composing || _error != null || !_searchable.hasMatch(q)) return;
    _debounce = Timer(const Duration(milliseconds: 140), () {
      unawaited(_runSearch(q, token));
    });
  }

  Future<void> _runSearch(String query, int token) async {
    if (mounted) setState(() => _loading = true);
    try {
      final wsId = _scopeCurrentWorkspace
          ? widget.activeWorkspace?.workspaceId
          : null;
      final hits = await widget.onSearch(query, wsId);
      if (!mounted || token != _seq) return;
      setState(() {
        // A delayed reply must not turn a keyboard-selected command into a hit.
        if (_selectedIndex > 0) _selectedIndex += hits.length;
        _hits = hits;
        _loading = false;
      });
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

  void _toggleScope() {
    _scopeCurrentWorkspace = !_scopeCurrentWorkspace;
    _scheduleSearch();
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
    if (isComposingText(_ctrl.value)) return KeyEventResult.ignored;
    final key = event.logicalKey;
    if (key == LogicalKeyboardKey.escape) {
      widget.onClose();
      return KeyEventResult.handled;
    }
    final count = _totalItems;
    if (key == LogicalKeyboardKey.arrowDown && count > 0) {
      setState(() => _selectedIndex = (_selectedIndex + 1) % count);
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.arrowUp && count > 0) {
      setState(() => _selectedIndex = (_selectedIndex - 1 + count) % count);
      return KeyEventResult.handled;
    }
    if ((key == LogicalKeyboardKey.enter ||
            key == LogicalKeyboardKey.numpadEnter) &&
        count > 0) {
      _activateCurrent();
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final cmds = _filteredCommands;
    final hasQuery = _ctrl.text.trim().isNotEmpty;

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
            alignment: const Alignment(0, -0.58),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 24),
              child: ConstrainedBox(
                constraints: const BoxConstraints(
                  maxWidth: 620,
                  maxHeight: 460,
                ),
                child: Material(
                  color: p.popover,
                  shape: p.popoverShape(16),
                  clipBehavior: Clip.antiAlias,
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      Padding(
                        padding: const EdgeInsets.fromLTRB(16, 12, 12, 10),
                        child: Row(
                          spacing: 8,
                          children: [
                            FlintIcon(
                              FlintGlyph.search,
                              size: 16,
                              color: p.muted,
                            ),
                            Expanded(
                              child: TextField(
                                key: const ValueKey('search-palette-input'),
                                controller: _ctrl,
                                focusNode: _focus,
                                style: FlintText.style(size: 15, color: p.fg),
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
                                  contentPadding: const EdgeInsets.symmetric(
                                    vertical: 4,
                                  ),
                                ),
                              ),
                            ),
                            if (widget.activeWorkspace case final ws?)
                              Flexible(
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
                      ColoredBox(
                        color: p.divider,
                        child: const SizedBox(height: 1),
                      ),
                      Flexible(
                        child: ListView(
                          shrinkWrap: true,
                          padding: const EdgeInsets.all(8),
                          children: [
                            if (_error != null)
                              Padding(
                                padding: const EdgeInsets.all(12),
                                child: Text(
                                  _error!,
                                  style: FlintText.style(size: 13, color: p.fg),
                                ),
                              )
                            else if (_loading)
                              Padding(
                                padding: const EdgeInsets.all(12),
                                child: Text(
                                  '正在检索…',
                                  style: FlintText.style(
                                    size: 13,
                                    color: p.muted,
                                  ),
                                ),
                              )
                            else if (hasQuery && _hits.isEmpty && cmds.isEmpty)
                              Padding(
                                padding: const EdgeInsets.all(16),
                                child: Text(
                                  '没有匹配的历史记录或命令',
                                  textAlign: TextAlign.center,
                                  style: FlintText.style(
                                    size: 13,
                                    color: p.muted,
                                  ),
                                ),
                              ),
                            if (_hits.isNotEmpty) ...[
                              Padding(
                                padding: const EdgeInsets.fromLTRB(
                                  10,
                                  4,
                                  10,
                                  6,
                                ),
                                child: Text(
                                  '历史对话匹配（${_hits.length}）',
                                  style: FlintText.style(
                                    size: 11,
                                    weight: FontWeight.w600,
                                    color: p.muted,
                                  ),
                                ),
                              ),
                              for (var i = 0; i < _hits.length; i++)
                                _SearchHitTile(
                                  hit: _hits[i],
                                  selected: _selectedIndex == i,
                                  onHover: () =>
                                      setState(() => _selectedIndex = i),
                                  onTap: () {
                                    widget.onClose();
                                    widget.onSelectHit(_hits[i]);
                                  },
                                ),
                            ],
                            if (cmds.isNotEmpty) ...[
                              Padding(
                                padding: EdgeInsets.fromLTRB(
                                  10,
                                  _hits.isNotEmpty ? 10 : 4,
                                  10,
                                  6,
                                ),
                                child: Text(
                                  '快捷命令',
                                  style: FlintText.style(
                                    size: 11,
                                    weight: FontWeight.w600,
                                    color: p.muted,
                                  ),
                                ),
                              ),
                              for (var i = 0; i < cmds.length; i++)
                                _CommandTile(
                                  cmd: cmds[i],
                                  selected: _selectedIndex == _hits.length + i,
                                  onHover: () => setState(
                                    () => _selectedIndex = _hits.length + i,
                                  ),
                                  onTap: () {
                                    widget.onClose();
                                    cmds[i].onRun();
                                  },
                                ),
                            ],
                          ],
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
  const _SearchHitTile({
    required this.hit,
    required this.selected,
    required this.onHover,
    required this.onTap,
  });

  final SearchHit hit;
  final bool selected;
  final VoidCallback onHover;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      onEnter: (_) => onHover(),
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onTap,
        child: AnimatedContainer(
          duration: FlintMotion.fast,
          margin: const EdgeInsets.only(bottom: 4),
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
          decoration: BoxDecoration(
            color: selected ? p.popoverHover : p.hover.withValues(alpha: 0.0),
            borderRadius: BorderRadius.circular(9),
          ),
          child: Column(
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
                        size: 13.5,
                        weight: FontWeight.w600,
                        color: p.fg,
                      ),
                    ),
                  ),
                  Text(
                    hit.turnNo == 0 ? '标题匹配' : '第 ${hit.turnNo} 轮',
                    style: FlintText.style(size: 11, color: p.muted),
                  ),
                ],
              ),
              if (hit.snippet.isNotEmpty)
                RichText(
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  text: TextSpan(
                    style: FlintText.style(
                      size: 12.5,
                      color: p.muted,
                      height: 1.45,
                    ),
                    children: _parseSnippetSpans(hit.snippet, p),
                  ),
                ),
            ],
          ),
        ),
      ),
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
  const _CommandTile({
    required this.cmd,
    required this.selected,
    required this.onHover,
    required this.onTap,
  });

  final QuickPaletteCommand cmd;
  final bool selected;
  final VoidCallback onHover;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      onEnter: (_) => onHover(),
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onTap,
        child: AnimatedContainer(
          duration: FlintMotion.fast,
          margin: const EdgeInsets.only(bottom: 4),
          height: 36,
          padding: const EdgeInsets.symmetric(horizontal: 10),
          decoration: BoxDecoration(
            color: selected ? p.popoverHover : p.hover.withValues(alpha: 0.0),
            borderRadius: BorderRadius.circular(9),
          ),
          child: Row(
            spacing: 10,
            children: [
              FlintIcon(cmd.icon, size: 14, color: p.muted),
              Expanded(
                child: Text(
                  cmd.label,
                  style: FlintText.style(
                    size: 13.5,
                    weight: FontWeight.w500,
                    color: p.fg,
                  ),
                ),
              ),
              if (cmd.shortcut.isNotEmpty)
                Text(
                  cmd.shortcut,
                  style: FlintText.style(
                    size: 12,
                    color: p.muted,
                    monospace: true,
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}
