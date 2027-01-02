import 'dart:async';
import 'dart:convert';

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

/// Borderless, zero-shadow `Ctrl+K` global FTS5 search & quick-command palette.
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
    _scope.dispose();
    super.dispose();
  }

  List<QuickPaletteCommand> get _filteredCommands {
    if (_composing) return const [];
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

  @override
  void didUpdateWidget(FlintSearchPalette oldWidget) {
    super.didUpdateWidget(oldWidget);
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

  void _refilter(bool scope, String? tag, bool pinned) {
    _scopeCurrentWorkspace = scope;
    _tag = tag;
    _pinnedOnly = pinned;
    _focus.requestFocus();
    _schedule(immediate: true);
  }

  void _move(int delta) {
    setState(() => _selectedIndex = (_selectedIndex + delta) % _totalItems);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      final context = _selectedKey.currentContext;
      if (mounted && context != null) {
        unawaited(Scrollable.ensureVisible(context, alignment: 0.5));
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
    if (!_focus.hasPrimaryFocus) return KeyEventResult.ignored;
    final count = _totalItems;
    if (key == LogicalKeyboardKey.arrowDown && count > 0) {
      _move(1);
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.arrowUp && count > 0) {
      _move(-1);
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
    final hasQuery = _query.isNotEmpty && !_composing;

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
          padding: const EdgeInsets.all(8),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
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
                    _indexing ? '正在准备历史索引…' : '正在检索…',
                    style: FlintText.style(size: 13, color: p.muted),
                  ),
                )
              else if (hasQuery && _hits.isEmpty && cmds.isEmpty)
                Padding(
                  padding: const EdgeInsets.all(16),
                  child: Text(
                    '没有匹配的历史记录或命令',
                    textAlign: TextAlign.center,
                    style: FlintText.style(size: 13, color: p.muted),
                  ),
                ),
              if (_hits.isNotEmpty) ...[
                Padding(
                  padding: const EdgeInsets.fromLTRB(10, 4, 10, 6),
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
                    key: _selectedIndex == i ? _selectedKey : null,
                    hit: _hits[i],
                    selected: _selectedIndex == i,
                    onHover: () => setState(() => _selectedIndex = i),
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
                    key: _selectedIndex == _hits.length + i
                        ? _selectedKey
                        : null,
                    cmd: cmds[i],
                    selected: _selectedIndex == _hits.length + i,
                    onHover: () =>
                        setState(() => _selectedIndex = _hits.length + i),
                    onTap: () {
                      widget.onClose();
                      cmds[i].onRun();
                    },
                  ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

class _SearchHitTile extends StatelessWidget {
  const _SearchHitTile({
    super.key,
    required this.hit,
    required this.selected,
    required this.onHover,
    required this.onTap,
  });

  final SessionSearchHit hit;
  final bool selected;
  final VoidCallback onHover;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Semantics(
      button: true,
      selected: selected,
      liveRegion: selected,
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        onEnter: (_) => onHover(),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: onTap,
          child: AnimatedContainer(
            duration: FlintMotion.resolve(context, FlintMotion.fast),
            curve: FlintMotion.easeOut,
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
                    if (hit.archived)
                      Text(
                        '已归档',
                        style: FlintText.style(size: 11, color: p.muted),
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
    super.key,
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
    return Semantics(
      button: true,
      selected: selected,
      liveRegion: selected,
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        onEnter: (_) => onHover(),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: onTap,
          child: AnimatedContainer(
            duration: FlintMotion.resolve(context, FlintMotion.fast),
            curve: FlintMotion.easeOut,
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
      ),
    );
  }
}
