import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import 'primitives.dart';
import 'quick_palette.dart';
import 'tokens.dart';

enum PaletteGroup {
  action('快捷操作'),
  recent('最近会话'),
  workspace('切换工作区');

  const PaletteGroup(this.label);
  final String label;
}

final class QuickPaletteCommand {
  const QuickPaletteCommand({
    required this.id,
    required this.label,
    this.shortcut = '',
    required this.icon,
    this.keywords = '',
    this.group = PaletteGroup.action,
    this.workspaceId,
    required this.onRun,
  });

  final String id;
  final String label;
  final String shortcut;
  final FlintGlyph icon;

  /// Separate aliases with | so phrases such as "zoom in" stay together.
  final String keywords;
  final PaletteGroup group;
  final int? workspaceId;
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

typedef _Result = ({QuickPaletteCommand cmd, PaletteMatch match, int order});

class _FlintSearchPaletteState extends State<FlintSearchPalette> {
  final _ctrl = TextEditingController();
  final _focus = FocusNode();
  final _scroll = ScrollController();
  final _selection = GlobalKey();

  Timer? _debounce;
  int _seq = 0;
  bool _scopeCurrentWorkspace = false;
  bool _composing = false;
  PaletteQuery _query = PaletteQuery('');
  bool _loading = false;
  String? _error;
  List<SearchHit> _hits = const [];
  List<_Result> _results = const [];
  int _selectedIndex = 0;

  @override
  void initState() {
    super.initState();
    _filter();
    _ctrl.addListener(_onQueryChanged);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _focus.requestFocus();
    });
  }

  @override
  void didUpdateWidget(FlintSearchPalette oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (_scopeCurrentWorkspace &&
        oldWidget.activeWorkspace?.workspaceId !=
            widget.activeWorkspace?.workspaceId) {
      _scopeCurrentWorkspace = widget.activeWorkspace != null;
      _refresh();
    } else if (oldWidget.commands != widget.commands) {
      final id = _selectedIndex < _results.length
          ? _results[_selectedIndex].cmd.id
          : null;
      final hitIndex = _selectedIndex - _results.length;
      _filter();
      _selectedIndex = id != null
          ? _results.indexWhere((r) => r.cmd.id == id)
          : _results.length + hitIndex;
      if (_selectedIndex < 0 || _selectedIndex >= _totalItems) {
        _selectedIndex = 0;
      }
    }
  }

  @override
  void dispose() {
    _debounce?.cancel();
    _ctrl.removeListener(_onQueryChanged);
    _ctrl.dispose();
    _focus.dispose();
    _scroll.dispose();
    super.dispose();
  }

  int get _totalItems => _results.length + _hits.length;

  void _filter() {
    if (_query.error != null) {
      _results = const [];
      return;
    }
    final groups = <PaletteGroup, List<_Result>>{};
    for (final (order, cmd) in widget.commands.indexed) {
      if (cmd.group == PaletteGroup.recent) {
        if (_scopeCurrentWorkspace &&
            cmd.workspaceId != widget.activeWorkspace?.workspaceId) {
          continue;
        }
        if (_query.text.isEmpty && groups[cmd.group]?.length == 8) continue;
      }
      final match = _query.match(
        cmd.label,
        aliases: _query.text.isEmpty || cmd.keywords.isEmpty
            ? const []
            : cmd.keywords.split('|'),
      );
      if (match == null) continue;
      (groups[cmd.group] ??= []).add((cmd: cmd, match: match, order: order));
    }
    int compare(_Result a, _Result b) {
      final byScore = b.match.score.compareTo(a.match.score);
      return byScore != 0 ? byScore : a.order.compareTo(b.order);
    }

    // Keep groups together, with the strongest local match one Enter away.
    final ranked = groups.values.toList();
    for (final group in ranked) {
      group.sort(compare);
    }
    ranked.sort((a, b) => compare(a.first, b.first));
    _results = [for (final group in ranked) ...group];
  }

  void _onQueryChanged() {
    final q = _ctrl.text.trim();
    final composing = isComposingText(_ctrl.value);
    if (q == _query.text && composing == _composing) return;
    setState(() {
      if (q != _query.text) _query = PaletteQuery(q);
      _composing = composing;
      _refresh();
    });
  }

  void _refresh() {
    // Invalidate old requests immediately, including during debounce and IME.
    _debounce?.cancel();
    final token = ++_seq;
    _selectedIndex = 0;
    _error = _query.error;
    _hits = const [];
    _filter();
    if (_scroll.hasClients) _scroll.jumpTo(0);
    _loading = !_composing && _query.canSearchHistory;
    if (!_loading) return;
    _debounce = Timer(const Duration(milliseconds: 140), () {
      unawaited(_runSearch(token));
    });
  }

  Future<void> _runSearch(int token) async {
    try {
      final wsId = _scopeCurrentWorkspace
          ? widget.activeWorkspace?.workspaceId
          : null;
      final hits = await widget.onSearch(_query.text, wsId);
      if (!mounted || token != _seq) return;
      setState(() {
        _hits = hits;
        _loading = false;
      });
    } on Object {
      if (!mounted || token != _seq) return;
      setState(() {
        _loading = false;
        _error = '暂时无法搜索历史记录，请稍后重试。';
      });
    }
  }

  void _toggleScope() {
    setState(() {
      _scopeCurrentWorkspace = !_scopeCurrentWorkspace;
      _refresh();
    });
    _focus.requestFocus();
  }

  void _activate(int index) {
    if (index < 0 || index >= _totalItems || isComposingText(_ctrl.value)) {
      return;
    }
    widget.onClose();
    if (index < _results.length) {
      _results[index].cmd.onRun();
    } else {
      widget.onSelectHit(_hits[index - _results.length]);
    }
  }

  void _move(int delta) {
    if (_totalItems == 0) return;
    setState(() => _selectedIndex = (_selectedIndex + delta) % _totalItems);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !_scroll.hasClients) return;
      if (_selectedIndex == 0) {
        _scroll.jumpTo(0);
        return;
      }
      final target = _selection.currentContext?.findRenderObject();
      if (target == null) return;
      for (final policy in [
        ScrollPositionAlignmentPolicy.keepVisibleAtStart,
        ScrollPositionAlignmentPolicy.keepVisibleAtEnd,
      ]) {
        _scroll.position.ensureVisible(target, alignmentPolicy: policy);
      }
    });
  }

  KeyEventResult _handleKey(FocusNode _, KeyEvent event) {
    if (event is KeyUpEvent || event.synthesized) return KeyEventResult.ignored;
    if (isComposingText(_ctrl.value)) {
      return KeyEventResult.skipRemainingHandlers;
    }
    final hw = HardwareKeyboard.instance;
    if (hw.isControlPressed ||
        hw.isMetaPressed ||
        hw.isAltPressed ||
        hw.isShiftPressed) {
      return KeyEventResult.ignored;
    }
    final key = event.logicalKey;
    if (key == LogicalKeyboardKey.escape) {
      if (event is KeyDownEvent) widget.onClose();
    } else if (key == LogicalKeyboardKey.arrowDown) {
      _move(1);
    } else if (key == LogicalKeyboardKey.arrowUp) {
      _move(-1);
    } else if (key == LogicalKeyboardKey.enter ||
        key == LogicalKeyboardKey.numpadEnter) {
      if (event is KeyDownEvent) _activate(_selectedIndex);
    } else {
      return KeyEventResult.ignored;
    }
    return KeyEventResult.handled;
  }

  Widget _row(int i) {
    final selected = _selectedIndex == i;
    void hover() {
      if (i != _selectedIndex) setState(() => _selectedIndex = i);
    }

    return Semantics(
      key: selected ? _selection : null,
      button: true,
      selected: selected,
      child: i < _results.length
          ? _CommandTile(
              cmd: _results[i].cmd,
              match: _results[i].match,
              selected: selected,
              onHover: hover,
              onTap: () => _activate(i),
            )
          : _SearchHitTile(
              hit: _hits[i - _results.length],
              selected: selected,
              onHover: hover,
              onTap: () => _activate(i),
            ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    Widget heading(String title) => Padding(
      padding: const EdgeInsets.fromLTRB(10, 6, 10, 6),
      child: Text(
        title,
        style: FlintText.style(
          size: 11.5,
          weight: FontWeight.w600,
          color: p.muted,
        ),
      ),
    );
    final status = switch (_error) {
      final message? => message,
      _ when _loading => '正在搜索历史记录…',
      _ when _query.text.isNotEmpty && !_composing && _totalItems == 0 =>
        '没有找到匹配的内容',
      _ => null,
    };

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
            alignment: Alignment.topCenter,
            child: Padding(
              padding: EdgeInsets.fromLTRB(
                16,
                MediaQuery.sizeOf(context).height * .1,
                16,
                16,
              ),
              child: ConstrainedBox(
                constraints: const BoxConstraints(
                  maxWidth: 620,
                  maxHeight: 640,
                ),
                child: Material(
                  color: p.popover,
                  borderRadius: BorderRadius.circular(16),
                  clipBehavior: Clip.antiAlias,
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      Padding(
                        padding: const EdgeInsets.fromLTRB(16, 12, 12, 10),
                        child: Row(
                          spacing: 10,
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
                                decoration: InputDecoration(
                                  isDense: true,
                                  border: InputBorder.none,
                                  hintText: '搜索命令、会话、工作区或历史内容…',
                                  hintMaxLines: 1,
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
                              ConstrainedBox(
                                constraints: BoxConstraints(
                                  maxWidth:
                                      (MediaQuery.sizeOf(context).width * .23)
                                          .clamp(54, 150),
                                ),
                                child: FlintButton(
                                  label: _scopeCurrentWorkspace
                                      ? ws.displayName
                                      : '全部',
                                  tooltip: _scopeCurrentWorkspace
                                      ? '当前仅搜索 ${ws.displayName}，点击切换为全部'
                                      : '当前搜索全部工作区，点击限定到 ${ws.displayName}',
                                  selected: _scopeCurrentWorkspace,
                                  height: FlintControl.toolbar,
                                  fontSize: 12.5,
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: 10,
                                  ),
                                  onPressed: _toggleScope,
                                ),
                              ),
                            FlintButton(
                              icon: FlintGlyph.close,
                              tooltip: '关闭 (Esc)',
                              height: FlintControl.toolbar,
                              iconSize: 14,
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
                        child: SingleChildScrollView(
                          controller: _scroll,
                          padding: const EdgeInsets.all(8),
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.stretch,
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              for (var i = 0; i < _results.length; i++) ...[
                                if (i == 0 ||
                                    _results[i - 1].cmd.group !=
                                        _results[i].cmd.group)
                                  heading(_results[i].cmd.group.label),
                                _row(i),
                              ],
                              if (_hits.isNotEmpty) ...[
                                heading('历史对话匹配（${_hits.length}）'),
                                for (var i = 0; i < _hits.length; i++)
                                  _row(_results.length + i),
                              ],
                              if (status != null)
                                Padding(
                                  padding: const EdgeInsets.all(12),
                                  child: Text(
                                    status,
                                    textAlign: TextAlign.center,
                                    style: FlintText.style(
                                      size: 13,
                                      color: p.muted,
                                    ),
                                  ),
                                ),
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
      onHover: (_) => onHover(),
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
    required this.match,
    required this.selected,
    required this.onHover,
    required this.onTap,
  });

  final QuickPaletteCommand cmd;
  final PaletteMatch match;
  final bool selected;
  final VoidCallback onHover;
  final VoidCallback onTap;

  Widget _label(FlintPalette p) {
    final normal = FlintText.style(
      size: 13.5,
      weight: FontWeight.w500,
      color: p.fg,
    );
    if (match.ranges.isEmpty) {
      return Text(
        cmd.label,
        style: normal,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
      );
    }
    final spans = <TextSpan>[];
    if (match.text != cmd.label) {
      spans.add(TextSpan(text: '${cmd.label}  '));
    }
    var offset = 0;
    for (final range in match.ranges) {
      spans.add(TextSpan(text: match.text.substring(offset, range.start)));
      spans.add(
        TextSpan(
          text: range.textInside(match.text),
          style: normal.copyWith(
            backgroundColor: p.active,
            fontWeight: FontWeight.w600,
          ),
        ),
      );
      offset = range.end;
    }
    spans.add(TextSpan(text: match.text.substring(offset)));
    return Text.rich(
      TextSpan(children: spans),
      style: normal,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
    );
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      onHover: (_) => onHover(),
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onTap,
        child: AnimatedContainer(
          duration: FlintMotion.fast,
          margin: const EdgeInsets.only(bottom: 4),
          height: FlintControl.regular,
          padding: const EdgeInsets.symmetric(horizontal: 10),
          decoration: BoxDecoration(
            color: selected ? p.popoverHover : p.hover.withValues(alpha: 0.0),
            borderRadius: BorderRadius.circular(9),
          ),
          child: Row(
            spacing: 10,
            children: [
              FlintIcon(cmd.icon, size: 14, color: p.muted),
              Expanded(child: _label(p)),
              if (cmd.shortcut.isNotEmpty)
                ConstrainedBox(
                  constraints: BoxConstraints(
                    maxWidth: (MediaQuery.sizeOf(context).width * .25).clamp(
                      50,
                      160,
                    ),
                  ),
                  child: Text(
                    cmd.shortcut,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: FlintText.style(
                      size: 12,
                      color: p.muted,
                      monospace: true,
                    ),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}
