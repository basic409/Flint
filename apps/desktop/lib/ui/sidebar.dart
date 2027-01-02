import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/foundation.dart' show ValueListenable, setEquals;
import 'package:flutter/physics.dart' show SpringSimulation;
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import 'primitives.dart';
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
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) _actionRevision.value++;
      });
    }
    if (oldWidget.searchController != widget.searchController) {
      oldWidget.searchController.removeListener(_onSearchChanged);
      widget.searchController.addListener(_onSearchChanged);
    }
    final selectionChanged =
        oldWidget.selectedSessionId != widget.selectedSessionId;
    final orderChanged = _orderSignature(oldWidget) != _orderSignature(widget);
    final tagsChanged =
        oldWidget.selectedTag != widget.selectedTag ||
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

  void _onSearchChanged() => _scheduleMeasure(animate: false);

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

  // Use the same group order and search expansion as the rendered list.
  ({
    Map<int?, List<ChatSession>> groups,
    List<ChatSession> archived,
    String query,
  })
  get _catalog {
    final query = widget.searchController.text.trim().toLowerCase();
    bool matches(ChatSession s) =>
        (query.isEmpty || s.label.toLowerCase().contains(query)) &&
        (widget.selectedTag == null ||
            (s.tags ?? const <String>[]).contains(widget.selectedTag));
    final groups = <int?, List<ChatSession>>{
      for (final w in widget.workspaces) w.workspaceId: [],
      null: [],
    };
    for (final session in widget.sessions.where(matches)) {
      groups.putIfAbsent(session.workspaceId, () => []).add(session);
    }
    groups.removeWhere(
      (id, rows) =>
          rows.isEmpty &&
          (id == null || query.isNotEmpty || widget.selectedTag != null),
    );
    return (
      groups: groups,
      archived: widget.archivedSessions.where(matches).toList(),
      query: query,
    );
  }

  bool _expanded(int? id, String query) =>
      query.isNotEmpty ||
      widget.selectedTag != null ||
      !_collapsed.contains(id);

  bool selectAdjacent({required bool forward}) {
    if (_renamingId != null) return false;
    final catalog = _catalog;
    final visible = [
      for (final group in catalog.groups.entries)
        if (_expanded(group.key, catalog.query)) ...group.value,
      if (widget.onToggleArchived != null &&
          widget.archivedExpanded &&
          !widget.loadingArchived)
        ...catalog.archived,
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
    final query = widget.searchController.text.trim().toLowerCase();
    bool matchesTag(ChatSession session) =>
        widget.selectedTag == null ||
        (session.tags ?? const <String>[]).contains(widget.selectedTag);
    for (final s in widget.sessions) {
      if (s.sessionId != id) continue;
      if ((query.isNotEmpty && !s.label.toLowerCase().contains(query)) ||
          !matchesTag(s)) {
        return false;
      }
      return _expanded(s.workspaceId, query);
    }
    if (widget.archivedExpanded) {
      for (final s in widget.archivedSessions) {
        if (s.sessionId != id) continue;
        if ((query.isNotEmpty && !s.label.toLowerCase().contains(query)) ||
            !matchesTag(s)) {
          return false;
        }
        return true;
      }
    }
    return false;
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

  List<_ActionItem> _sessionActions(ChatSession s, {required bool archived}) {
    final items = <_ActionItem>[];
    if (!archived && widget.onRenameSession != null) {
      items.add(
        _ActionItem(
          label: '重命名',
          icon: FlintGlyph.edit,
          onTap: () => _startInlineRename(s),
        ),
      );
    }
    if (!archived && widget.onPinSession != null) {
      final pinned = s.pinned == true;
      items.add(
        _ActionItem(
          label: pinned ? '取消置顶' : '置顶会话',
          icon: FlintGlyph.pin,
          onTap: () => widget.onPinSession!(s, !pinned),
        ),
      );
    }
    if (widget.onEditSessionTags != null) {
      items.add(
        _ActionItem(
          label: '编辑标签',
          icon: FlintGlyph.edit,
          onTap: () => widget.onEditSessionTags!(s),
        ),
      );
    }
    if (widget.onArchiveSession != null) {
      items.add(
        _ActionItem(
          label: archived ? '恢复会话' : '归档会话',
          icon: archived ? FlintGlyph.refresh : FlintGlyph.archive,
          onTap: () => widget.onArchiveSession!(s, !archived),
        ),
      );
    }
    if (widget.onExportSession != null) {
      final exportAvailability = (
        changes: _actionRevision,
        reason: () => _sessionReason(s.sessionId, '导出会话'),
      );
      items.add(
        _ActionItem(
          label: '导出会话',
          icon: FlintGlyph.download,
          availability: exportAvailability,
          onTap: () {
            if (exportAvailability.reason() == null) {
              widget.onExportSession?.call(s);
            }
          },
        ),
      );
    }
    if (widget.onRequestDeleteSession != null) {
      items.add(
        _ActionItem(
          label: '删除会话',
          icon: FlintGlyph.trash,
          danger: true,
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
            padding: const EdgeInsets.fromLTRB(16, 16, 12, 12),
            child: Row(
              spacing: 9,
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
                  height: 32,
                  iconSize: 16,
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
              fontSize: 14,
              radius: 10,
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 9),
            ),
          ),
          if (widget.availableTags.isNotEmpty)
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
              child: SizedBox(
                height: 28,
                child: ListView(
                  scrollDirection: Axis.horizontal,
                  children: [
                    _TagPill(
                      label: '全部',
                      selected: widget.selectedTag == null,
                      onTap: () => widget.onTagSelected?.call(null),
                    ),
                    for (final tag in widget.availableTags)
                      Padding(
                        padding: const EdgeInsets.only(left: 5),
                        child: _TagPill(
                          label: tag,
                          selected: widget.selectedTag == tag,
                          onTap: () => widget.onTagSelected?.call(tag),
                        ),
                      ),
                  ],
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
                  child: DecoratedBox(
                    position: DecorationPosition.foreground,
                    decoration: BoxDecoration(
                      borderRadius: BorderRadius.circular(10),
                      border: Border.all(color: p.divider),
                    ),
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
                      height: 34,
                      fontSize: 13,
                      onPressed: widget.onOpenUpdates,
                    ),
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
                    height: 38,
                    fontSize: 14,
                    iconSize: 16,
                    onPressed: widget.onOpenSettings,
                  ),
                ),
                FlintButton(
                  icon: widget.dark ? FlintGlyph.sun : FlintGlyph.moon,
                  tooltip: widget.dark ? '切换到亮色主题' : '切换到暗色主题',
                  height: 38,
                  iconSize: 16,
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
    final (:groups, :archived, :query) = _catalog;
    final wsMap = {for (final w in widget.workspaces) w.workspaceId: w};

    final showArchivedSection = widget.onToggleArchived != null;
    if (groups.isEmpty && !showArchivedSection) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 20),
          child: Text(
            query.isEmpty ? '暂无会话' : '没有匹配的会话',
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
                          width: 3,
                          height: 18,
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
                    query.isEmpty ? '暂无会话' : '没有匹配的会话',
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
                  expanded: _expanded(wsId, query),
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
                  child: FlintButton(
                    label: widget.loadingMore ? '加载中…' : '加载更早会话',
                    height: 32,
                    fontSize: 13,
                    expand: true,
                    onPressed: widget.loadingMore ? null : widget.onLoadMore,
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
                TextFormField(
                  key: const ValueKey('workspace-alias'),
                  autofocus: true,
                  initialValue: _value,
                  onChanged: (text) => setState(() => _value = text),
                  onFieldSubmitted: (_) => save(),
                  style: FlintText.style(size: 14, color: p.fg),
                  decoration: InputDecoration(
                    filled: true,
                    fillColor: p.surface,
                    hintText: widget.workspace.name,
                    hintStyle: FlintText.style(size: 14, color: p.muted),
                    border: OutlineInputBorder(
                      borderSide: BorderSide.none,
                      borderRadius: BorderRadius.circular(8),
                    ),
                    isDense: true,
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

typedef _ActionAvailability = ({Listenable changes, String? Function() reason});

final class _ActionItem {
  const _ActionItem({
    required this.label,
    required this.icon,
    required this.onTap,
    this.danger = false,
    this.availability,
  });

  final String label;
  final FlintGlyph icon;
  final VoidCallback onTap;
  final bool danger;
  final _ActionAvailability? availability;
}

/// Anchored, borderless, zero-shadow action popover matching `FlintPopoverMenu`.
void _showFlintActionMenu({
  required BuildContext context,
  required Offset anchor,
  required List<_ActionItem> items,
}) {
  if (items.isEmpty) return;
  final overlay = Overlay.of(context, rootOverlay: true);
  late OverlayEntry entry;
  entry = OverlayEntry(
    builder: (ctx) => _ActionMenuOverlay(
      anchor: anchor,
      items: items,
      onDismiss: () {
        if (entry.mounted) entry.remove();
      },
    ),
  );
  overlay.insert(entry);
}

class _ActionMenuOverlay extends StatefulWidget {
  const _ActionMenuOverlay({
    required this.anchor,
    required this.items,
    required this.onDismiss,
  });

  final Offset anchor;
  final List<_ActionItem> items;
  final VoidCallback onDismiss;

  @override
  State<_ActionMenuOverlay> createState() => _ActionMenuOverlayState();
}

class _ActionMenuOverlayState extends State<_ActionMenuOverlay>
    with SingleTickerProviderStateMixin {
  late final AnimationController _anim = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 145),
    reverseDuration: const Duration(milliseconds: 105),
  );
  late final CurvedAnimation _curved = CurvedAnimation(
    parent: _anim,
    curve: FlintMotion.easeOut,
    reverseCurve: FlintMotion.easeExit,
  );
  final _focus = FocusScopeNode();
  bool _closing = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (MediaQuery.disableAnimationsOf(context)) {
      _anim.value = _closing ? 0 : 1;
    } else if (_anim.isDismissed && !_closing) {
      _anim.forward();
    }
  }

  @override
  void dispose() {
    _focus.dispose();
    _curved.dispose();
    _anim.dispose();
    super.dispose();
  }

  void _close([VoidCallback? after]) {
    if (_closing) return;
    _closing = true;
    _focus.unfocus(disposition: UnfocusDisposition.previouslyFocusedChild);
    if (MediaQuery.disableAnimationsOf(context)) {
      widget.onDismiss();
      after?.call();
      return;
    }
    _anim.reverse().whenCompleteOrCancel(() {
      if (!mounted) return;
      widget.onDismiss();
      after?.call();
    });
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final screen = MediaQuery.sizeOf(context);
    const width = 168.0;
    final estHeight = widget.items.length * 34.0 + 10.0;
    final left = widget.anchor.dx
        .clamp(8.0, math.max(8.0, screen.width - width - 8.0))
        .toDouble();
    final flipUp = widget.anchor.dy + estHeight > screen.height - 12;
    final top =
        (flipUp
                ? (widget.anchor.dy - estHeight).clamp(
                    8.0,
                    screen.height - 48.0,
                  )
                : widget.anchor.dy.clamp(8.0, screen.height - 48.0))
            .toDouble();

    return FocusScope(
      node: _focus,
      onKeyEvent: (_, event) {
        if (event is KeyUpEvent) return KeyEventResult.ignored;
        if (event.logicalKey == LogicalKeyboardKey.arrowDown) {
          _focus.focusedChild?.nextFocus();
          return KeyEventResult.handled;
        }
        if (event.logicalKey == LogicalKeyboardKey.arrowUp) {
          _focus.focusedChild?.previousFocus();
          return KeyEventResult.handled;
        }
        if (event.logicalKey == LogicalKeyboardKey.escape) {
          _close();
          return KeyEventResult.handled;
        }
        return KeyEventResult.ignored;
      },
      child: Stack(
        children: [
          Positioned.fill(
            child: GestureDetector(
              behavior: HitTestBehavior.translucent,
              onTap: _close,
              onSecondaryTap: _close,
            ),
          ),
          Positioned(
            left: snapToPixel(context, left),
            top: snapToPixel(context, top),
            width: width,
            child: AnimatedBuilder(
              animation: _curved,
              builder: (context, child) {
                final t = _curved.value.clamp(0.0, 1.0);
                final dy = snapToPixel(
                  context,
                  (flipUp ? 6.0 : -6.0) * (1.0 - t),
                );
                return Transform.translate(offset: Offset(0, dy), child: child);
              },
              child: FadeTransition(
                opacity: _curved,
                child: Material(
                  color: p.popover,
                  borderRadius: BorderRadius.circular(11),
                  clipBehavior: Clip.antiAlias,
                  child: Padding(
                    padding: const EdgeInsets.all(5),
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      spacing: 3,
                      children: [
                        for (final item in widget.items)
                          _ActionMenuRow(
                            item: item,
                            autofocus: item == widget.items.first,
                            onTap: () => _close(item.onTap),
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
    );
  }
}

class _ActionMenuRow extends StatelessWidget {
  const _ActionMenuRow({
    required this.item,
    required this.onTap,
    required this.autofocus,
  });

  final bool autofocus;

  final _ActionItem item;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final availability = item.availability;
    if (availability == null) return _enabled(context);
    return ListenableBuilder(
      listenable: availability.changes,
      builder: (context, _) {
        final reason = availability.reason();
        if (reason == null) return _enabled(context);
        return FlintButton(
          label: item.label,
          icon: item.icon,
          iconSize: 14,
          fontSize: 13,
          alignment: Alignment.centerLeft,
          showLockBadge: true,
          disabledTooltip: reason,
          onPressed: null,
        );
      },
    );
  }

  Widget _enabled(BuildContext context) {
    final p = FlintPalette.of(context);
    final fg = item.danger ? p.dangerFg : p.fg;
    final row = SizedBox(
      height: 32,
      child: TextButton(
        autofocus: autofocus,
        onPressed: onTap,
        style: ButtonStyle(
          animationDuration: FlintMotion.instant,
          padding: const WidgetStatePropertyAll(
            EdgeInsets.symmetric(horizontal: 10),
          ),
          shape: WidgetStatePropertyAll(
            RoundedRectangleBorder(borderRadius: BorderRadius.circular(7)),
          ),
          overlayColor: const WidgetStatePropertyAll(Colors.transparent),
          backgroundColor: WidgetStateProperty.resolveWith((states) {
            final pressed = states.contains(WidgetState.pressed);
            if (!pressed && !states.contains(WidgetState.hovered)) {
              return Colors.transparent;
            }
            if (item.danger) return p.dangerBg;
            return pressed ? p.popoverActive : p.popoverHover;
          }),
          side: const WidgetStatePropertyAll(BorderSide.none),
        ),
        child: Row(
          spacing: 8,
          children: [
            FlintIcon(item.icon, size: 14, color: fg),
            Expanded(
              child: Text(
                item.label,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: FlintText.style(
                  size: 13,
                  weight: FontWeight.w500,
                  color: fg,
                ),
              ),
            ),
          ],
        ),
      ),
    );
    return FlintFocusRing(radius: 7, child: row);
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
      height: 38,
      child: TextButton(
        onPressed: onPressed,
        style: ButtonStyle(
          animationDuration: FlintMotion.instant,
          padding: const WidgetStatePropertyAll(
            EdgeInsets.symmetric(horizontal: 12),
          ),
          shape: WidgetStatePropertyAll(
            RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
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
  final _ActionAvailability removeAvailability;
  final List<ChatSession> sessions;
  final String? selectedSessionId;
  final ValueListenable<bool> pillMoving;
  final Set<String> pendingSessionIds;
  final Set<String> runningSessionIds;
  final String? renamingId;
  final TextEditingController renameController;
  final FocusNode renameFocus;
  final GlobalKey Function(String sessionId) tileKeyFor;
  final ValueChanged<ChatSession> onSelectSession;
  final ValueChanged<ChatSession>? onQuickArchive;
  final ValueChanged<ChatSession> onCommitRename;
  final VoidCallback onCancelRename;
  final List<_ActionItem> Function(ChatSession session) actionsFor;

  @override
  State<_WorkspaceGroup> createState() => _WorkspaceGroupState();
}

class _WorkspaceGroupState extends State<_WorkspaceGroup> {
  bool _hovered = false;

  void _openWorkspaceMenu(Offset anchor) {
    final ws = widget.workspace;
    final onRemove = widget.onRequestRemoveWorkspace;
    if (ws == null) return;
    _showFlintActionMenu(
      context: context,
      anchor: anchor,
      items: [
        if (widget.onNewSession case final create?)
          _ActionItem(
            label: '在此项目新建对话',
            icon: FlintGlyph.plus,
            onTap: () => create(ws),
          ),
        if (widget.onRenameWorkspace case final edit?)
          _ActionItem(
            label: '设置工作区别名',
            icon: FlintGlyph.edit,
            onTap: () => edit(ws),
          ),
        if (ws.alias != null && widget.onClearAlias != null)
          _ActionItem(
            label: '清空别名',
            icon: FlintGlyph.close,
            onTap: () => widget.onClearAlias!(ws),
          ),
        if (onRemove != null)
          _ActionItem(
            label: '解绑工作区',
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
                height: 32,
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
                            ? 6 +
                                  (canCreate ? 28.0 : 0.0) +
                                  (hasMenu ? 28.0 : 0.0)
                            : 6,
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
                                padding: const EdgeInsets.only(right: 4),
                                child: Row(
                                  mainAxisSize: MainAxisSize.min,
                                  crossAxisAlignment: CrossAxisAlignment.center,
                                  spacing: 2,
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
  final GlobalKey Function(String sessionId) tileKeyFor;
  final VoidCallback onToggle;
  final VoidCallback onAccordionTick;
  final ValueChanged<ChatSession> onSelectSession;
  final ValueChanged<ChatSession>? onQuickRestore;
  final VoidCallback? onLoadMore;
  final List<_ActionItem> Function(ChatSession session) actionsFor;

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
                height: 32,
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
                        child: FlintButton(
                          label: widget.loadingMore ? '加载中…' : '加载更多已归档',
                          height: 32,
                          fontSize: 13,
                          expand: true,
                          onPressed: widget.loadingMore
                              ? null
                              : widget.onLoadMore,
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
  final bool editing;
  final bool archived;
  final TextEditingController? renameController;
  final FocusNode? renameFocus;
  final VoidCallback onTap;
  final VoidCallback? onQuickArchiveOrRestore;
  final VoidCallback? onCommitRename;
  final VoidCallback? onCancelRename;
  final List<_ActionItem> actions;

  @override
  State<_SessionTile> createState() => _SessionTileState();
}

class _SessionTileState extends State<_SessionTile> {
  bool _hovered = false;

  void _openMenu(Offset anchor) {
    if (widget.actions.isEmpty) return;
    _showFlintActionMenu(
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
      return Container(
        height: 38,
        padding: const EdgeInsets.only(left: 14, right: 8),
        alignment: Alignment.centerLeft,
        decoration: BoxDecoration(
          color: p.elevated,
          borderRadius: BorderRadius.circular(9),
        ),
        child: Focus(
          onKeyEvent: (_, event) {
            if (event is KeyDownEvent &&
                event.logicalKey == LogicalKeyboardKey.escape) {
              widget.onCancelRename?.call();
              return KeyEventResult.handled;
            }
            return KeyEventResult.ignored;
          },
          child: TextField(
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
            onSubmitted: (_) => widget.onCommitRename?.call(),
            onTapOutside: (_) => widget.onCommitRename?.call(),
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
        child: Container(
          height: 38,
          clipBehavior: Clip.antiAlias,
          decoration: BoxDecoration(
            color: !widget.selected && _hovered ? p.hover : null,
            borderRadius: BorderRadius.circular(9),
          ),
          child: Stack(
            fit: StackFit.expand,
            children: [
              Padding(
                padding: EdgeInsets.only(
                  left: 16,
                  right: _hovered && hasActions
                      ? (widget.onQuickArchiveOrRestore == null ? 36 : 64)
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
                          for (final tag
                              in (widget.session.tags ?? const <String>[]).take(
                                2,
                              ))
                            Flexible(child: _SessionTagLabel(tag: tag)),
                        ],
                      ),
                    ),
                    if (widget.pending || widget.running)
                      Padding(
                        padding: const EdgeInsets.only(left: 6, right: 2),
                        child: widget.pending
                            ? Container(
                                width: 7,
                                height: 7,
                                decoration: BoxDecoration(
                                  color: p.dangerFg,
                                  shape: BoxShape.circle,
                                ),
                              )
                            : FlintSpinner(
                                size: 12,
                                strokeWidth: 1.5,
                                color: p.fg,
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
                      final visible = _hovered && !(widget.selected && moving);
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
                          spacing: 2,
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
    );
  }
}

class _TagPill extends StatelessWidget {
  const _TagPill({
    required this.label,
    required this.selected,
    required this.onTap,
  });

  final String label;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) => FlintButton(
    label: label,
    selected: selected,
    height: 28,
    fontSize: 12,
    padding: const EdgeInsets.symmetric(horizontal: 9),
    onPressed: onTap,
  );
}

class _SessionTagLabel extends StatelessWidget {
  const _SessionTagLabel({required this.tag});

  final String tag;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: 64),
      child: DecoratedBox(
        decoration: BoxDecoration(
          color: p.surface,
          borderRadius: BorderRadius.circular(5),
          border: Border.all(color: p.divider),
        ),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 2),
          child: Text(
            tag,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: FlintText.style(size: 10, color: p.muted),
          ),
        ),
      ),
    );
  }
}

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
            width: 26,
            height: 26,
            alignment: Alignment.center,
            decoration: BoxDecoration(
              color: _hovered ? p.pressed : null,
              borderRadius: BorderRadius.circular(7),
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

class _MiniMenuTrigger extends StatefulWidget {
  const _MiniMenuTrigger({
    super.key,
    required this.tooltip,
    required this.onOpen,
  });

  final String tooltip;
  final ValueChanged<Offset> onOpen;

  @override
  State<_MiniMenuTrigger> createState() => _MiniMenuTriggerState();
}

class _MiniMenuTriggerState extends State<_MiniMenuTrigger> {
  bool _hovered = false;

  void _trigger() {
    final box = context.findRenderObject() as RenderBox?;
    if (box == null || !box.attached) return;
    final pos = box.localToGlobal(Offset(0, box.size.height + 4));
    widget.onOpen(pos);
  }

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
          onTap: _trigger,
          child: Container(
            width: 26,
            height: 26,
            alignment: Alignment.center,
            decoration: BoxDecoration(
              color: _hovered ? p.pressed : null,
              borderRadius: BorderRadius.circular(7),
            ),
            child: FlintIcon(
              FlintGlyph.more,
              size: 14,
              color: _hovered ? p.fg : p.muted,
            ),
          ),
        ),
      ),
    );
  }
}
