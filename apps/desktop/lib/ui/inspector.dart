import 'dart:async';

import 'package:flutter/foundation.dart' show compute;
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart' hide StepState;

import '../generated/protocol.dart';
import '../ipc/history_pipe.dart';
import '../ipc/terminal_tail.dart';
import '../session_controller.dart';
import 'git_panel.dart';
import 'markdown.dart';
import 'primitives.dart';
import 'snapshot_panel.dart';
import 'syntax.dart';
import 'tokens.dart';
import 'transcript.dart';

/// Inspector for live task state, changes, and read-only output previews.
class FlintInspector extends StatefulWidget {
  const FlintInspector({
    super.key,
    required this.session,
    this.workspace,
    this.directWorkspace = false,
    this.workspaceRunning = false,
    this.command,
    this.onBranchChanged,
    this.onRequestFileChange,
    this.openedFiles = const [],
    this.activeFileIndex = 0,
    this.onSelectFile,
    this.onCloseFile,
    this.focusChangePath,
    required this.tab,
    required this.visible,
    required this.onTabChanged,
    required this.onClose,
    this.toggleShortcut = 'Ctrl+Alt+B',
  });

  final SessionController? session;
  final Workspace? workspace;
  final bool directWorkspace;
  final bool workspaceRunning;
  final Future<DesktopReply> Function(DesktopCommand)? command;
  final VoidCallback? onBranchChanged;
  final ValueChanged<String>? onRequestFileChange;
  final List<InspectorFilePreview> openedFiles;
  final int activeFileIndex;
  final ValueChanged<int>? onSelectFile;
  final ValueChanged<int>? onCloseFile;
  final String? focusChangePath;
  final int tab;
  final bool visible;
  final ValueChanged<int> onTabChanged;
  final VoidCallback onClose;
  final String toggleShortcut;

  @override
  State<FlintInspector> createState() => _FlintInspectorState();
}

const snapshotTab = 6;
const List<({String label, String description, FlintGlyph icon})>
kInspectorPanels = [
  (label: '计划', description: '任务步骤与进度', icon: FlintGlyph.plan),
  (label: '变更', description: '文件差异与撤销', icon: FlintGlyph.diff),
  (label: '审批', description: '操作权限确认', icon: FlintGlyph.shield),
  (label: '终端', description: '受控命令输出', icon: FlintGlyph.terminal),
  (label: 'Git', description: '分支与远端推送', icon: FlintGlyph.branch),
  (label: '文件', description: '代码侧栏预览', icon: FlintGlyph.fileCode),
  (label: '快照', description: '变更时间线与回滚', icon: FlintGlyph.archive),
];

class _FlintInspectorState extends State<FlintInspector> {
  double _tabDir = 1.0;

  @override
  void didUpdateWidget(FlintInspector oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.tab != widget.tab) {
      _tabDir = widget.tab > oldWidget.tab ? 1.0 : -1.0;
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final session = widget.session;
    final safeTab = widget.tab.clamp(0, kInspectorPanels.length - 1);
    final meta = kInspectorPanels[safeTab];
    final menuOptions = [
      for (final item in kInspectorPanels)
        '${item.label} · ${item.description}',
    ];

    return ColoredBox(
      color: p.bg,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 8, 12, 8),
            child: Row(
              spacing: 8,
              children: [
                FlintPopoverMenu(
                  key: const ValueKey('inspector-panel-picker'),
                  label: meta.label,
                  icon: meta.icon,
                  options: menuOptions,
                  index: safeTab,
                  compact: true,
                  onSelected: widget.onTabChanged,
                ),
                Expanded(
                  child: Align(
                    alignment: Alignment.centerLeft,
                    child: session == null
                        ? Text(
                            '检查器',
                            style: FlintText.style(
                              size: 12,
                              weight: FontWeight.w500,
                              color: p.muted,
                            ),
                          )
                        : ListenableBuilder(
                            listenable: session.reviewRevision,
                            builder: (context, _) {
                              final count = session.pendingCount;

                              if (count == 0) {
                                return Text(
                                  '检查器',
                                  style: FlintText.style(
                                    size: 12,
                                    weight: FontWeight.w500,
                                    color: p.muted,
                                  ),
                                );
                              }
                              return FlintButton(
                                size: FlintButtonSize.toolbar,
                                label: '$count 待审批',
                                danger: true,
                                onPressed: () => widget.onTabChanged(2),
                              );
                            },
                          ),
                  ),
                ),
                FlintButton(
                  size: FlintButtonSize.toolbar,
                  icon: FlintGlyph.close,
                  tooltip: '关闭检查器 (${widget.toggleShortcut})',
                  onPressed: widget.onClose,
                ),
              ],
            ),
          ),
          Padding(
            // Seven square targets and six 4px gaps fit the 260px pane.
            padding: const EdgeInsets.fromLTRB(6, 0, 6, 10),
            child: Row(
              spacing: 4,
              children: [
                for (final (i, item) in kInspectorPanels.indexed)
                  Expanded(
                    child: Center(
                      child: Semantics(
                        selected: i == safeTab,
                        child: DecoratedBox(
                          key: ValueKey('inspector-tab-$i'),
                          decoration: BoxDecoration(
                            color: i == safeTab ? p.elevated : p.bg,
                            borderRadius: BorderRadius.circular(8),
                          ),
                          child: FlintButton(
                            icon: item.icon,
                            tooltip: item.description,
                            size: FlintButtonSize.toolbar,
                            onPressed: () => widget.onTabChanged(i),
                          ),
                        ),
                      ),
                    ),
                  ),
              ],
            ),
          ),
          Expanded(
            child: safeTab == 5
                ? _FilesTab(
                    files: widget.openedFiles,
                    activeIndex: widget.activeFileIndex,
                    session: session,
                    onSelect: widget.onSelectFile,
                    onClose: widget.onCloseFile,
                    onRequestFileChange: widget.onRequestFileChange,
                  )
                : safeTab == 4
                ? FlintGitPanel(
                    workspace: widget.workspace,
                    workspaceRunning: widget.workspaceRunning,
                    directWorkspace: widget.directWorkspace,
                    session: session,
                    command: widget.command,
                    onBranchChanged: widget.onBranchChanged,
                  )
                : session == null
                ? _EmptyInspectorState(
                    icon: meta.icon,
                    title: '尚未选择会话',
                    subtitle: '发送第一条消息后，可在此查看计划、文件变更与终端输出。',
                  )
                : FlintSlideSwitch(
                    direction: _tabDir,
                    axis: Axis.horizontal,
                    distance: 8,
                    child: KeyedSubtree(
                      key: ValueKey(
                        '${session.feed.cursor.sessionId}:$safeTab',
                      ),
                      child: switch (safeTab) {
                        0 => _PlanTab(session: session),
                        1 => _ChangesTab(
                          session: session,
                          focusPath: widget.focusChangePath,
                          onRequestFileChange: widget.onRequestFileChange,
                        ),
                        2 => _ApprovalsTab(session: session),
                        snapshotTab => SnapshotPanel(
                          session: session,
                          workspaceRunning: widget.workspaceRunning,
                          visible: widget.visible,
                        ),
                        _ => _TerminalTab(
                          session: session,
                          visible: widget.visible,
                        ),
                      },
                    ),
                  ),
          ),
        ],
      ),
    );
  }
}

class _PlanTab extends StatelessWidget {
  const _PlanTab({required this.session});
  final SessionController session;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: session.reviewRevision,
      builder: (context, _) {
        final live = session.head;
        final steps = live?.steps.values.toList() ?? const [];
        if (steps.isEmpty) {
          return const _EmptyInspectorState(
            icon: FlintGlyph.plan,
            title: '暂无执行计划',
            subtitle: '当任务生成分步计划时，每一步的实时进度与旋转状态会同步到这里。',
          );
        }
        return ListView(
          padding: const EdgeInsets.fromLTRB(14, 4, 14, 16),
          children: [
            FlintPlanCard(
              key: ObjectKey(live),
              activity: live,
              steps: steps,
              toolCount: live?.tools.length ?? 0,
              running: live != null && !live.terminal,
              initiallyExpanded: true,
            ),
          ],
        );
      },
    );
  }
}

class _ChangesTab extends StatefulWidget {
  const _ChangesTab({
    required this.session,
    this.focusPath,
    this.onRequestFileChange,
  });
  final SessionController session;
  final String? focusPath;
  final ValueChanged<String>? onRequestFileChange;

  @override
  State<_ChangesTab> createState() => _ChangesTabState();
}

class _ChangesTabState extends State<_ChangesTab> {
  List<FileChange> _files = const [];
  Map<String, TurnWorktree> _worktrees = const {};
  int? _nextBefore;
  bool _loading = false;
  String? _error;
  int _loadedVersion = -1;

  final Set<String> _expanded = {};
  String? _focused;
  final _scroll = ScrollController();
  final Map<String, String> _externalDiffs = {};
  final Map<String, int?> _externalOffsets = {};
  final Set<String> _loadingDiffs = {};
  final Map<String, List<WorktreeFileCheck>> _checks = {};
  final Set<String> _checking = {};
  String? _checkNotice;
  String _lastUndoNotice = '';
  String _lastCheckNotice = '';

  @override
  void initState() {
    super.initState();
    widget.session.reviewRevision.addListener(_onRevision);
    // A click from a live edit can paint immediately from the daemon cache.
    final session = widget.session;
    if (widget.focusPath != null && session.length > 0) {
      _files = session.liveChangesFor(session[0]);
      _autoExpandFocused(_files);
    }
    unawaited(_refresh());
  }

  @override
  void didUpdateWidget(_ChangesTab oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.session != widget.session) {
      oldWidget.session.reviewRevision.removeListener(_onRevision);
      widget.session.reviewRevision.addListener(_onRevision);
      _resetAndRefresh();
    } else if (oldWidget.focusPath != widget.focusPath) {
      _focused = null;
      _autoExpandFocused(_files);
      if (widget.focusPath != null) {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted && _scroll.hasClients) _scroll.jumpTo(0);
        });
      }
      unawaited(_refresh());
    }
  }

  void _autoExpandFocused(List<FileChange> files) {
    final target = widget.focusPath
        ?.replaceAll(r'\', '/')
        .replaceFirst(RegExp(r'^(?:\./)+'), '')
        .toLowerCase();
    if (target == null || target.isEmpty) return;
    FileChange? match;
    for (final file in files) {
      final path = file.path.replaceAll(r'\', '/').toLowerCase();
      if (path == target) {
        match = file;
        break;
      }
      if ((target.endsWith('/$path') || path.endsWith('/$target')) &&
          (match == null || path.length > match.path.length)) {
        match = file;
      }
    }
    if (match == null) return;
    final key = '${match.turnId}:${match.diff.callId}';
    _focused = key;
    _expanded.add(key);
    if (match.diff.body is HistoryBodyExternal &&
        !_externalDiffs.containsKey(key)) {
      unawaited(_loadExternalDiff(match));
    }
  }

  void _onRevision() {
    if (widget.session.changesVersion != _loadedVersion) {
      unawaited(_refresh());
    } else if (mounted) {
      setState(() {});
    }
  }

  void _resetAndRefresh() {
    _files = const [];
    _worktrees = const {};
    _nextBefore = null;
    _focused = null;
    _expanded.clear();
    _externalDiffs.clear();
    _externalOffsets.clear();
    _checks.clear();
    _checkNotice = null;
    unawaited(_refresh());
  }

  @override
  void dispose() {
    _scroll.dispose();
    widget.session.reviewRevision.removeListener(_onRevision);
    super.dispose();
  }

  Future<void> _refresh({bool more = false}) async {
    if (_loading || !widget.session.changesReady) return;
    final version = widget.session.changesVersion;
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final reply = await widget.session.loadChanges(
        before: more ? _nextBefore : null,
      );
      if (!mounted) return;
      final treeMap = <String, TurnWorktree>{
        if (more) ..._worktrees,
        for (final t in reply.worktrees ?? const <TurnWorktree>[]) t.turnId: t,
      };
      setState(() {
        _files = more ? [..._files, ...reply.files] : reply.files;
        _worktrees = treeMap;
        _nextBefore = reply.nextBefore;
        _loadedVersion = version;
        _autoExpandFocused(_files);
      });
    } on PipeDisconnected {
      if (mounted) setState(() => _error = '当前离线，重连后可刷新变更');
    } on Object {
      if (mounted) setState(() => _error = '读取变更列表失败');
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  Future<void> _loadExternalDiff(FileChange file) async {
    final key = '${file.turnId}:${file.diff.callId}';
    if (_loadingDiffs.contains(key)) return;
    setState(() => _loadingDiffs.add(key));
    try {
      final offset = _externalOffsets[key] ?? 0;
      final page = await widget.session.readDiff(file, offset);
      if (!mounted) return;
      setState(() {
        _externalDiffs[key] = '${_externalDiffs[key] ?? ''}${page.text}';
        _externalOffsets[key] = page.nextOffset;
      });
    } on Object {
      // Keep current content
    } finally {
      if (mounted) setState(() => _loadingDiffs.remove(key));
    }
  }

  Future<void> _verifyWorktree(
    TurnWorktree tree,
    List<FileChange> turnFiles,
  ) async {
    if (_checking.contains(tree.turnId)) return;
    setState(() {
      _checking.add(tree.turnId);
      _checkNotice = null;
    });
    try {
      final result = await widget.session.checkWorktree(
        tree,
        turnFiles,
        widget.session.changesVersion,
      );
      if (!mounted) return;
      setState(() => _checks[tree.turnId] = result);
    } on Object {
      if (mounted) setState(() => _checkNotice = '工作树核对失败');
    } finally {
      if (mounted) setState(() => _checking.remove(tree.turnId));
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    if (_loading && _files.isEmpty) {
      return Center(
        child: Text('加载变更…', style: FlintText.style(size: 12, color: p.muted)),
      );
    }
    if (_error != null && _files.isEmpty) {
      return _EmptyInspectorState(
        icon: FlintGlyph.diff,
        title: _error!,
        subtitle: '连接恢复后可重新加载。',
        actionLabel: '重试',
        onAction: () => unawaited(_refresh()),
      );
    }
    if (_files.isEmpty) {
      return const _EmptyInspectorState(
        icon: FlintGlyph.diff,
        title: '暂无文件变更',
        subtitle: '修改工作区文件后，逐文件差异与按轮撤销将展示在这里。',
      );
    }

    // Group files by turnId preserving daemon order (newest first).
    final turnOrder = <String>[];
    final grouped = <String, List<FileChange>>{};
    String? focusTurn;
    for (final f in _files) {
      final files = grouped.putIfAbsent(f.turnId, () => []);
      if (files.isEmpty) turnOrder.add(f.turnId);
      if ('${f.turnId}:${f.diff.callId}' == _focused) {
        focusTurn = f.turnId;
        files.insert(0, f);
      } else {
        files.add(f);
      }
    }
    if (focusTurn != null) {
      turnOrder.remove(focusTurn);
      turnOrder.insert(0, focusTurn);
    }

    final checks = {
      for (final entry in _checks.entries)
        for (final check in entry.value) (entry.key, check.path): check.matches,
    };
    final undoNote = widget.session.undoNotice;
    if (undoNote != null) _lastUndoNotice = undoNote;
    if (_checkNotice != null) _lastCheckNotice = _checkNotice!;

    return ListView(
      controller: _scroll,
      padding: const EdgeInsets.fromLTRB(12, 2, 12, 16),
      children: [
        FlintAccordion(
          expanded: undoNote != null,
          child: Padding(
            padding: const EdgeInsets.only(bottom: 8),
            child: DecoratedBox(
              decoration: BoxDecoration(
                color: p.surface,
                borderRadius: BorderRadius.circular(8),
              ),
              child: Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: 10,
                  vertical: 7,
                ),
                child: Text(
                  undoNote ?? _lastUndoNotice,
                  style: FlintText.style(size: 12, color: p.muted),
                ),
              ),
            ),
          ),
        ),
        FlintAccordion(
          expanded: _checkNotice != null,
          child: Padding(
            padding: const EdgeInsets.only(bottom: 8),
            child: Text(
              _checkNotice ?? _lastCheckNotice,
              style: FlintText.style(size: 12, color: p.dangerFg),
            ),
          ),
        ),
        for (final turnId in turnOrder) ...[
          _buildTurnHeader(p, turnId, grouped[turnId]!),
          for (final file in grouped[turnId]!)
            Builder(
              key: ValueKey('change-row-${file.turnId}-${file.diff.callId}'),
              builder: (context) => Padding(
                padding: const EdgeInsets.only(bottom: 4),
                child: _buildFileCard(p, file, checks[(turnId, file.path)]),
              ),
            ),
          const SizedBox(height: 12),
        ],
        if (_nextBefore != null)
          Padding(
            padding: const EdgeInsets.only(top: 6),
            child: Center(
              child: FlintButton(
                label: _loading ? '加载中…' : '加载更早变更',
                tonal: true,
                onPressed: _loading
                    ? null
                    : () => unawaited(_refresh(more: true)),
              ),
            ),
          ),
      ],
    );
  }

  Widget _buildTurnHeader(
    FlintPalette p,
    String turnId,
    List<FileChange> files,
  ) {
    final first = files.first;
    final tree = _worktrees[turnId];
    return Padding(
      padding: const EdgeInsets.only(bottom: 6),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          Wrap(
            crossAxisAlignment: WrapCrossAlignment.center,
            runSpacing: 6,
            spacing: 6,
            children: [
              Text(
                '第 ${first.number} 轮',
                style: FlintText.style(
                  size: 12,
                  weight: FontWeight.w600,
                  color: p.fg,
                ),
              ),
              Text(
                '${files.length} 个文件',
                style: FlintText.style(size: 11, color: p.muted),
              ),
              if (first.undone)
                Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 6,
                    vertical: 1.5,
                  ),
                  decoration: BoxDecoration(
                    color: p.active,
                    borderRadius: BorderRadius.circular(5),
                  ),
                  child: Text(
                    '已撤销',
                    style: FlintText.style(
                      size: 10.5,
                      weight: FontWeight.w500,
                      color: p.muted,
                    ),
                  ),
                ),
              if (!first.undone)
                FlintButton(
                  size: FlintButtonSize.toolbar,
                  key: ValueKey('undo-turn-${first.turnId}'),
                  label: '撤销本轮',
                  disabledTooltip: widget.session.generating.value != null
                      ? runningHint('撤销本轮')
                      : '请等待更改同步完成',
                  tonal: true,
                  onPressed: widget.session.canUndo
                      ? () => unawaited(
                          widget.session.undoTurn(
                            first,
                            widget.session.changesVersion,
                          ),
                        )
                      : null,
                )
              else if (first.canRedo == true)
                FlintButton(
                  size: FlintButtonSize.toolbar,
                  key: ValueKey('redo-turn-${first.turnId}'),
                  label: '恢复本轮',
                  disabledTooltip: widget.session.generating.value != null
                      ? runningHint('恢复本轮')
                      : '请等待更改同步完成',
                  tonal: true,
                  onPressed: widget.session.canUndo
                      ? () => unawaited(
                          widget.session.redoTurn(
                            first,
                            widget.session.changesVersion,
                          ),
                        )
                      : null,
                ),
            ],
          ),
          if (tree != null)
            DecoratedBox(
              decoration: BoxDecoration(
                color: p.surface,
                borderRadius: BorderRadius.circular(10),
              ),
              child: Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: 10,
                  vertical: 8,
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: 6,
                  children: [
                    Row(
                      spacing: 6,
                      children: [
                        FlintIcon(FlintGlyph.branch, size: 12, color: p.muted),
                        Expanded(
                          child: Text(
                            tree.branch,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: FlintText.style(
                              size: 12,
                              color: p.fg,
                              monospace: true,
                            ),
                          ),
                        ),
                        FlintButton(
                          size: FlintButtonSize.compact,
                          icon: FlintGlyph.copy,
                          tooltip: '复制工作树路径',
                          onPressed: () => unawaited(
                            Clipboard.setData(ClipboardData(text: tree.path)),
                          ),
                        ),
                        if (tree.verified == true && !first.undone)
                          FlintButton(
                            size: FlintButtonSize.compact,
                            label: _checking.contains(turnId) ? '核对中…' : '核对',
                            disabledTooltip:
                                widget.session.generating.value != null
                                ? runningHint('核对工作树')
                                : '请等待更改同步完成',
                            tonal: true,
                            onPressed:
                                widget.session.canUndo &&
                                    !_checking.contains(turnId)
                                ? () => unawaited(_verifyWorktree(tree, files))
                                : null,
                          ),
                      ],
                    ),
                    Text(
                      tree.path,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: FlintText.style(
                        size: 11,
                        color: p.muted,
                        monospace: true,
                      ),
                    ),
                  ],
                ),
              ),
            ),
        ],
      ),
    );
  }

  Widget _buildFileCard(FlintPalette p, FileChange file, bool? matchStatus) {
    final key = '${file.turnId}:${file.diff.callId}';
    final expanded = _expanded.contains(key);
    final path = file.path.replaceAll(r'\', '/');
    final inline = switch (file.diff.body) {
      HistoryBodyInline(:final text) => text.value,
      HistoryBodyExternal() => null,
    };
    final external = _externalDiffs[key];
    final body = inline ?? external;
    final hasMore =
        file.diff.body is HistoryBodyExternal &&
        (_externalOffsets.containsKey(key)
            ? _externalOffsets[key] != null
            : true);

    return DecoratedBox(
      decoration: BoxDecoration(
        color: expanded ? p.elevated : p.surface,
        borderRadius: BorderRadius.circular(8),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          MouseRegion(
            cursor: SystemMouseCursors.click,
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: () {
                setState(() {
                  if (expanded) {
                    _expanded.remove(key);
                  } else {
                    _expanded.add(key);
                  }
                });
                if (!expanded &&
                    file.diff.body is HistoryBodyExternal &&
                    !_externalDiffs.containsKey(key)) {
                  unawaited(_loadExternalDiff(file));
                }
              },
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
                child: ConstrainedBox(
                  constraints: const BoxConstraints(minHeight: 28),
                  child: Row(
                    spacing: 6,
                    children: [
                      AnimatedRotation(
                        turns: expanded ? 0.25 : 0.0,
                        duration: FlintMotion.fast,
                        curve: FlintMotion.easeOut,
                        child: FlintIcon(
                          FlintGlyph.chevronRight,
                          size: 12,
                          color: p.muted,
                        ),
                      ),
                      Expanded(
                        child: Tooltip(
                          message: path,
                          waitDuration: const Duration(milliseconds: 450),
                          child: Text(
                            path,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style:
                                FlintText.style(
                                  size: 12.5,
                                  weight: expanded
                                      ? FontWeight.w600
                                      : FontWeight.w500,
                                  color: file.undone ? p.muted : p.fg,
                                  monospace: true,
                                ).copyWith(
                                  decoration: file.undone
                                      ? TextDecoration.lineThrough
                                      : null,
                                ),
                          ),
                        ),
                      ),
                      if (matchStatus != null)
                        Text(
                          matchStatus ? '一致' : '有差异',
                          style: FlintText.style(
                            size: 11,
                            color: matchStatus ? p.diffAddFg : p.dangerFg,
                          ),
                        ),
                      _ChangeDelta(
                        artifact: file.diff,
                        body: hasMore ? null : body,
                      ),
                      if (widget.onRequestFileChange != null)
                        FlintButton(
                          size: FlintButtonSize.compact,
                          key: ValueKey('change-ask-${file.path}'),
                          icon: FlintGlyph.quote,
                          tooltip: '针对此文件提要求',
                          onPressed: () =>
                              widget.onRequestFileChange!(file.path),
                        ),
                    ],
                  ),
                ),
              ),
            ),
          ),
          FlintAccordion(
            expanded: expanded,
            child: Padding(
              padding: const EdgeInsets.fromLTRB(8, 0, 8, 8),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 6,
                children: [
                  FlintDiffView(
                    text:
                        body ??
                        (file.diff.body is HistoryBodyExternal
                            ? (file.diff.body as HistoryBodyExternal)
                                  .blob
                                  .preview
                                  .value
                            : ''),
                    maxHeight: _focused == key
                        ? MediaQuery.sizeOf(context).height * .6
                        : 320,
                  ),
                  if (hasMore)
                    Align(
                      alignment: Alignment.centerRight,
                      child: FlintButton(
                        size: FlintButtonSize.toolbar,
                        label: _loadingDiffs.contains(key) ? '读取中…' : '继续读取',
                        tonal: true,
                        onPressed: _loadingDiffs.contains(key)
                            ? null
                            : () => unawaited(_loadExternalDiff(file)),
                      ),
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

class _ChangeDelta extends StatefulWidget {
  const _ChangeDelta({required this.artifact, required this.body});

  final HistoryArtifact artifact;
  final String? body;

  @override
  State<_ChangeDelta> createState() => _ChangeDeltaState();
}

class _ChangeDeltaState extends State<_ChangeDelta> {
  late Future<({int added, int removed})?> _large;

  void _prepare() {
    if ((widget.body?.length ?? 0) > 32 * 1024) {
      _large = compute(diffStats, widget.body!, debugLabel: 'flint-diff-stats');
    }
  }

  @override
  void initState() {
    super.initState();
    _prepare();
  }

  @override
  void didUpdateWidget(_ChangeDelta oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.body != widget.body) _prepare();
  }

  Widget _badge(({int added, int removed})? delta) => delta == null
      ? const SizedBox.shrink()
      : DiffDeltaBadges(added: delta.added, removed: delta.removed);

  @override
  Widget build(BuildContext context) {
    if ((widget.body?.length ?? 0) <= 32 * 1024) {
      return _badge(countDiffDelta(widget.artifact, loadedBody: widget.body));
    }
    return FutureBuilder(
      future: _large,
      builder: (_, snapshot) => _badge(snapshot.data),
    );
  }
}

class _ApprovalsTab extends StatelessWidget {
  const _ApprovalsTab({required this.session});
  final SessionController session;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return ListenableBuilder(
      listenable: session.reviewRevision,
      builder: (context, _) {
        final req = session.approval;
        final lastDecision = session.head?.lastDecision?.replaceFirst(
          'run_workspace_command · ',
          '工作区命令 · ',
        );
        if (req == null) {
          return _EmptyInspectorState(
            icon: FlintGlyph.shield,
            title: '当前无待办审批',
            subtitle:
                lastDecision ?? '需要确认的命令会在这里列出程序、参数、工作目录和风险。每次授权只对当前请求有效。',
          );
        }
        return ListView(
          padding: const EdgeInsets.fromLTRB(12, 2, 12, 16),
          children: [
            FlintApprovalCard(
              key: ObjectKey(req),
              session: session,
              request: req,
            ),
            if (lastDecision != null)
              Padding(
                padding: const EdgeInsets.only(top: 10, left: 4),
                child: Text(
                  '上次决策：$lastDecision',
                  style: FlintText.style(size: 11, color: p.muted),
                ),
              ),
          ],
        );
      },
    );
  }
}

class _TerminalTab extends StatefulWidget {
  const _TerminalTab({required this.session, required this.visible});

  final SessionController session;
  final bool visible;

  @override
  State<_TerminalTab> createState() => _TerminalTabState();
}

class _TerminalTabState extends State<_TerminalTab> {
  final List<String> _lines = [];
  WireU64 _after = WireU64('0');
  bool _dropped = false;
  bool _hasTerminal = false;
  String? _error;
  Timer? _timer;
  Object? _connection;
  String? _turn;
  int _generation = 0;

  @override
  void initState() {
    super.initState();
    widget.session.reviewRevision.addListener(_sync);
    _sync();
  }

  @override
  void didUpdateWidget(_TerminalTab oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.session != widget.session) {
      oldWidget.session.reviewRevision.removeListener(_sync);
      oldWidget.session.closeTerminal();
      widget.session.reviewRevision.addListener(_sync);
      _turn = null;
      _clear();
    }
    _sync();
  }

  void _clear() {
    _lines.clear();
    _after = WireU64('0');
    _dropped = false;
    _hasTerminal = false;
    _error = null;
  }

  void _sync() {
    final session = widget.session;
    final turn = session.terminalTurn;
    final connection = widget.visible && session.desktopReady && turn != null
        ? session.connection
        : null;
    if (_turn == turn && _connection == connection) return;
    _generation++;
    _timer?.cancel();
    session.closeTerminal();
    if (_turn != turn) setState(_clear);
    _turn = turn;
    _connection = connection;
    if (connection != null && turn != null) {
      unawaited(_poll(turn, _generation));
    }
  }

  Future<void> _poll(String turn, int generation) async {
    final session = widget.session;
    bool current() =>
        mounted &&
        generation == _generation &&
        widget.visible &&
        session == widget.session &&
        session.desktopReady &&
        session.connection == _connection &&
        session.terminalTurn == turn;
    if (!current()) return;
    try {
      final batch = await session.readTerminal(turn, _after, visible: current);
      if (!current()) return;
      if (batch == null) {
        session.closeTerminal();
        setState(_clear);
        return;
      }
      _after = batch.next;
      if (!_hasTerminal ||
          _error != null ||
          batch.lines.isNotEmpty ||
          batch.dropped.value != '0') {
        setState(() {
          _hasTerminal = true;
          _error = null;
          _dropped |= batch.dropped.value != '0';
          _lines.addAll(batch.lines.map(_displayLine));
          if (_lines.length > TerminalBatch.maxLines) {
            _lines.removeRange(0, _lines.length - TerminalBatch.maxLines);
          }
        });
      }
      if (!batch.more) {
        session.closeTerminal();
        return;
      }
      _timer = Timer(
        batch.backlog ? Duration.zero : const Duration(milliseconds: 33),
        () => unawaited(_poll(turn, generation)),
      );
    } on Object catch (error) {
      if (!current()) return;
      session.closeTerminal();
      if (error is! PipeDisconnected &&
          error is! FormatException &&
          error is! BackendError &&
          error is! StateError) {
        rethrow;
      }
      setState(
        () => _error = switch (error) {
          PipeDisconnected() => '终端连接中断',
          BackendErrorRejected(:final reason) => reason,
          FormatException() => '终端日志格式或位置异常',
          _ => '读取终端输出失败',
        },
      );
    }
  }

  @override
  void dispose() {
    _timer?.cancel();
    widget.session.reviewRevision.removeListener(_sync);
    widget.session.closeTerminal();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (_error != null) {
      return _EmptyInspectorState(
        icon: FlintGlyph.terminal,
        title: _error!,
        subtitle: '后台命令不会被窗口关闭中断，重连后可补读尾部输出。',
        actionLabel: '重试',
        onAction: () {
          _connection = null;
          _sync();
        },
      );
    }
    return _TerminalLog(
      key: ValueKey((widget.session, _turn)),
      lines: _lines,
      dropped: _dropped,
    );
  }
}

// The daemon already redacts complete lines. Keep one display/copy buffer
// and mask sensitive assignments before they can be searched, too.
final _sensitiveAssignment = RegExp(
  r'(?:(?:api|access|private)[_ -]?key|token|password|secret|author'
  r'''ization|credential|cookie)["']?\s*[:=]|bear'''
  r'er\s+\S',
  caseSensitive: false,
);

String _displayLine(String line) =>
    _sensitiveAssignment.hasMatch(line) ? '[redacted sensitive output]' : line;

class _TerminalLog extends StatefulWidget {
  const _TerminalLog({super.key, required this.lines, required this.dropped});

  final List<String> lines;
  final bool dropped;

  @override
  State<_TerminalLog> createState() => _TerminalLogState();
}

class _TerminalLogState extends State<_TerminalLog> {
  final _search = TextEditingController();
  final _focus = FocusNode();
  Timer? _feedback;
  String? _notice;
  bool _copying = false;

  @override
  void dispose() {
    _feedback?.cancel();
    _search.dispose();
    _focus.dispose();
    super.dispose();
  }

  Future<void> _copyAll() async {
    if (_copying || widget.lines.isEmpty) return;
    _feedback?.cancel();
    setState(() => _copying = true);
    var notice = '已复制';
    try {
      await Clipboard.setData(ClipboardData(text: widget.lines.join('\n')));
    } on Object {
      notice = '复制失败';
    }
    if (!mounted) return;
    setState(() {
      _notice = notice;
      _copying = false;
    });
    _feedback = Timer(const Duration(milliseconds: 1500), () {
      setState(() => _notice = null);
    });
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: _search,
    builder: (context, _) {
      final p = FlintPalette.of(context);
      final query = _search.text.toLowerCase();
      final matches = query.isEmpty
          ? widget.lines
          : widget.lines
                .where((line) => line.toLowerCase().contains(query))
                .toList();
      return Padding(
        padding: const EdgeInsets.fromLTRB(12, 2, 12, 14),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 8,
          children: [
            FlintField(
              controller: _search,
              focusNode: _focus,
              prefix: FlintGlyph.search,
              hint: '搜索终端日志',
              clearable: true,
              onRail: true,
              toolbar: true,
              fontSize: 13,
            ),
            Row(
              spacing: 8,
              children: [
                Expanded(
                  child: Text(
                    '${matches.length} / ${widget.lines.length} 行',
                    style: FlintText.style(size: 12, color: p.muted),
                  ),
                ),
                FlintButton(
                  size: FlintButtonSize.toolbar,
                  label: _copying ? '复制中…' : _notice ?? '复制全部',
                  icon: _notice == '已复制' ? FlintGlyph.check : FlintGlyph.copy,
                  onPressed: _copying || widget.lines.isEmpty ? null : _copyAll,
                ),
              ],
            ),
            FlintAccordion(
              expanded: widget.dropped,
              child: Padding(
                padding: const EdgeInsets.only(bottom: 8),
                child: DecoratedBox(
                  decoration: BoxDecoration(
                    color: p.surface,
                    borderRadius: BorderRadius.circular(8),
                  ),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 10,
                      vertical: 6,
                    ),
                    child: Text(
                      '输出已超过 5 MB，较早的日志已截断。',
                      style: FlintText.style(size: 12, color: p.muted),
                    ),
                  ),
                ),
              ),
            ),
            Expanded(
              child: DecoratedBox(
                decoration: BoxDecoration(
                  color: p.surface,
                  borderRadius: BorderRadius.circular(10),
                ),
                child: widget.lines.isEmpty
                    ? const _EmptyInspectorState(
                        icon: FlintGlyph.terminal,
                        title: '暂无终端输出',
                        subtitle: '运行经批准的验证命令或只读命令时，输出会实时显示在这里。',
                      )
                    : matches.isEmpty
                    ? Center(
                        child: Text(
                          '没有匹配的日志行',
                          style: FlintText.style(size: 12, color: p.muted),
                        ),
                      )
                    : SelectionArea(
                        child: ListView.builder(
                          key: ValueKey(query),
                          reverse: true,
                          padding: const EdgeInsets.all(10),
                          itemCount: matches.length,
                          itemBuilder: (context, i) => Text(
                            matches[matches.length - 1 - i],
                            style: FlintText.code.copyWith(
                              fontSize: 12,
                              color: p.fg,
                            ),
                          ),
                        ),
                      ),
              ),
            ),
          ],
        ),
      );
    },
  );
}

class _EmptyInspectorState extends StatelessWidget {
  const _EmptyInspectorState({
    required this.icon,
    required this.title,
    required this.subtitle,
    this.actionLabel,
    this.onAction,
  });

  final FlintGlyph icon;
  final String title;
  final String subtitle;
  final String? actionLabel;
  final VoidCallback? onAction;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Center(
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 24),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          spacing: 10,
          children: [
            Container(
              width: 44,
              height: 44,
              decoration: BoxDecoration(
                color: p.surface,
                shape: BoxShape.circle,
              ),
              alignment: Alignment.center,
              child: FlintIcon(icon, size: 20, color: p.muted),
            ),
            Text(
              title,
              textAlign: TextAlign.center,
              style: FlintText.style(
                size: 14,
                weight: FontWeight.w600,
                color: p.fg,
              ),
            ),
            Text(
              subtitle,
              textAlign: TextAlign.center,
              style: FlintText.style(size: 13, color: p.muted, height: 1.55),
            ),
            if (actionLabel != null && onAction != null)
              Padding(
                padding: const EdgeInsets.only(top: 4),
                child: FlintButton(
                  label: actionLabel,
                  tonal: true,
                  onPressed: onAction,
                ),
              ),
          ],
        ),
      ),
    );
  }
}

class _FilesTab extends StatelessWidget {
  const _FilesTab({
    required this.files,
    required this.activeIndex,
    required this.session,
    this.onSelect,
    this.onClose,
    this.onRequestFileChange,
  });

  final List<InspectorFilePreview> files;
  final int activeIndex;
  final SessionController? session;
  final ValueChanged<int>? onSelect;
  final ValueChanged<int>? onClose;
  final ValueChanged<String>? onRequestFileChange;

  @override
  Widget build(BuildContext context) {
    if (files.isEmpty) {
      return const _EmptyInspectorState(
        icon: FlintGlyph.fileCode,
        title: '尚未打开文件',
        subtitle: '在对话的工具读取框中点击「侧栏查看」，即可在此切换阅读多份代码片段；修改过的文件将直达「变更」栏查看差异。',
      );
    }
    final p = FlintPalette.of(context);
    final idx = activeIndex.clamp(0, files.length - 1);
    final active = files[idx];
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (files.length > 1)
          SizedBox(
            height: FlintButtonSize.toolbar.height,
            child: ListView.separated(
              scrollDirection: Axis.horizontal,
              padding: const EdgeInsets.symmetric(horizontal: 14),
              itemCount: files.length,
              separatorBuilder: (_, _) => const SizedBox(width: 6),
              itemBuilder: (context, i) {
                final f = files[i];
                final selected = i == idx;
                return DecoratedBox(
                  decoration: BoxDecoration(
                    color: selected ? p.popover : p.elevated,
                    borderRadius: BorderRadius.circular(8),
                  ),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      MouseRegion(
                        cursor: SystemMouseCursors.click,
                        child: GestureDetector(
                          behavior: HitTestBehavior.opaque,
                          onTap: () => onSelect?.call(i),
                          child: ConstrainedBox(
                            constraints: const BoxConstraints(maxWidth: 172),
                            child: Center(
                              child: Tooltip(
                                message: f.title,
                                child: Padding(
                                  padding: const EdgeInsets.only(
                                    left: 10,
                                    right: 6,
                                  ),
                                  child: Text(
                                    f.title,
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: FlintText.style(
                                      size: 12,
                                      weight: selected
                                          ? FontWeight.w600
                                          : FontWeight.w500,
                                      color: selected ? p.fg : p.muted,
                                      monospace: true,
                                    ),
                                  ),
                                ),
                              ),
                            ),
                          ),
                        ),
                      ),
                      if (onClose != null)
                        FlintButton(
                          size: FlintButtonSize.toolbar,
                          icon: FlintGlyph.close,
                          tooltip: '关闭文件标签',
                          onPressed: () => onClose!(i),
                        ),
                    ],
                  ),
                );
              },
            ),
          ),
        if (files.length > 1) const SizedBox(height: 8),
        Expanded(
          child: _FilePreviewPane(
            key: ObjectKey(active),
            preview: active,
            session: session,
            onRequestFileChange: onRequestFileChange,
          ),
        ),
      ],
    );
  }
}

class _FilePreviewPane extends StatefulWidget {
  const _FilePreviewPane({
    super.key,
    required this.preview,
    required this.session,
    this.onRequestFileChange,
  });

  final InspectorFilePreview preview;
  final SessionController? session;
  final ValueChanged<String>? onRequestFileChange;

  @override
  State<_FilePreviewPane> createState() => _FilePreviewPaneState();
}

class _FilePreviewPaneState extends State<_FilePreviewPane> {
  bool _copied = false;
  bool _loadingMore = false;
  String? _loadError;

  @override
  void initState() {
    super.initState();
    final session = widget.session;
    final turn = widget.preview.turn;
    final artifact = widget.preview.artifact;
    // Paint the preview immediately. Request only the first uncached page
    // through the session so inline disclosures and the pane share a cursor.
    if (session != null &&
        turn != null &&
        artifact != null &&
        artifact.body is HistoryBodyExternal &&
        session.loadedArtifactText(turn, artifact) == null) {
      unawaited(_loadMore());
    }
  }

  String _currentText() {
    final s = widget.session;
    final turn = widget.preview.turn;
    final art = widget.preview.artifact;
    var text = widget.preview.text;
    if (s != null &&
        turn != null &&
        art != null &&
        art.body is HistoryBodyExternal) {
      text = s.loadedArtifactText(turn, art) ?? text;
    }
    if (widget.preview.isCommand) {
      return WorkspaceCommandOutput.parse(text)?.details ?? text;
    }
    return text;
  }

  Future<void> _copy() async {
    await Clipboard.setData(ClipboardData(text: _currentText()));
    if (!mounted) return;
    setState(() => _copied = true);
    await Future<void>.delayed(const Duration(milliseconds: 1200));
    if (mounted) setState(() => _copied = false);
  }

  Future<void> _loadMore() async {
    final s = widget.session;
    final turn = widget.preview.turn;
    final art = widget.preview.artifact;
    if (_loadingMore || s == null || turn == null || art == null) return;
    setState(() {
      _loadingMore = true;
      _loadError = null;
    });
    try {
      final offset = s.artifactOffset(turn, art);
      final page = await s.readArtifact(turn, art, offset: offset);
      s.cacheArtifactPage(
        turn,
        art,
        offset: offset,
        text: page.text,
        nextOffset: page.nextOffset,
      );
    } on Object {
      if (mounted) _loadError = '继续读取失败';
    } finally {
      if (mounted) setState(() => _loadingMore = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final s = widget.session;
    final turn = widget.preview.turn;
    final art = widget.preview.artifact;
    final badge = widget.preview.isCommand
        ? '终端'
        : fileTypeBadge(widget.preview.languageHint ?? widget.preview.path);
    final cleanPath = widget.preview.path?.split(' #L').first.trim();

    Widget buildBody() {
      final text = _currentText();
      final isExternal =
          s != null &&
          turn != null &&
          art != null &&
          art.body is HistoryBodyExternal;
      final complete = isExternal ? s.artifactComplete(turn, art) : true;
      final full = isExternal ? s.artifactCacheFull(turn, art) : false;

      return Padding(
        padding: const EdgeInsets.fromLTRB(14, 0, 14, 14),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 8,
          children: [
            Row(
              spacing: 6,
              children: [
                if (badge != null)
                  Container(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 5,
                      vertical: 2,
                    ),
                    decoration: BoxDecoration(
                      color: p.active,
                      borderRadius: BorderRadius.circular(4),
                    ),
                    child: Text(
                      badge,
                      style: FlintText.style(
                        size: 10,
                        weight: FontWeight.w600,
                        color: p.fg,
                        monospace: true,
                      ),
                    ),
                  ),
                Expanded(
                  child: Tooltip(
                    message: widget.preview.path ?? widget.preview.title,
                    child: Text(
                      widget.preview.title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: FlintText.style(
                        size: 13,
                        weight: FontWeight.w600,
                        color: p.fg,
                        monospace: true,
                      ),
                    ),
                  ),
                ),
                if (cleanPath != null &&
                    cleanPath.isNotEmpty &&
                    widget.onRequestFileChange != null)
                  FlintButton(
                    size: FlintButtonSize.toolbar,
                    icon: FlintGlyph.quote,
                    tooltip: '针对此文件提要求',
                    onPressed: () => widget.onRequestFileChange!(cleanPath),
                  ),
                if (!widget.preview.isCommand)
                  FlintButton(
                    size: FlintButtonSize.toolbar,
                    icon: _copied ? FlintGlyph.check : FlintGlyph.copy,
                    tooltip: _copied ? '已复制' : '复制全文',
                    onPressed: _copy,
                  ),
              ],
            ),
            Expanded(
              child: widget.preview.isCommand
                  ? _TerminalLog(
                      key: const ValueKey('inspector-command-output'),
                      lines: text
                          .split('\n')
                          .map(_displayLine)
                          .toList(growable: false),
                      dropped: false,
                    )
                  : ClipRRect(
                      borderRadius: BorderRadius.circular(10),
                      child: ColoredBox(
                        color: p.surface,
                        child: widget.preview.isDiff
                            ? FlintDiffView(
                                text: text,
                                maxHeight: double.infinity,
                              )
                            : SelectionArea(
                                child: SingleChildScrollView(
                                  padding: const EdgeInsets.symmetric(
                                    vertical: 12,
                                  ),
                                  child: Align(
                                    alignment: Alignment.topLeft,
                                    child: buildFlintCodeBody(
                                      context: context,
                                      text: text,
                                      languageHint: widget.preview.languageHint,
                                      fontSize: 13,
                                    ),
                                  ),
                                ),
                              ),
                      ),
                    ),
            ),
            if (isExternal && (!complete && !full || _loadError != null))
              Row(
                spacing: 8,
                children: [
                  if (_loadError != null)
                    Expanded(
                      child: Text(
                        _loadError!,
                        style: FlintText.style(size: 12, color: p.dangerFg),
                      ),
                    )
                  else
                    const Spacer(),
                  if (!complete && !full)
                    FlintButton(
                      size: FlintButtonSize.toolbar,
                      label: _loadingMore ? '读取中…' : '继续读取更多内容',
                      tonal: true,
                      onPressed: _loadingMore ? null : _loadMore,
                    ),
                ],
              ),
          ],
        ),
      );
    }

    if (s == null) return buildBody();
    return ListenableBuilder(
      listenable: s.artifactRevision,
      builder: (context, _) => buildBody(),
    );
  }
}
