import 'dart:async';

import 'package:flutter/foundation.dart' show ValueListenable, setEquals;
import 'package:flutter/physics.dart' show SpringSimulation;
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import 'context_menu.dart';
import 'line_delta.dart';
import 'primitives.dart';
import 'session_tags.dart';
import 'tokens.dart';
import 'updates.dart';

/// Clean, airy, borderless left navigation sidebar with workspace groups,
/// smooth `FlintAccordion` collapsing, interruptible gliding session selection
/// pill + left accent bar (matching Settings nav), per-session hover &
/// right-click action menu (rename, pin, archive, export, delete), collapsible
/// archived section, workspace unbind, search, and minimal Settings + Theme dock.
class FlintSidebar extends StatefulWidget {
  const FlintSidebar({
    super.key,
    required this.workspaces,
    required this.sessions,
    this.archivedSessions = const [],
    this.archivedExpanded = false,
    this.loadingArchived = false,
    this.hasMoreArchived = false,
    this.loadingMoreArchived = false,
    required this.selectedSessionId,
    required this.pendingSessionIds,
    this.runningSessionIds = const {},
    this.sessionDeltas = const {},
    this.processingSessionIds = const {},
    this.runningWorkspaceIds = const {},
    required this.searchController,
    required this.searchFocus,
    required this.hasMoreSessions,
    required this.loadingMore,
    required this.dark,
    required this.onNewSession,
    this.newSessionShortcut = 'Ctrl+N',
    this.settingsShortcut = 'Ctrl+,',
    this.onNewSessionForWorkspace,
    required this.onSelectSession,
    required this.onAddWorkspace,
    required this.onLoadMore,
    this.onToggleArchived,
    this.onLoadMoreArchived,
    this.onRenameSession,
    this.onRenameWorkspace,
    this.onPinSession,
    this.onArchiveSession,
    this.onEditSessionTags,
    this.onExportSession,
    this.onRequestDeleteSession,
    this.onRequestRemoveWorkspace,
    required this.onOpenSettings,
    this.updates,
    this.onOpenUpdates,
    required this.onToggleTheme,
    this.availableTags = const [],
    this.selectedTag,
    this.onTagSelected,
  });

  final List<Workspace> workspaces;
  final List<ChatSession> sessions;
  final List<ChatSession> archivedSessions;
  final bool archivedExpanded;
  final bool loadingArchived;
  final bool hasMoreArchived;
  final bool loadingMoreArchived;
  final String? selectedSessionId;
  final Set<String> pendingSessionIds;
  final Set<String> runningSessionIds;
  final Map<String, LineDelta> sessionDeltas;
  final Set<String> processingSessionIds;
  final Set<int> runningWorkspaceIds;
  final TextEditingController searchController;
  final FocusNode searchFocus;
  final bool hasMoreSessions;
  final bool loadingMore;
  final bool dark;
  final VoidCallback onNewSession;
  final String newSessionShortcut;
  final String settingsShortcut;
  final ValueChanged<Workspace>? onNewSessionForWorkspace;
  final ValueChanged<ChatSession> onSelectSession;
  final VoidCallback onAddWorkspace;
  final VoidCallback onLoadMore;
  final VoidCallback? onToggleArchived;
  final VoidCallback? onLoadMoreArchived;
  final Future<void> Function(ChatSession session, String title)?
  onRenameSession;
  final Future<void> Function(Workspace workspace, String? alias)?
  onRenameWorkspace;
  final void Function(ChatSession session, bool pinned)? onPinSession;
  final void Function(ChatSession session, bool archived)? onArchiveSession;
  final ValueChanged<ChatSession>? onEditSessionTags;
  final ValueChanged<ChatSession>? onExportSession;
  final ValueChanged<ChatSession>? onRequestDeleteSession;
  final ValueChanged<Workspace>? onRequestRemoveWorkspace;
  final VoidCallback onOpenSettings;
  final FlintUpdates? updates;
  final VoidCallback? onOpenUpdates;
  final VoidCallback onToggleTheme;
  final List<String> availableTags;
  final String? selectedTag;
  final ValueChanged<String?>? onTagSelected;

  @override
  FlintSidebarState createState() => FlintSidebarState();
}

enum _SessionFilter {
  all('全部'),
  running('运行中'),
  pending('待审批');

  const _SessionFilter(this.label);
  final String label;
}

Color _amber(BuildContext context) =>
    Theme.of(context).brightness == Brightness.dark
    ? const Color(0xFFF6BB64)
    : const Color(0xFF955100);

class FlintSidebarState extends State<FlintSidebar>
    with TickerProviderStateMixin {
  final Set<int?> _collapsed = {};
  final _listKey = GlobalKey();
  final Map<String, GlobalKey> _tileKeys = {};

  String? _renamingId;
  // The context menu lives in the root overlay, outside sidebar rebuilds.
  final _actionRevision = ValueNotifier(0);

  String? _sessionReason(String id, String action) {
    if (!mounted) return '会话已关闭';
    if (widget.runningSessionIds.contains(id)) return runningHint(action);
    if (widget.pendingSessionIds.contains(id)) return '请先处理待审批的请求，再$action';
    if (widget.processingSessionIds.contains(id)) return '会话正在处理中，完成后可$action';
    return null;
  }

  Future<void> _confirmDeleteSession(ChatSession target) async {
    if (_sessionReason(target.sessionId, '删除会话') != null) return;
    final ok = await showFlintConfirmDialog(
      context: context,
      title: '删除对话「${target.label}」？',
      message: '将永久删除此对话记录及关联快照，磁盘上的项目源码不会被修改或删除。',
      confirmLabel: '确认删除',
    );
    if (ok && mounted && _sessionReason(target.sessionId, '删除会话') == null) {
      widget.onRequestDeleteSession?.call(target);
    }
  }

  Future<void> _confirmRemoveWorkspace(Workspace target) async {
    final ok = await showFlintConfirmDialog(
      context: context,
      title: '解绑工作区「${target.displayName}」？',
      message: '仅从 Flint 侧边栏移除工作区与会话关联，磁盘上的项目目录和源码不会被删除。',
      confirmLabel: '确认解绑',
    );
    if (ok &&
        mounted &&
        !widget.runningWorkspaceIds.contains(target.workspaceId)) {
      widget.onRequestRemoveWorkspace?.call(target);
    }
  }

  Future<void> _editAlias(Workspace workspace) async {
    if (!mounted) return;
    final result = await showGeneralDialog<String>(
      context: context,
      barrierDismissible: true,
      barrierLabel: '取消',
      barrierColor: Colors.black.withValues(alpha: 0.3),
      transitionDuration: MediaQuery.disableAnimationsOf(context)
          ? Duration.zero
          : FlintMotion.fast,
      pageBuilder: (_, _, _) => _WorkspaceAliasDialog(workspace: workspace),
    );
    if (!mounted || result == null) return;
    final alias = result.isEmpty ? null : result;
    if (alias != workspace.alias) {
      await widget.onRenameWorkspace?.call(workspace, alias);
    }
  }

  final _renameCtrl = TextEditingController();
  final _renameFocus = FocusNode();
  String _committedQuery = '';

  late final AnimationController _pillY = AnimationController.unbounded(
    vsync: this,
    value: 0.0,
  );
  late final AnimationController _pillAlpha = AnimationController(
    vsync: this,
    value: 0.0,
    duration: FlintMotion.fast,
  );
  final ValueNotifier<bool> _pillMoving = ValueNotifier<bool>(false);
  int _pillFlight = 0;
  bool _hasPill = false;
  bool _pendingFollow = false;

  @override
  void initState() {
    super.initState();
    _readCommittedQuery();
    widget.searchController.addListener(_onSearchChanged);
    _scheduleMeasure(animate: false);
  }

  String _orderSignature(FlintSidebar w) {
    final buf = StringBuffer();
    for (final ws in w.workspaces) {
      buf.write('w:${ws.workspaceId},');
    }
    for (final s in w.sessions) {
      buf.write('${s.sessionId}@${s.workspaceId}:${s.pinned == true ? 1 : 0},');
    }
    if (w.archivedExpanded) {
      buf.write('|a:');
      for (final s in w.archivedSessions) {
        buf.write('${s.sessionId},');
      }
    }
    return buf.toString();
  }

  @override
  void didUpdateWidget(FlintSidebar oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!setEquals(oldWidget.runningSessionIds, widget.runningSessionIds) ||
        !setEquals(oldWidget.pendingSessionIds, widget.pendingSessionIds) ||
        !setEquals(oldWidget.runningWorkspaceIds, widget.runningWorkspaceIds) ||
        !setEquals(
          oldWidget.processingSessionIds,
          widget.processingSessionIds,
        )) {
      if (_filter != _SessionFilter.all) _scheduleMeasure(animate: false);
      if (widget.runningSessionIds.isEmpty &&
          widget.pendingSessionIds.isEmpty) {
        _filter = _SessionFilter.all;
      }
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) _actionRevision.value++;
      });
    }
    if (oldWidget.searchController != widget.searchController) {
      oldWidget.searchController.removeListener(_onSearchChanged);
      widget.searchController.addListener(_onSearchChanged);
      _committedQuery = '';
      _readCommittedQuery();
      _scheduleMeasure(animate: false);
    }
    final selectionChanged =
        oldWidget.selectedSessionId != widget.selectedSessionId;
    final orderChanged = _orderSignature(oldWidget) != _orderSignature(widget);
    final tagsChanged =
        oldWidget.selectedTag != widget.selectedTag ||
        (widget.selectedTag != null &&
            (oldWidget.sessions != widget.sessions ||
                oldWidget.archivedSessions != widget.archivedSessions)) ||
        oldWidget.availableTags.isEmpty != widget.availableTags.isEmpty;
    if (tagsChanged) {
      if (!_isSelectedSessionVisible()) _hidePill();
      _scheduleMeasure(animate: false);
    } else if (selectionChanged) {
      _scheduleMeasure(animate: true);
    } else if (orderChanged) {
      _scheduleMeasure(animate: _hasPill);
    } else if (oldWidget.archivedExpanded != widget.archivedExpanded) {
      _scheduleMeasure(animate: false);
    }
    if (oldWidget.archivedExpanded != widget.archivedExpanded &&
        !_isSelectedSessionVisible()) {
      _hidePill();
    }
  }

  @override
  void dispose() {
    widget.searchController.removeListener(_onSearchChanged);
    _renameCtrl.dispose();
    _actionRevision.dispose();
    _renameFocus.dispose();
    _pillY.dispose();
    _pillAlpha.dispose();
    _pillMoving.dispose();
    super.dispose();
  }

  void _readCommittedQuery() {
    final value = widget.searchController.value;
    if (!isComposingText(value)) {
      _committedQuery = value.text.trim().toLowerCase();
    }
  }

  void _onSearchChanged() {
    _readCommittedQuery();
    _scheduleMeasure(animate: false);
  }

  FocusNode? get renameFocus => _renamingId == null ? null : _renameFocus;

  void _startInlineRename(ChatSession session) {
    setState(() {
      _renamingId = session.sessionId;
      _renameCtrl.text = session.label;
      _renameCtrl.selection = TextSelection(
        baseOffset: 0,
        extentOffset: session.label.length,
      );
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && _renamingId == session.sessionId) {
        _renameFocus.requestFocus();
      }
    });
  }

  void _cancelInlineRename() {
    if (_renamingId == null) return;
    setState(() => _renamingId = null);
  }

  void _commitInlineRename(ChatSession session) {
    final next = _renameCtrl.text.trim();
    setState(() => _renamingId = null);
    if (next.isEmpty || next == session.label) return;
    widget.onRenameSession?.call(session, next);
  }

  _SessionFilter _filter = _SessionFilter.all;

  bool _matchesStatus(String id) => switch (_filter) {
    _SessionFilter.all => true,
    _SessionFilter.running =>
      widget.runningSessionIds.contains(id) &&
          !widget.pendingSessionIds.contains(id),
    _SessionFilter.pending => widget.pendingSessionIds.contains(id),
  };

  Widget _filters(FlintPalette p) {
    final pending = widget.pendingSessionIds.length;
    final running = widget.runningSessionIds
        .difference(widget.pendingSessionIds)
        .length;
    if (running + pending == 0) return const SizedBox.shrink();
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 10, 12, 0),
      child: Row(
        spacing: 3,
        children: [
          for (final filter in _SessionFilter.values)
            Expanded(
              flex: filter == _SessionFilter.all ? 2 : 3,
              child: _filterChip(filter, switch (filter) {
                _SessionFilter.all => 0,
                _SessionFilter.running => running,
                _SessionFilter.pending => pending,
              }, p),
            ),
        ],
      ),
    );
  }

  Widget _filterChip(_SessionFilter filter, int count, FlintPalette p) {
    final selected = filter == _filter;
    final color = filter == _SessionFilter.pending && count > 0
        ? _amber(context)
        : selected
        ? p.fg
        : p.muted;
    return Semantics(
      selected: selected,
      button: true,
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        child: GestureDetector(
          key: ValueKey('filter-${filter.name}'),
          behavior: HitTestBehavior.opaque,
          onTap: () {
            setState(() => _filter = filter);
            _scheduleMeasure(animate: false);
          },
          child: AnimatedContainer(
            duration: FlintMotion.resolve(context, FlintMotion.fast),
            height: 26,
            alignment: Alignment.center,
            padding: const EdgeInsets.symmetric(horizontal: 4),
            decoration: BoxDecoration(
              color: selected ? p.active : p.active.withValues(alpha: 0),
              borderRadius: BorderRadius.circular(14),
            ),
            child: FittedBox(
              fit: BoxFit.scaleDown,
              child: Text(
                count > 0 ? '${filter.label}  $count' : filter.label,
                style: FlintText.style(
                  size: 12,
                  weight: selected ? FontWeight.w600 : FontWeight.w500,
                  color: color,
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }

  bool get _hasFilters =>
      _filter != _SessionFilter.all ||
      _committedQuery.isNotEmpty ||
      widget.selectedTag != null;

  bool _matchesSession(ChatSession s) =>
      _matchesStatus(s.sessionId) &&
      (_committedQuery.isEmpty ||
          s.label.toLowerCase().contains(_committedQuery)) &&
      (widget.selectedTag == null ||
          matchingSessionTag(s.tags, widget.selectedTag) != null);

  // Use the same group order and search expansion as the rendered list.
  ({Map<int?, List<ChatSession>> groups, List<ChatSession> archived})
  get _catalog {
    final groups = <int?, List<ChatSession>>{
      for (final w in widget.workspaces) w.workspaceId: [],
      null: [],
    };
    for (final session in widget.sessions.where(_matchesSession)) {
      groups.putIfAbsent(session.workspaceId, () => []).add(session);
    }
    groups.removeWhere(
      (id, rows) => rows.isEmpty && (id == null || _hasFilters),
    );
    return (
      groups: groups,
      archived: widget.archivedSessions.where(_matchesSession).toList(),
    );
  }

  bool _expanded(int? id) => _hasFilters || !_collapsed.contains(id);

  bool get _archivesVisible =>
      widget.onToggleArchived != null &&
      widget.archivedExpanded &&
      !widget.loadingArchived;

  bool selectAdjacent({required bool forward}) {
    if (_renamingId != null) return false;
    final catalog = _catalog;
    final visible = [
      for (final group in catalog.groups.entries)
        if (_expanded(group.key)) ...group.value,
      if (_archivesVisible) ...catalog.archived,
    ];
    if (visible.isEmpty) return false;
    final current = visible.indexWhere(
      (s) => s.sessionId == widget.selectedSessionId,
    );
    final next = current < 0
        ? (forward ? 0 : visible.length - 1)
        : current + (forward ? 1 : -1);
    if (next < 0 || next >= visible.length) return true;
    final target = visible[next];
    widget.onSelectSession(target);
    final tile = _tileKeys[target.sessionId]?.currentContext;
    if (tile != null) {
      unawaited(
        Scrollable.ensureVisible(
          tile,
          duration: MediaQuery.disableAnimationsOf(context)
              ? Duration.zero
              : FlintMotion.fast,
          curve: FlintMotion.easeOut,
          alignmentPolicy: forward
              ? ScrollPositionAlignmentPolicy.keepVisibleAtEnd
              : ScrollPositionAlignmentPolicy.keepVisibleAtStart,
        ),
      );
    }
    return true;
  }

  bool _isSelectedSessionVisible() {
    final id = widget.selectedSessionId;
    if (id == null) return false;
    bool selected(ChatSession s) => s.sessionId == id && _matchesSession(s);
    return widget.sessions.any(
          (s) => selected(s) && _expanded(s.workspaceId),
        ) ||
        (_archivesVisible && widget.archivedSessions.any(selected));
  }

  void _hidePill() {
    _hasPill = false;
    if (MediaQuery.disableAnimationsOf(context)) {
      _pillAlpha.value = 0;
    } else {
      _pillAlpha.reverse();
    }
  }

  void _toggleGroup(int? workspaceId) {
    setState(() {
      if (_collapsed.contains(workspaceId)) {
        _collapsed.remove(workspaceId);
      } else {
        _collapsed.add(workspaceId);
      }
    });
    if (!_isSelectedSessionVisible()) {
      _hidePill();
    } else {
      _scheduleMeasure(animate: false);
    }
  }

  void _onAccordionTick() {
    if (_pendingFollow || !mounted || !_isSelectedSessionVisible()) return;
    _pendingFollow = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _pendingFollow = false;
      if (mounted) _syncGlidingPill(animate: false);
    });
  }

  void _scheduleMeasure({required bool animate}) {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _syncGlidingPill(animate: animate);
    });
  }

  void _syncGlidingPill({required bool animate}) {
    if (!_isSelectedSessionVisible()) {
      if (_hasPill || _pillAlpha.value > 0) {
        _hidePill();
      }
      return;
    }
    final id = widget.selectedSessionId;
    final hostBox = _listKey.currentContext?.findRenderObject() as RenderBox?;
    final tileBox = id == null
        ? null
        : _tileKeys[id]?.currentContext?.findRenderObject() as RenderBox?;

    if (hostBox == null ||
        tileBox == null ||
        !hostBox.attached ||
        !tileBox.attached ||
        tileBox.size.height < 8) {
      if (_hasPill || _pillAlpha.value > 0) {
        _hidePill();
      }
      return;
    }

    final dy = tileBox.localToGlobal(Offset.zero, ancestor: hostBox).dy;
    final reduced = MediaQuery.disableAnimationsOf(context);
    if (!_hasPill || reduced || !animate) {
      ++_pillFlight;
      _pillMoving.value = false;
      _hasPill = true;
      _pillY.value = dy;
      if (reduced) {
        _pillAlpha.value = 1.0;
      } else if (_pillAlpha.value < 1.0 &&
          _pillAlpha.status != AnimationStatus.forward) {
        _pillAlpha.forward();
      }
    } else if (_pillY.isAnimating || (_pillY.value - dy).abs() > 0.5) {
      final flight = ++_pillFlight;
      _pillMoving.value = true;
      _pillY
          .animateWith(
            SpringSimulation(
              FlintMotion.pillSpring,
              _pillY.value,
              dy,
              _pillY.velocity,
              snapToEnd: true,
            ),
          )
          .whenCompleteOrCancel(() {
            if (mounted && _pillFlight == flight) {
              _pillMoving.value = false;
            }
          });
      if (_pillAlpha.value < 1.0 &&
          _pillAlpha.status != AnimationStatus.forward) {
        _pillAlpha.forward();
      }
    }
  }

  List<FlintMenuAction> _sessionActions(
    ChatSession s, {
    required bool archived,
  }) {
    final items = <FlintMenuAction>[];
    if (!archived && widget.onRenameSession != null) {
      items.add(
        FlintMenuAction(
          label: '重命名',
          shortcut: const SingleActivator(LogicalKeyboardKey.f2),
          icon: FlintGlyph.edit,
          onTap: () => _startInlineRename(s),
        ),
      );
    }
    if (!archived && widget.onPinSession != null) {
      final pinned = s.pinned == true;
      items.add(
        FlintMenuAction(
          label: pinned ? '取消置顶' : '置顶会话',
          shortcut: const SingleActivator(LogicalKeyboardKey.keyP),
          icon: FlintGlyph.pin,
          onTap: () => widget.onPinSession!(s, !pinned),
        ),
      );
    }
    if (widget.onEditSessionTags != null) {
      items.add(
        FlintMenuAction(
          label: '编辑标签',
          shortcut: const SingleActivator(LogicalKeyboardKey.keyT),
          icon: FlintGlyph.edit,
          onTap: () => widget.onEditSessionTags!(s),
        ),
      );
    }
    if (widget.onArchiveSession != null) {
      items.add(
        FlintMenuAction(
          label: archived ? '恢复会话' : '归档会话',
          shortcut: const SingleActivator(LogicalKeyboardKey.keyA),
          icon: archived ? FlintGlyph.refresh : FlintGlyph.archive,
          onTap: () => widget.onArchiveSession!(s, !archived),
        ),
      );
    }
    if (widget.onExportSession != null) {
      items.add(
        FlintMenuAction(
          label: '导出会话',
          shortcut: const SingleActivator(LogicalKeyboardKey.keyE),
          icon: FlintGlyph.download,
          availability: (
            changes: _actionRevision,
            reason: () => _sessionReason(s.sessionId, '导出会话'),
          ),
          onTap: () => widget.onExportSession?.call(s),
        ),
      );
    }
    if (widget.onRequestDeleteSession != null) {
      items.add(
        FlintMenuAction(
          label: '删除会话',
          shortcut: const SingleActivator(LogicalKeyboardKey.delete),
          icon: FlintGlyph.trash,
          availability: (
            changes: _actionRevision,
            reason: () => _sessionReason(s.sessionId, '删除会话'),
          ),
          onTap: () => unawaited(_confirmDeleteSession(s)),
        ),
      );
    }
    return items;
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return ColoredBox(
      color: p.sidebar,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 10, 12, 10),
            child: Row(
              spacing: 8,
              children: [
                FlintIcon(FlintGlyph.logo, size: 20, color: p.fg),
                Expanded(
                  child: Text(
                    'Flint',
                    style: FlintText.style(
                      size: 17,
                      weight: FontWeight.w600,
                      color: p.fg,
                    ),
                  ),
                ),
                FlintButton(
                  icon: FlintGlyph.folder,
                  tooltip: '添加项目工作区',
                  onPressed: widget.onAddWorkspace,
                ),
              ],
            ),
          ),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 12),
            child: _NewSessionButton(
              onPressed: widget.onNewSession,
              shortcut: widget.newSessionShortcut,
            ),
          ),
          const SizedBox(height: 10),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 12),
            child: FlintField(
              controller: widget.searchController,
              focusNode: widget.searchFocus,
              hint: '搜索会话',
              prefix: FlintGlyph.search,
              clearable: true,
              onRail: true,
            ),
          ),
          _filters(p),
          if (widget.availableTags.isNotEmpty)
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
              child: Align(
                alignment: Alignment.centerLeft,
                child: FlintSessionTagFilter(
                  tags: widget.availableTags,
                  selected: widget.selectedTag,
                  onSelected: widget.onTagSelected,
                ),
              ),
            ),
          const SizedBox(height: 12),
          Expanded(
            child: ValueListenableBuilder<TextEditingValue>(
              valueListenable: widget.searchController,
              builder: (context, value, _) => _buildGroups(p),
            ),
          ),
          if (widget.updates case final updates?)
            ListenableBuilder(
              listenable: updates,
              builder: (context, _) {
                final hint = updates.hint;
                if (hint == null) return const SizedBox.shrink();
                return Padding(
                  padding: const EdgeInsets.fromLTRB(12, 6, 12, 0),
                  child: FlintButton(
                    icon: switch (updates.state?.phase) {
                      UpdatePhase.ready => FlintGlyph.refresh,
                      UpdatePhase.verifying => FlintGlyph.shield,
                      _ => FlintGlyph.download,
                    },
                    label: hint,
                    tooltip: '查看应用更新',
                    tonal: true,
                    expand: true,
                    alignment: Alignment.centerLeft,
                    onPressed: widget.onOpenUpdates,
                  ),
                );
              },
            ),
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 10, 12, 12),
            child: Row(
              spacing: 8,
              children: [
                Expanded(
                  child: FlintButton(
                    icon: FlintGlyph.settings,
                    label: '设置',
                    tooltip: '设置 (${widget.settingsShortcut})',
                    expand: true,
                    alignment: Alignment.centerLeft,
                    onPressed: widget.onOpenSettings,
                  ),
                ),
                FlintButton(
                  icon: widget.dark ? FlintGlyph.sun : FlintGlyph.moon,
                  tooltip: widget.dark ? '切换到亮色主题' : '切换到暗色主题',
                  onPressed: widget.onToggleTheme,
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildGroups(FlintPalette p) {
    final (:groups, :archived) = _catalog;
    final emptyLabel = _hasFilters ? '没有匹配的会话' : '暂无会话';
    final wsMap = {for (final w in widget.workspaces) w.workspaceId: w};

    final showArchivedSection =
        widget.onToggleArchived != null &&
        (_filter == _SessionFilter.all || archived.isNotEmpty);
    if (groups.isEmpty && !showArchivedSection) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 20),
          child: Text(
            emptyLabel,
            style: FlintText.style(size: 13, color: p.muted),
          ),
        ),
      );
    }

    return SingleChildScrollView(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
      child: Stack(
        key: _listKey,
        children: [
          Positioned(
            left: 0,
            right: 0,
            top: 0,
            height: 38,
            child: IgnorePointer(
              child: AnimatedBuilder(
                animation: _pillY,
                child: FadeTransition(
                  key: const ValueKey('sidebar-active-pill'),
                  opacity: _pillAlpha,
                  child: RepaintBoundary(
                    child: DecoratedBox(
                      decoration: BoxDecoration(
                        color: p.accentSurface,
                        borderRadius: BorderRadius.circular(9),
                      ),
                      child: Align(
                        alignment: Alignment.centerLeft,
                        child: Container(
                          width: 2,
                          height: 14,
                          margin: const EdgeInsets.only(left: 5),
                          decoration: BoxDecoration(
                            color: p.accent,
                            borderRadius: BorderRadius.circular(2),
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
                builder: (context, child) => Transform.translate(
                  offset: Offset(0, snapToPixel(context, _pillY.value)),
                  child: child,
                ),
              ),
            ),
          ),
          Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (groups.isEmpty)
                Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 12,
                    vertical: 24,
                  ),
                  child: Text(
                    emptyLabel,
                    textAlign: TextAlign.center,
                    style: FlintText.style(size: 13, color: p.muted),
                  ),
                ),
              for (final wsId in groups.keys)
                _WorkspaceGroup(
                  key: ValueKey('ws-group-${wsId ?? 'free'}'),
                  title: wsId == null
                      ? '自由对话'
                      : (wsMap[wsId]?.displayName ?? '工作区 #$wsId'),
                  workspace: wsId == null ? null : wsMap[wsId],
                  expanded: _expanded(wsId),
                  onToggle: () => _toggleGroup(wsId),
                  onAccordionTick: _onAccordionTick,
                  onNewSession: widget.onNewSessionForWorkspace,
                  onRenameWorkspace: widget.onRenameWorkspace == null
                      ? null
                      : _editAlias,
                  onClearAlias: widget.onRenameWorkspace == null
                      ? null
                      : (ws) => widget.onRenameWorkspace!(ws, null),
                  onRequestRemoveWorkspace:
                      widget.onRequestRemoveWorkspace == null
                      ? null
                      : (ws) => unawaited(_confirmRemoveWorkspace(ws)),
                  removeAvailability: (
                    changes: _actionRevision,
                    reason: () =>
                        mounted && widget.runningWorkspaceIds.contains(wsId)
                        ? '此工作区有任务正在执行，停止或等待任务完成后可解绑'
                        : null,
                  ),
                  sessions: groups[wsId]!,
                  selectedSessionId: widget.selectedSessionId,
                  pillMoving: _pillMoving,
                  pendingSessionIds: widget.pendingSessionIds,
                  runningSessionIds: widget.runningSessionIds,
                  sessionDeltas: widget.sessionDeltas,
                  renamingId: _renamingId,
                  renameController: _renameCtrl,
                  renameFocus: _renameFocus,
                  tileKeyFor: (id) => _tileKeys.putIfAbsent(id, GlobalKey.new),
                  onSelectSession: widget.onSelectSession,
                  onQuickArchive: widget.onArchiveSession == null
                      ? null
                      : (s) => widget.onArchiveSession!(s, true),
                  onCommitRename: _commitInlineRename,
                  onCancelRename: _cancelInlineRename,
                  actionsFor: (s) => _sessionActions(s, archived: false),
                ),
              if (widget.hasMoreSessions)
                Padding(
                  padding: const EdgeInsets.fromLTRB(4, 4, 4, 8),
                  child: Center(
                    child: FlintButton(
                      label: widget.loadingMore ? '加载中…' : '加载更早会话',
                      onPressed: widget.loadingMore ? null : widget.onLoadMore,
                    ),
                  ),
                ),
              if (showArchivedSection)
                _ArchivedGroup(
                  expanded: widget.archivedExpanded,
                  loading: widget.loadingArchived,
                  hasMore: widget.hasMoreArchived,
                  loadingMore: widget.loadingMoreArchived,
                  sessions: archived,
                  selectedSessionId: widget.selectedSessionId,
                  pillMoving: _pillMoving,
                  pendingSessionIds: widget.pendingSessionIds,
                  runningSessionIds: widget.runningSessionIds,
                  sessionDeltas: widget.sessionDeltas,
                  tileKeyFor: (id) => _tileKeys.putIfAbsent(id, GlobalKey.new),
                  onToggle: widget.onToggleArchived!,
                  onAccordionTick: _onAccordionTick,
                  onSelectSession: widget.onSelectSession,
                  onQuickRestore: widget.onArchiveSession == null
                      ? null
                      : (s) => widget.onArchiveSession!(s, false),
                  onLoadMore: widget.onLoadMoreArchived,
                  actionsFor: (s) => _sessionActions(s, archived: true),
                ),
            ],
          ),
        ],
      ),
    );
  }
}

class _WorkspaceAliasDialog extends StatefulWidget {
  const _WorkspaceAliasDialog({required this.workspace});

  final Workspace workspace;

  @override
  State<_WorkspaceAliasDialog> createState() => _WorkspaceAliasDialogState();
}

class _WorkspaceAliasDialogState extends State<_WorkspaceAliasDialog> {
  late String _value = widget.workspace.alias ?? '';

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final style = FlintText.style(size: 14, height: 1.25, color: p.fg);
    final length = _value.trim().runes.length;
    final valid =
        length <= 64 && !RegExp(r'[\x00-\x1f\x7f-\x9f]').hasMatch(_value);
    void save() {
      if (valid) Navigator.of(context).pop(_value.trim());
    }

    return Center(
      child: Material(
        color: p.popover,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(14),
          side: BorderSide(color: p.divider),
        ),
        child: SizedBox(
          width: 380,
          child: Padding(
            padding: const EdgeInsets.all(20),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 12,
              children: [
                Text(
                  '工作区别名',
                  style: FlintText.style(
                    size: 16,
                    weight: FontWeight.w600,
                    color: p.fg,
                  ),
                ),
                SizedBox(
                  height: FlintButtonSize.standard.height,
                  child: FlintFieldFrame(
                    color: p.surface,
                    focused: true,
                    child: Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 12),
                      child: Center(
                        child: TextFormField(
                          key: const ValueKey('workspace-alias'),
                          selectionControls: desktopTextSelectionHandleControls,
                          autofocus: true,
                          initialValue: _value,
                          onChanged: (text) => setState(() => _value = text),
                          onFieldSubmitted: (_) => save(),
                          style: style,
                          decoration: InputDecoration.collapsed(
                            hintText: widget.workspace.name,
                            hintStyle: style.copyWith(color: p.muted),
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
                Text(
                  valid ? '留空恢复目录名，磁盘目录保持原名。' : '最多 64 个字符，不能包含控制字符。',
                  style: FlintText.style(size: 13, color: p.muted),
                ),
                Row(
                  mainAxisAlignment: MainAxisAlignment.end,
                  spacing: 8,
                  children: [
                    FlintButton(
                      label: '取消',
                      onPressed: () => Navigator.of(context).pop(),
                    ),
                    FlintButton(
                      label: '保存',
                      primary: true,
                      onPressed: valid ? save : null,
                    ),
                  ],
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _NewSessionButton extends StatelessWidget {
  const _NewSessionButton({required this.onPressed, required this.shortcut});
  final String shortcut;
  final VoidCallback onPressed;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final button = SizedBox(
      height: FlintButtonSize.standard.height,
      child: TextButton(
        onPressed: onPressed,
        style: ButtonStyle(
          animationDuration: FlintMotion.resolve(context, FlintMotion.press),
          padding: const WidgetStatePropertyAll(
            EdgeInsets.symmetric(horizontal: 14),
          ),
          shape: WidgetStatePropertyAll(
            RoundedRectangleBorder(
              borderRadius: BorderRadius.circular(FlintButtonSize.radius),
            ),
          ),
          overlayColor: const WidgetStatePropertyAll(Colors.transparent),
          backgroundColor: WidgetStateProperty.resolveWith((states) {
            if (states.contains(WidgetState.pressed)) return p.pressed;
            if (states.contains(WidgetState.hovered)) return p.hover;
            return Theme.of(context).brightness == Brightness.dark
                ? p.elevated
                : p.popover;
          }),
          side: const WidgetStatePropertyAll(BorderSide.none),
        ),
        child: Row(
          spacing: 8,
          children: [
            FlintIcon(FlintGlyph.plus, color: p.fg),
            Expanded(
              flex: 3,
              child: Text(
                '新建会话',
                style: FlintText.style(
                  size: 14,
                  weight: FontWeight.w600,
                  color: p.fg,
                ),
              ),
            ),
            Flexible(
              flex: 2,
              child: Text(
                shortcut,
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
    );
    return FlintFocusRing(radius: 10, child: button);
  }
}

/// One tab stop per row. Menus are also reachable without hovering.
class _SidebarAction extends StatelessWidget {
  const _SidebarAction({
    required this.onTap,
    required this.child,
    this.onMenu,
    this.expanded,
    this.selected,
  });

  final VoidCallback onTap;
  final Widget child;
  final ValueChanged<Offset>? onMenu;
  final bool? expanded;
  final bool? selected;

  KeyEventResult _onKey(FocusNode node, KeyEvent event) {
    if (event is! KeyDownEvent) return KeyEventResult.ignored;
    if (FlintMenuFocus.blocksKey(node.context!, event)) {
      return KeyEventResult.handled;
    }
    final keyboard = HardwareKeyboard.instance;
    bool matches(LogicalKeyboardKey key) =>
        SingleActivator(key).accepts(event, keyboard);
    if (matches(LogicalKeyboardKey.enter) ||
        matches(LogicalKeyboardKey.numpadEnter) ||
        matches(LogicalKeyboardKey.space) ||
        expanded == true && matches(LogicalKeyboardKey.arrowLeft) ||
        expanded == false && matches(LogicalKeyboardKey.arrowRight)) {
      onTap();
      return KeyEventResult.handled;
    }
    if (onMenu != null &&
        (matches(LogicalKeyboardKey.contextMenu) ||
            const SingleActivator(
              LogicalKeyboardKey.f10,
              shift: true,
            ).accepts(event, keyboard))) {
      final box = node.context!.findRenderObject()! as RenderBox;
      onMenu!(box.localToGlobal(Offset(12, box.size.height)));
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  @override
  Widget build(BuildContext context) => Semantics(
    button: true,
    selected: selected,
    expanded: expanded,
    hint: onMenu == null ? null : '按 Shift+F10 打开操作菜单',
    child: FlintFocusRing(
      radius: expanded == null ? 9 : 7,
      child: Focus(
        onKeyEvent: _onKey,
        child: Builder(
          builder: (context) => GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: () {
              Focus.of(context).requestFocus();
              onTap();
            },
            onSecondaryTapUp: onMenu == null
                ? null
                : (d) {
                    Focus.of(context).requestFocus();
                    onMenu!(d.globalPosition);
                  },
            child: child,
          ),
        ),
      ),
    ),
  );
}

class _WorkspaceGroup extends StatefulWidget {
  const _WorkspaceGroup({
    super.key,
    required this.title,
    required this.workspace,
    required this.expanded,
    required this.onToggle,
    required this.onAccordionTick,
    this.onNewSession,
    required this.onRenameWorkspace,
    required this.onClearAlias,
    required this.onRequestRemoveWorkspace,
    required this.removeAvailability,
    required this.sessions,
    required this.selectedSessionId,
    required this.pillMoving,
    required this.pendingSessionIds,
    required this.runningSessionIds,
    required this.sessionDeltas,
    required this.renamingId,
    required this.renameController,
    required this.renameFocus,
    required this.tileKeyFor,
    required this.onSelectSession,
    required this.onQuickArchive,
    required this.onCommitRename,
    required this.onCancelRename,
    required this.actionsFor,
  });

  final String title;
  final Workspace? workspace;
  final bool expanded;
  final VoidCallback onToggle;
  final VoidCallback onAccordionTick;
  final ValueChanged<Workspace>? onNewSession;
  final ValueChanged<Workspace>? onRenameWorkspace;
  final ValueChanged<Workspace>? onClearAlias;
  final ValueChanged<Workspace>? onRequestRemoveWorkspace;
  final FlintActionAvailability removeAvailability;
  final List<ChatSession> sessions;
  final String? selectedSessionId;
  final ValueListenable<bool> pillMoving;
  final Set<String> pendingSessionIds;
  final Set<String> runningSessionIds;
  final Map<String, LineDelta> sessionDeltas;
  final String? renamingId;
  final TextEditingController renameController;
  final FocusNode renameFocus;
  final GlobalKey Function(String sessionId) tileKeyFor;
  final ValueChanged<ChatSession> onSelectSession;
  final ValueChanged<ChatSession>? onQuickArchive;
  final ValueChanged<ChatSession> onCommitRename;
  final VoidCallback onCancelRename;
  final List<FlintMenuAction> Function(ChatSession session) actionsFor;

  @override
  State<_WorkspaceGroup> createState() => _WorkspaceGroupState();
}

class _WorkspaceGroupState extends State<_WorkspaceGroup> {
  bool _hovered = false;

  void _openWorkspaceMenu(Offset anchor) {
    final ws = widget.workspace;
    final onRemove = widget.onRequestRemoveWorkspace;
    if (ws == null) return;
    showFlintActionMenu(
      context: context,
      anchor: anchor,
      items: [
        if (widget.onNewSession case final create?)
          FlintMenuAction(
            label: '在此项目新建对话',
            shortcut: const SingleActivator(LogicalKeyboardKey.keyN),
            icon: FlintGlyph.plus,
            onTap: () => create(ws),
          ),
        if (widget.onRenameWorkspace case final edit?)
          FlintMenuAction(
            label: '设置工作区别名',
            shortcut: const SingleActivator(LogicalKeyboardKey.f2),
            icon: FlintGlyph.edit,
            onTap: () => edit(ws),
          ),
        if (ws.alias != null && widget.onClearAlias != null)
          FlintMenuAction(
            label: '清空别名',
            shortcut: const SingleActivator(LogicalKeyboardKey.backspace),
            icon: FlintGlyph.close,
            onTap: () => widget.onClearAlias!(ws),
          ),
        if (onRemove != null)
          FlintMenuAction(
            label: '解绑工作区',
            shortcut: const SingleActivator(LogicalKeyboardKey.delete),
            availability: widget.removeAvailability,
            icon: FlintGlyph.trash,
            onTap: () => onRemove(ws),
          ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final canCreate = widget.workspace != null && widget.onNewSession != null;
    final hasMenu =
        widget.workspace != null &&
        (widget.onRenameWorkspace != null ||
            widget.onRequestRemoveWorkspace != null);
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          MouseRegion(
            cursor: SystemMouseCursors.click,
            onEnter: (_) => setState(() => _hovered = true),
            onExit: (_) => setState(() => _hovered = false),
            child: _SidebarAction(
              expanded: widget.expanded,
              onTap: widget.onToggle,
              onMenu: hasMenu || canCreate ? _openWorkspaceMenu : null,
              child: Container(
                height: FlintButtonSize.standard.height,
                clipBehavior: Clip.antiAlias,
                decoration: BoxDecoration(
                  color: _hovered ? p.hover : null,
                  borderRadius: BorderRadius.circular(7),
                ),
                child: Stack(
                  fit: StackFit.expand,
                  children: [
                    Padding(
                      padding: EdgeInsets.only(
                        left: 6,
                        right: _hovered
                            ? _actionInset(
                                (canCreate ? 1 : 0) + (hasMenu ? 1 : 0),
                              )
                            : 8,
                      ),
                      child: Row(
                        spacing: 6,
                        children: [
                          AnimatedRotation(
                            turns: widget.expanded ? 0.25 : 0.0,
                            duration: FlintMotion.resolve(
                              context,
                              FlintMotion.fast,
                            ),
                            curve: FlintMotion.easeOut,
                            child: FlintIcon(
                              FlintGlyph.chevronRight,
                              size: 12,
                              color: _hovered ? p.fg : p.muted,
                            ),
                          ),
                          if (widget.workspace != null)
                            FlintIcon(
                              FlintGlyph.folder,
                              size: 14,
                              color: _hovered ? p.fg : p.muted,
                            ),
                          Expanded(
                            child: Text(
                              widget.title,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: FlintText.style(
                                size: 13,
                                weight: FontWeight.w600,
                                color: _hovered ? p.fg : p.muted,
                              ),
                            ),
                          ),
                          if (!widget.expanded &&
                              widget.sessions.isNotEmpty &&
                              !_hovered)
                            Padding(
                              padding: const EdgeInsets.only(right: 4),
                              child: Text(
                                '${widget.sessions.length}',
                                style: FlintText.style(
                                  size: 11,
                                  color: p.muted,
                                ),
                              ),
                            ),
                        ],
                      ),
                    ),
                    // Full-height clipped overlay keeps workspace title 100% wide at rest.
                    if (canCreate || hasMenu)
                      Positioned(
                        right: 0,
                        top: 0,
                        bottom: 0,
                        child: IgnorePointer(
                          ignoring: !_hovered,
                          child: AnimatedOpacity(
                            opacity: _hovered ? 1.0 : 0.0,
                            duration: FlintMotion.resolve(
                              context,
                              FlintMotion.fast,
                            ),
                            child: ColoredBox(
                              color: p.hover,
                              child: Padding(
                                padding: const EdgeInsets.only(right: 6),
                                child: Row(
                                  mainAxisSize: MainAxisSize.min,
                                  crossAxisAlignment: CrossAxisAlignment.center,
                                  spacing: FlintButtonSize.toolbarGap,
                                  children: [
                                    if (canCreate)
                                      _MiniIconAction(
                                        key: ValueKey(
                                          'ws-new-session-${widget.workspace!.workspaceId}',
                                        ),
                                        glyph: FlintGlyph.plus,
                                        tooltip: '在此项目新建对话',
                                        onTap: () => widget.onNewSession!(
                                          widget.workspace!,
                                        ),
                                      ),
                                    if (hasMenu)
                                      _MiniMenuTrigger(
                                        tooltip: '工作区操作',
                                        onOpen: _openWorkspaceMenu,
                                      ),
                                  ],
                                ),
                              ),
                            ),
                          ),
                        ),
                      ),
                  ],
                ),
              ),
            ),
          ),
          FlintAccordion(
            expanded: widget.expanded,
            onTick: widget.onAccordionTick,
            child: Padding(
              padding: const EdgeInsets.only(top: 5),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 3,
                children: [
                  if (widget.sessions.isEmpty)
                    Padding(
                      padding: const EdgeInsets.fromLTRB(26, 4, 8, 6),
                      child: Text(
                        '暂无会话',
                        style: FlintText.style(size: 12, color: p.muted),
                      ),
                    )
                  else
                    for (final s in widget.sessions)
                      _SessionTile(
                        key: widget.tileKeyFor(s.sessionId),
                        session: s,
                        selected: s.sessionId == widget.selectedSessionId,
                        pillMoving: widget.pillMoving,
                        pending: widget.pendingSessionIds.contains(s.sessionId),
                        running: widget.runningSessionIds.contains(s.sessionId),
                        delta: widget.sessionDeltas[s.sessionId],
                        editing: widget.renamingId == s.sessionId,
                        archived: false,
                        renameController: widget.renameController,
                        renameFocus: widget.renameFocus,
                        onTap: () => widget.onSelectSession(s),
                        onQuickArchiveOrRestore: widget.onQuickArchive == null
                            ? null
                            : () => widget.onQuickArchive!(s),
                        onCommitRename: () => widget.onCommitRename(s),
                        onCancelRename: widget.onCancelRename,
                        actions: widget.actionsFor(s),
                      ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _ArchivedGroup extends StatefulWidget {
  const _ArchivedGroup({
    required this.expanded,
    required this.loading,
    required this.hasMore,
    required this.loadingMore,
    required this.sessions,
    required this.selectedSessionId,
    required this.pillMoving,
    required this.pendingSessionIds,
    required this.runningSessionIds,
    required this.sessionDeltas,
    required this.tileKeyFor,
    required this.onToggle,
    required this.onAccordionTick,
    required this.onSelectSession,
    required this.onQuickRestore,
    required this.onLoadMore,
    required this.actionsFor,
  });

  final bool expanded;
  final bool loading;
  final bool hasMore;
  final bool loadingMore;
  final List<ChatSession> sessions;
  final String? selectedSessionId;
  final ValueListenable<bool> pillMoving;
  final Set<String> pendingSessionIds;
  final Set<String> runningSessionIds;
  final Map<String, LineDelta> sessionDeltas;
  final GlobalKey Function(String sessionId) tileKeyFor;
  final VoidCallback onToggle;
  final VoidCallback onAccordionTick;
  final ValueChanged<ChatSession> onSelectSession;
  final ValueChanged<ChatSession>? onQuickRestore;
  final VoidCallback? onLoadMore;
  final List<FlintMenuAction> Function(ChatSession session) actionsFor;

  @override
  State<_ArchivedGroup> createState() => _ArchivedGroupState();
}

class _ArchivedGroupState extends State<_ArchivedGroup> {
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Padding(
      padding: const EdgeInsets.only(top: 6, bottom: 6),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          MouseRegion(
            cursor: SystemMouseCursors.click,
            onEnter: (_) => setState(() => _hovered = true),
            onExit: (_) => setState(() => _hovered = false),
            child: _SidebarAction(
              expanded: widget.expanded,
              onTap: widget.onToggle,
              child: Container(
                height: FlintButtonSize.standard.height,
                padding: const EdgeInsets.symmetric(horizontal: 6),
                decoration: BoxDecoration(
                  color: _hovered ? p.hover : null,
                  borderRadius: BorderRadius.circular(7),
                ),
                child: Row(
                  spacing: 6,
                  children: [
                    AnimatedRotation(
                      turns: widget.expanded ? 0.25 : 0.0,
                      duration: FlintMotion.resolve(context, FlintMotion.fast),
                      curve: FlintMotion.easeOut,
                      child: FlintIcon(
                        FlintGlyph.chevronRight,
                        size: 12,
                        color: _hovered ? p.fg : p.muted,
                      ),
                    ),
                    FlintIcon(
                      FlintGlyph.archive,
                      size: 14,
                      color: _hovered ? p.fg : p.muted,
                    ),
                    Expanded(
                      child: Text(
                        '已归档',
                        style: FlintText.style(
                          size: 13,
                          weight: FontWeight.w600,
                          color: _hovered ? p.fg : p.muted,
                        ),
                      ),
                    ),
                    if (widget.sessions.isNotEmpty)
                      Text(
                        '${widget.sessions.length}',
                        style: FlintText.style(size: 11, color: p.muted),
                      ),
                  ],
                ),
              ),
            ),
          ),
          FlintAccordion(
            expanded: widget.expanded,
            onTick: widget.onAccordionTick,
            child: Padding(
              padding: const EdgeInsets.only(top: 5),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 3,
                children: [
                  if (widget.loading)
                    Padding(
                      padding: const EdgeInsets.fromLTRB(26, 6, 8, 6),
                      child: Text(
                        '加载中…',
                        style: FlintText.style(size: 12, color: p.muted),
                      ),
                    )
                  else if (widget.sessions.isEmpty)
                    Padding(
                      padding: const EdgeInsets.fromLTRB(26, 6, 8, 6),
                      child: Text(
                        '暂无已归档会话',
                        style: FlintText.style(size: 12, color: p.muted),
                      ),
                    )
                  else ...[
                    for (final s in widget.sessions)
                      _SessionTile(
                        key: widget.tileKeyFor(s.sessionId),
                        session: s,
                        selected: s.sessionId == widget.selectedSessionId,
                        pillMoving: widget.pillMoving,
                        pending: widget.pendingSessionIds.contains(s.sessionId),
                        running: widget.runningSessionIds.contains(s.sessionId),
                        delta: widget.sessionDeltas[s.sessionId],
                        editing: false,
                        archived: true,
                        onTap: () => widget.onSelectSession(s),
                        onQuickArchiveOrRestore: widget.onQuickRestore == null
                            ? null
                            : () => widget.onQuickRestore!(s),
                        actions: widget.actionsFor(s),
                      ),
                    if (widget.hasMore && widget.onLoadMore != null)
                      Padding(
                        padding: const EdgeInsets.fromLTRB(4, 4, 4, 4),
                        child: Center(
                          child: FlintButton(
                            label: widget.loadingMore ? '加载中…' : '加载更多已归档',
                            onPressed: widget.loadingMore
                                ? null
                                : widget.onLoadMore,
                          ),
                        ),
                      ),
                  ],
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _SessionTile extends StatefulWidget {
  const _SessionTile({
    super.key,
    required this.session,
    required this.selected,
    required this.pillMoving,
    required this.pending,
    required this.running,
    required this.delta,
    required this.editing,
    required this.archived,
    this.renameController,
    this.renameFocus,
    required this.onTap,
    this.onQuickArchiveOrRestore,
    this.onCommitRename,
    this.onCancelRename,
    this.actions = const [],
  });

  final ChatSession session;
  final bool selected;
  final ValueListenable<bool> pillMoving;
  final bool pending;
  final bool running;
  final LineDelta? delta;
  final bool editing;
  final bool archived;
  final TextEditingController? renameController;
  final FocusNode? renameFocus;
  final VoidCallback onTap;
  final VoidCallback? onQuickArchiveOrRestore;
  final VoidCallback? onCommitRename;
  final VoidCallback? onCancelRename;
  final List<FlintMenuAction> actions;

  @override
  State<_SessionTile> createState() => _SessionTileState();
}

class _SessionTileState extends State<_SessionTile> {
  bool _hovered = false;

  void _openMenu(Offset anchor) {
    if (widget.actions.isEmpty) return;
    showFlintActionMenu(
      context: context,
      anchor: anchor,
      items: widget.actions,
    );
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    if (widget.editing &&
        widget.renameController != null &&
        widget.renameFocus != null) {
      void finishRename(VoidCallback? finish) {
        finish?.call();
        FlintMenuFocus.of(context)?.resolve()?.requestFocus();
      }

      return Container(
        height: 38,
        padding: const EdgeInsets.only(left: 16, right: 8),
        alignment: Alignment.centerLeft,
        decoration: BoxDecoration(
          color: p.elevated,
          borderRadius: BorderRadius.circular(9),
        ),
        child: Focus(
          onKeyEvent: (_, event) {
            if (isComposingText(widget.renameController!.value)) {
              return KeyEventResult.skipRemainingHandlers;
            }
            if (event is KeyDownEvent &&
                event.logicalKey == LogicalKeyboardKey.escape) {
              finishRename(widget.onCancelRename);
              return KeyEventResult.handled;
            }
            return KeyEventResult.ignored;
          },
          child: FlintFieldFrame(
            radius: 9,
            focused: true,
            child: TextField(
              selectionControls: desktopTextSelectionHandleControls,
              controller: widget.renameController,
              focusNode: widget.renameFocus,
              style: FlintText.style(
                size: 14,
                weight: FontWeight.w500,
                color: p.fg,
              ),
              cursorColor: p.accent,
              decoration: const InputDecoration(
                isDense: true,
                border: InputBorder.none,
                contentPadding: EdgeInsets.symmetric(vertical: 6),
              ),
              onSubmitted: (_) => finishRename(widget.onCommitRename),
              onTapOutside: (_) => finishRename(widget.onCommitRename),
            ),
          ),
        ),
      );
    }

    final hasActions = widget.actions.isNotEmpty;
    final overlayBg = widget.selected ? p.accentSurface : p.hover;
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: _SidebarAction(
        selected: widget.selected,
        onTap: widget.onTap,
        onMenu: hasActions ? _openMenu : null,
        child: ClipRRect(
          borderRadius: BorderRadius.circular(9),
          child: AnimatedContainer(
            duration: FlintMotion.resolve(context, FlintMotion.hover),
            curve: FlintMotion.easeOut,
            height: 38,
            decoration: BoxDecoration(
              color: !widget.selected && _hovered
                  ? p.hover
                  : p.hover.withValues(alpha: 0),
              borderRadius: BorderRadius.circular(9),
            ),
            child: Stack(
              fit: StackFit.expand,
              children: [
                Padding(
                  padding: EdgeInsets.only(
                    left: 16,
                    right: _hovered && hasActions
                        ? _actionInset(
                            widget.onQuickArchiveOrRestore == null ? 1 : 2,
                          )
                        : 8,
                  ),
                  child: Row(
                    children: [
                      if (widget.session.pinned == true)
                        Padding(
                          padding: const EdgeInsets.only(right: 6),
                          child: FlintIcon(
                            FlintGlyph.pin,
                            size: 12,
                            color: p.muted,
                          ),
                        ),
                      Expanded(
                        child: Row(
                          spacing: 5,
                          children: [
                            Flexible(
                              flex: 3,
                              child: Text(
                                widget.session.label,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: FlintText.style(
                                  size: 14,
                                  weight: widget.selected
                                      ? FontWeight.w600
                                      : FontWeight.w500,
                                  color: widget.selected
                                      ? p.accent
                                      : _hovered
                                      ? p.fg
                                      : p.muted,
                                ),
                              ),
                            ),
                            if (widget.session.tags case final tags?
                                when tags.isNotEmpty)
                              Flexible(
                                child: Tooltip(
                                  message: tags.join(' · '),
                                  child: Text(
                                    '#${tags.first}',
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: FlintText.style(
                                      size: 12,
                                      color: p.muted,
                                    ),
                                  ),
                                ),
                              ),
                          ],
                        ),
                      ),
                      if (widget.delta case final delta?
                          when !(_hovered && hasActions))
                        Padding(
                          padding: const EdgeInsets.only(left: 4),
                          child: Tooltip(
                            message:
                                '最近 20 轮记录的变更  +${delta.added} -${delta.removed}',
                            child: ConstrainedBox(
                              constraints: BoxConstraints(
                                maxWidth: widget.pending ? 56 : 76,
                              ),
                              child: LineDeltaLabel(delta, compact: true),
                            ),
                          ),
                        ),
                      if (widget.pending)
                        Container(
                          margin: const EdgeInsets.only(left: 6),
                          padding: const EdgeInsets.symmetric(
                            horizontal: 6,
                            vertical: 2,
                          ),
                          decoration: BoxDecoration(
                            color: p.elevated,
                            borderRadius: BorderRadius.circular(6),
                          ),
                          child: Text(
                            '待审批',
                            style: FlintText.style(
                              size: 11,
                              weight: FontWeight.w600,
                              color: _amber(context),
                            ),
                          ),
                        )
                      else if (widget.running)
                        Padding(
                          padding: const EdgeInsets.only(left: 8, right: 2),
                          child: Semantics(
                            label: '正在运行',
                            child: FlintPulseDot(color: p.fg),
                          ),
                        ),
                    ],
                  ),
                ),
                // Full-height clipped overlay stays flush with the row's rounded
                // edge and stays hidden while the gliding pill is in flight.
                if (hasActions)
                  Positioned(
                    right: 0,
                    top: 0,
                    bottom: 0,
                    child: ValueListenableBuilder<bool>(
                      valueListenable: widget.pillMoving,
                      builder: (context, moving, child) {
                        final visible =
                            _hovered && !(widget.selected && moving);
                        return IgnorePointer(
                          ignoring: !visible,
                          child: AnimatedOpacity(
                            opacity: visible ? 1.0 : 0.0,
                            duration: FlintMotion.resolve(
                              context,
                              FlintMotion.fast,
                            ),
                            child: child,
                          ),
                        );
                      },
                      child: ColoredBox(
                        color: overlayBg,
                        child: Padding(
                          padding: const EdgeInsets.only(right: 6),
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            crossAxisAlignment: CrossAxisAlignment.center,
                            spacing: FlintButtonSize.toolbarGap,
                            children: [
                              if (widget.onQuickArchiveOrRestore != null)
                                _MiniIconAction(
                                  key: ValueKey(
                                    'session-quick-archive-${widget.session.sessionId}',
                                  ),
                                  glyph: widget.archived
                                      ? FlintGlyph.refresh
                                      : FlintGlyph.archive,
                                  tooltip: widget.archived ? '快捷恢复' : '快捷归档',
                                  onTap: widget.onQuickArchiveOrRestore!,
                                ),
                              _MiniMenuTrigger(
                                key: ValueKey(
                                  'session-menu-${widget.session.sessionId}',
                                ),
                                tooltip: '会话操作',
                                onOpen: _openMenu,
                              ),
                            ],
                          ),
                        ),
                      ),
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

// Reserve matching insets for the hover controls and the session label.
double _actionInset(int count) =>
    6 + count * (FlintButtonSize.compact.height + FlintButtonSize.toolbarGap);

class _MiniIconAction extends StatefulWidget {
  const _MiniIconAction({
    super.key,
    required this.glyph,
    required this.tooltip,
    required this.onTap,
  });

  final FlintGlyph glyph;
  final String tooltip;
  final VoidCallback onTap;

  @override
  State<_MiniIconAction> createState() => _MiniIconActionState();
}

class _MiniIconActionState extends State<_MiniIconAction> {
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Tooltip(
      message: widget.tooltip,
      waitDuration: const Duration(milliseconds: 500),
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        onEnter: (_) => setState(() => _hovered = true),
        onExit: (_) => setState(() => _hovered = false),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: widget.onTap,
          child: Container(
            width: FlintButtonSize.compact.height,
            height: FlintButtonSize.compact.height,
            alignment: Alignment.center,
            decoration: BoxDecoration(
              color: _hovered ? p.pressed : null,
              borderRadius: BorderRadius.circular(FlintButtonSize.radius),
            ),
            child: FlintIcon(
              widget.glyph,
              size: 14,
              color: _hovered ? p.fg : p.muted,
            ),
          ),
        ),
      ),
    );
  }
}

class _MiniMenuTrigger extends StatelessWidget {
  const _MiniMenuTrigger({
    super.key,
    required this.tooltip,
    required this.onOpen,
  });

  final String tooltip;
  final ValueChanged<Offset> onOpen;

  @override
  Widget build(BuildContext context) => _MiniIconAction(
    glyph: FlintGlyph.more,
    tooltip: tooltip,
    onTap: () {
      final box = context.findRenderObject() as RenderBox?;
      if (box == null || !box.attached) return;
      onOpen(box.localToGlobal(Offset(0, box.size.height + 4)));
    },
  );
}
