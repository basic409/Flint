import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import '../ipc/history_pipe.dart';
import 'markdown.dart';
import 'primitives.dart';
import 'tokens.dart';

const _edgeMotion = Duration(milliseconds: 140);

/// Keep the shared button's sizing, keyboard handling and menu anchor intact.
/// The extra paint is inside the hit target and never changes its padding.
class InspectorControls extends StatelessWidget {
  const InspectorControls({super.key, required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context) => TextButtonTheme(
    data: const TextButtonThemeData(
      style: ButtonStyle(
        splashFactory: NoSplash.splashFactory,
        overlayColor: WidgetStatePropertyAll(Colors.transparent),
        surfaceTintColor: WidgetStatePropertyAll(Colors.transparent),
        shadowColor: WidgetStatePropertyAll(Colors.transparent),
        elevation: WidgetStatePropertyAll(0),
        backgroundBuilder: _buttonLayer,
      ),
    ),
    child: child,
  );

  static Widget _buttonLayer(
    BuildContext context,
    Set<WidgetState> states,
    Widget? child,
  ) {
    final enabled = !states.contains(WidgetState.disabled);
    return _edge(
      context,
      focused: enabled && states.contains(WidgetState.focused),
      hovered: enabled && states.contains(WidgetState.hovered),
      child: child!,
    );
  }
}

Widget _edge(
  BuildContext context, {
  required bool focused,
  required bool hovered,
  required Widget child,
  Color? cardColor,
}) {
  final p = FlintPalette.of(context);
  final card = cardColor != null;
  final radius = BorderRadius.circular(card ? 10 : FlintButtonSize.radius);
  final base = Theme.of(context).brightness == Brightness.dark
      ? Colors.white
      : Colors.black;
  final stroke = focused
      ? base.withValues(alpha: 0.48)
      : hovered
      ? base.withValues(alpha: 0.19)
      : card
      ? p.divider
      : Colors.transparent;
  final decoration = BoxDecoration(
    color: cardColor,
    borderRadius: radius,
    border: Border.all(color: stroke),
  );
  return ClipRRect(
    borderRadius: radius,
    child: AnimatedContainer(
      duration: FlintMotion.resolve(context, _edgeMotion),
      curve: FlintMotion.easeOut,
      decoration: card ? decoration : null,
      foregroundDecoration: card ? null : decoration,
      child: child,
    ),
  );
}

/// Fields and cards have no Material button state. Observe their descendants
/// without inserting an extra stop in the keyboard traversal order.
class InspectorFrame extends StatefulWidget {
  const InspectorFrame({super.key, this.cardColor, required this.child});

  final Color? cardColor;
  final Widget child;

  @override
  State<InspectorFrame> createState() => _InspectorFrameState();
}

class _InspectorFrameState extends State<InspectorFrame> {
  bool _hovered = false;
  bool _focused = false;

  @override
  Widget build(BuildContext context) => MouseRegion(
    onEnter: (_) => setState(() => _hovered = true),
    onExit: (_) => setState(() => _hovered = false),
    child: Focus(
      canRequestFocus: false,
      includeSemantics: false,
      onFocusChange: (value) => setState(() => _focused = value),
      child: _edge(
        context,
        focused: _focused && widget.cardColor == null,
        hovered: _hovered,
        cardColor: widget.cardColor,
        child: widget.child,
      ),
    ),
  );
}

/// Full-width, keyboard-operable hit area for file names and diffs.
class InspectorRow extends StatelessWidget {
  const InspectorRow({
    super.key,
    required this.onPressed,
    required this.child,
    this.tonal = false,
  });

  final VoidCallback? onPressed;
  final Widget child;
  final bool tonal;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return TextButton(
      style:
          TextButton.styleFrom(
            alignment: Alignment.centerLeft,
            enabledMouseCursor: SystemMouseCursors.click,
            disabledMouseCursor: SystemMouseCursors.basic,
            padding: EdgeInsets.zero,
            minimumSize: const Size(0, 30),
            tapTargetSize: MaterialTapTargetSize.shrinkWrap,
            animationDuration: FlintMotion.resolve(context, _edgeMotion),
            shape: RoundedRectangleBorder(
              borderRadius: BorderRadius.circular(FlintButtonSize.radius),
            ),
          ).copyWith(
            backgroundColor: WidgetStateProperty.resolveWith((states) {
              if (states.contains(WidgetState.disabled)) {
                return Colors.transparent;
              }
              if (states.contains(WidgetState.pressed)) return p.pressed;
              if (states.contains(WidgetState.hovered) ||
                  states.contains(WidgetState.focused)) {
                return p.hover;
              }
              return tonal ? p.elevated : Colors.transparent;
            }),
          ),
      onPressed: onPressed,
      child: child,
    );
  }
}

typedef WorktreeSessionOpener = Future<void> Function(
  String sessionId,
  ChatSession? created,
  bool openGit,
);

/// The inspector scopes each instance to a visible workspace and session.
class WorktreeCockpit extends StatefulWidget {
  const WorktreeCockpit({
    super.key,
    required this.workspaceId,
    this.command,
    this.openPipe,
    this.onSession,
    this.onMerged,
    this.workspaceRunning = false,
  });

  final int workspaceId;
  final Future<DesktopReply> Function(DesktopCommand)? command;
  final HistoryPipeOpener? openPipe;
  final WorktreeSessionOpener? onSession;
  final VoidCallback? onMerged;
  final bool workspaceRunning;

  @override
  State<WorktreeCockpit> createState() => _WorktreeCockpitState();
}

typedef _PruneRow = ({
  String branch,
  WorkspaceWorktree? tree,
  PruneStatus status,
});

class _WorktreeCockpitState extends State<WorktreeCockpit> {
  static const _searchThreshold = 4;
  final _resultHeading = GlobalKey();
  final _search = TextEditingController();
  final _searchFocus = FocusNode();
  String _query = '';
  String? _copied;
  Timer? _copyTimer;
  static final _taskRef = RegExp(r'^flint/task-([0-9a-f]{6})[0-9a-f]{18}$');
  final _latest = <String, (WorktreeStats, MergeCheck)>{};
  List<WorkspaceWorktree> _trees = const [];
  (String, String)? _target;
  DesktopReplyWorktreeMergePreflight? _check;
  bool _expanded = false;
  List<_PruneRow>? _preview;
  DesktopReviewSession? _pipe;
  DesktopReplyGitApproval? _approval;
  DesktopReplyWorktreeFileDiff? _diff;
  MergeStrategy _strategy = MergeStrategy.merge;
  String? _progress;
  static const _creating = '正在创建';
  String? _error;
  String? _notice;

  @override
  void initState() {
    super.initState();
    _search.addListener(_filter);
    _refresh();
  }

  void _filter() {
    final next = _search.text.trim().toLowerCase();
    if (next != _query) setState(() => _query = next);
  }

  @override
  void dispose() {
    _copyTimer?.cancel();
    _search.dispose();
    _searchFocus.dispose();
    unawaited(_closePipe());
    super.dispose();
  }

  Future<void> _closePipe() async {
    final pipe = _pipe;
    _pipe = null;
    _approval = null;
    try {
      await pipe?.close();
    } on Object {
      // A disconnected peer has already invalidated its approval.
    }
  }

  Future<DesktopReply> _read(DesktopCommand command) async {
    final reply = await (widget.command ?? HistoryPipe.command)(command);
    if (!mounted) throw const PipeDisconnected();
    return reply;
  }

  Future<void> _run(String progress, Future<void> Function() action) async {
    if (_progress != null) return;
    setState(() {
      _progress = progress;
      _error = _notice = null;
    });
    try {
      await action();
    } on BackendErrorRejected catch (e) {
      _error = e.reason;
    } on Object {
      _error = '未能确认操作结果，请刷新后核对工作树状态。';
    } finally {
      if (mounted) {
        setState(() {
          _progress = null;
          // Never offer a rejected or mismatched candidate for another try.
          if (_error != null) _preview = null;
        });
      }
    }
  }

  void _refresh() => unawaited(_run('正在读取工作树', _load));

  // Empty pages can still have a cursor when a checkout has disappeared.
  Future<List<T>> _pages<T>(
    String Function(T) branch,
    Future<(List<T>, String?)> Function(String?) fetch,
  ) async {
    final rows = <T>[];
    final branches = <String>{};
    final cursors = <String>{};
    String? after;
    do {
      final (items, next) = await fetch(after);
      if (next != null && !cursors.add(next)) throw const FormatException();
      for (final item in items) {
        if (!branches.add(branch(item))) throw const FormatException();
        rows.add(item);
      }
      after = next;
    } while (mounted && after != null);
    return rows;
  }

  Future<void> _load() async {
    (String, String)? target;
    _check = null;
    _trees = const [];
    _target = null;
    _latest.clear();
    _trees = await _pages<WorkspaceWorktree>((t) => t.branch, (after) async {
      final page = await _read(
        DesktopCommandListWorkspaceWorktrees(
          workspaceId: widget.workspaceId,
          after: after,
        ),
      );
      if (page is! DesktopReplyWorkspaceWorktrees ||
          page.workspaceId != widget.workspaceId) {
        throw const FormatException();
      }
      final base = (page.targetBranch, page.targetHead);
      target ??= base;
      if (base != target) throw const FormatException();
      return (page.worktrees, page.nextAfter);
    });
    _target = target;
    if (mounted && _trees.length < _searchThreshold) _search.clear();
  }

  Future<void> _create() async {
    final result = await _read(
      DesktopCommandCreateWorktreeSession(
        workspaceId: widget.workspaceId,
        baseBranch: _target?.$1,
      ),
    );
    if (result is! DesktopReplyCreated ||
        result.session.workspaceId != widget.workspaceId ||
        result.session.sessionId.trim().isEmpty) {
      throw const FormatException();
    }
    await widget.onSession?.call(
      result.session.sessionId,
      result.session,
      false,
    );
    if (mounted && widget.onSession == null) await _load();
  }

  void _open(String id, {bool git = false}) {
    final open = widget.onSession;
    if (open != null) unawaited(_run('正在打开会话', () => open(id, null, git)));
  }

  Future<void> _showDiff(String path) async {
    final check = _check!;
    final reply = await _read(
      DesktopCommandWorktreeFileDiff(
        workspaceId: widget.workspaceId,
        sessionId: check.sessionId,
        turnId: check.turnId,
        sourceHead: check.stats.head,
        targetBranch: check.targetBranch,
        targetHead: check.targetHead,
        path: path,
      ),
    );
    if (reply is! DesktopReplyWorktreeFileDiff ||
        reply.sessionId != check.sessionId ||
        reply.turnId != check.turnId ||
        reply.path != path) {
      throw const FormatException();
    }
    _diff = reply;
  }

  Future<void> _preflight(WorkspaceWorktree tree) async {
    _strategy = MergeStrategy.merge;
    _check = null;
    final reply = await _read(
      DesktopCommandPreflightMergeWorktree(
        workspaceId: widget.workspaceId,
        sessionId: tree.sessionId!,
        turnId: tree.turnId!,
      ),
    );
    if (reply is! DesktopReplyWorktreeMergePreflight ||
        reply.workspaceId != widget.workspaceId ||
        reply.branch != tree.branch ||
        reply.sessionId != tree.sessionId ||
        reply.turnId != tree.turnId) {
      throw const FormatException();
    }
    if (_target != (reply.targetBranch, reply.targetHead)) {
      _error = '默认分支已更新，请刷新后重新预检。';
      return;
    }
    _check = reply;
    _expanded = true;
    _latest[tree.branch] = (reply.stats, reply.mergeCheck);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      final heading = _resultHeading.currentContext;
      if (heading != null) {
        Scrollable.ensureVisible(
          heading,
          duration: FlintMotion.resolve(heading, FlintMotion.normal),
          curve: FlintMotion.easeOut,
          alignmentPolicy: ScrollPositionAlignmentPolicy.keepVisibleAtEnd,
        );
      }
    });
  }

  Future<void> _dryRun() async {
    final rows = await _pages<PruneCandidate>((c) => c.branch, (after) async {
      final reply = await _read(
        DesktopCommandPruneStaleWorktrees(
          workspaceId: widget.workspaceId,
          dryRun: true,
          after: after,
        ),
      );
      if (reply is! DesktopReplyWorktreePrunePreview ||
          !reply.dryRun ||
          reply.workspaceId != widget.workspaceId) {
        throw const FormatException();
      }
      return (reply.candidates, reply.nextAfter);
    });
    final inventory = {for (final tree in _trees) tree.branch: tree};
    _preview = [
      for (final item in rows) _pruneRow(item, inventory[item.branch]),
    ];
  }

  // A newer preview may veto a checkout, never override a known protection.
  _PruneRow _pruneRow(PruneCandidate item, WorkspaceWorktree? tree) {
    var status = item.status;
    if (status == PruneStatus.eligible) {
      if (tree == null ||
          tree.sessionId != item.sessionId ||
          tree.turnId != item.turnId) {
        status = PruneStatus.unverified;
      } else if (tree.active) {
        status = PruneStatus.active;
      } else if ((_stats(tree)?.dirtyFiles ?? 0) > 0) {
        status = PruneStatus.dirty;
      }
    }
    return (branch: item.branch, tree: tree, status: status);
  }

  WorktreeStats? _stats(WorkspaceWorktree tree) =>
      _latest[tree.branch]?.$1 ?? tree.stats;

  // dryRun: false requests a single-use ticket. Only ResolveGit on this
  // same connection can authorize removal of the reviewed directory.
  Future<void> _propose(_PruneRow candidate) async {
    final tree = candidate.tree;
    if (candidate.status != PruneStatus.eligible || tree == null) return;
    final pipe = await DesktopReviewSession.open(
      command: widget.command,
      openPipe: widget.openPipe,
    );
    if (!mounted) return pipe.close();
    _pipe = pipe;
    try {
      final reply = await pipe.send(
        DesktopCommandPruneStaleWorktrees(
          workspaceId: widget.workspaceId,
          dryRun: false,
          branch: candidate.branch,
        ),
      );
      if (!mounted) return;
      final head = _stats(tree)?.head;
      if (reply is! DesktopReplyGitApproval ||
          reply.operation != 'git_discard' ||
          reply.requestId.trim().isEmpty ||
          reply.target.trim().isEmpty ||
          reply.arguments.length != 4 ||
          reply.arguments[0] !=
              (tree.sessionId ?? 'workspace-${widget.workspaceId}') ||
          reply.arguments[1] != (tree.turnId ?? tree.branch) ||
          reply.arguments[2] != tree.branch ||
          reply.arguments[3].isEmpty ||
          (head != null && reply.arguments[3] != head)) {
        _error = '审批内容与工作树不符，请刷新后重新预览。';
        return;
      }
      _approval = reply;
    } finally {
      if (_approval == null) await _closePipe();
    }
  }

  Future<void> _merge(DesktopReplyWorktreeMergePreflight check) async {
    final pipe = await DesktopReviewSession.open(
      command: widget.command,
      openPipe: widget.openPipe,
    );
    if (!mounted) return pipe.close();
    _pipe = pipe;
    try {
      final stats = check.stats;
      final reply = await pipe.send(
        DesktopCommandMergeWorktreeBack(
          workspaceId: widget.workspaceId,
          sessionId: check.sessionId,
          turnId: check.turnId,
          targetBranch: check.targetBranch,
          targetHead: check.targetHead,
          sourceHead: stats.head,
          strategy: _strategy,
        ),
      );
      if (!mounted) return;
      final expected = [
        check.sessionId,
        check.turnId,
        check.branch,
        stats.head,
        check.targetBranch,
        check.targetHead,
        _strategy == MergeStrategy.squash ? 'Squash' : 'Merge',
        '${stats.ahead}',
        '${check.files.length}',
        '${stats.insertions}',
        '${stats.deletions}',
        for (final file in check.files) file.path,
      ];
      if (reply is! DesktopReplyGitApproval ||
          reply.operation != 'git_merge' ||
          reply.requestId.trim().isEmpty ||
          reply.target.trim().isEmpty ||
          reply.arguments.length != expected.length ||
          expected.asMap().entries.any(
            (e) => reply.arguments[e.key] != e.value,
          ) ||
          reply.commits.length != stats.ahead ||
          !reply.commits.any((c) => c.hash == stats.head)) {
        throw const FormatException();
      }
      _approval = reply;
    } finally {
      if (_approval == null) {
        _check = null;
        await _closePipe();
      }
    }
  }

  Future<void> _resolve(bool approved) async {
    final approval = _approval!;
    try {
      final result = await _pipe!.send(
        DesktopCommandResolveGit(
          requestId: approval.requestId,
          approved: approved,
        ),
      );
      if (!approved || !mounted) return;
      final merge = approval.operation == 'git_merge';
      if (result is! DesktopReplyGitResult ||
          result.operation != approval.operation ||
          (merge
              ? result.head.isEmpty || result.head == approval.arguments[5]
              : result.head != approval.arguments[3])) {
        throw const FormatException();
      }
      if (merge) {
        _notice = '已合入 ${approval.arguments[4]}，任务分支已保留。';
        widget.onMerged?.call();
      } else {
        _notice = '已清理工作树，分支和提交已保留。';
      }
    } finally {
      await _closePipe();
      if (approved && mounted) {
        _preview = null;
        await _load();
      }
    }
  }

  @override
  Widget build(BuildContext context) => InspectorControls(child: _content());

  Widget _content() {
    final p = FlintPalette.of(context);
    final preview = _preview;
    final approval = _approval;
    final idle = _progress == null;
    if (_diff case final file?) {
      return FlintFadeIn(
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 12),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 10,
            children: [
              Row(
                children: [
                  FlintButton(
                    size: FlintButtonSize.compact,
                    icon: FlintGlyph.arrowLeft,
                    tooltip: '返回合并预检',
                    onPressed: () => setState(() => _diff = null),
                  ),
                  Expanded(child: _title('Git Diff · ${file.path}')),
                ],
              ),
              Text(
                _check!.conflicts.contains(file.path)
                    ? '${_check!.targetBranch} 与任务文件对比'
                    : '合并基准与任务文件对比',
                style: FlintText.style(size: 12, color: p.muted),
              ),
              Expanded(
                child: file.diff.isEmpty
                    ? const Center(child: Text('文件内容相同'))
                    : FlintDiffView(
                        text: file.diff,
                        includeHeaders: true,
                        maxHeight: double.infinity,
                      ),
              ),
            ],
          ),
        ),
      );
    }
    final eligible =
        preview?.where((c) => c.status == PruneStatus.eligible).length ?? 0;
    return DefaultTextStyle(
      style: FlintText.style(size: 12, color: p.muted, height: 1.5),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (approval == null) ...[
              Row(
                spacing: 4,
                children: [
                  Expanded(
                    child: _title(
                      preview == null ? '受管工作树 · ${_trees.length}' : '清理预览',
                    ),
                  ),
                  if (preview == null) ...[
                    FlintButton(
                      size: FlintButtonSize.compact,
                      label: '清理预览',
                      onPressed: idle && _trees.isNotEmpty
                          ? () => _run('正在检查清理条件', _dryRun)
                          : null,
                    ),
                    FlintButton(
                      size: FlintButtonSize.compact,
                      icon: FlintGlyph.refresh,
                      tooltip: '刷新工作树',
                      onPressed: idle ? _refresh : null,
                    ),
                  ] else
                    FlintButton(
                      size: FlintButtonSize.compact,
                      label: '返回',
                      icon: FlintGlyph.arrowLeft,
                      onPressed: idle
                          ? () => setState(() {
                              _preview = null;
                              _error = null;
                            })
                          : null,
                    ),
                ],
              ),
              if (preview == null) ...[
                const SizedBox(height: 6),
                Row(
                  spacing: 6,
                  children: [
                    Expanded(
                      child: !idle && _progress != _creating
                          ? _busy()
                          : Text(
                              _target == null ? '' : '默认分支  ${_target!.$1}',
                              maxLines: 2,
                              overflow: TextOverflow.ellipsis,
                            ),
                    ),
                    _action(
                      pending: _progress == _creating,
                      button: FlintButton(
                        size: FlintButtonSize.compact,
                        primary: true,
                        icon: FlintGlyph.plus,
                        label: '新建隔离任务',
                        onPressed: idle && _target != null
                            ? () => _run(_creating, _create)
                            : null,
                      ),
                    ),
                  ],
                ),
              ] else if (!idle)
                _busy()
              else
                Text('可清理 $eligible · 已跳过 ${preview.length - eligible}'),
              const SizedBox(height: 12),
              if (preview == null && _trees.length >= _searchThreshold) ...[
                _searchField(),
                const SizedBox(height: 10),
              ],
            ],
            if ((_error ?? _notice) case final message?)
              Padding(
                padding: const EdgeInsets.only(bottom: 10),
                child: Text(
                  message,
                  maxLines: 4,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    color: _error != null ? p.dangerFg : p.diffAddFg,
                  ),
                ),
              ),
            Expanded(
              child: approval == null ? _list(idle) : _review(approval, idle),
            ),
          ],
        ),
      ),
    );
  }

  Widget _searchField() {
    // Dense inputs lay out the prefix and hint against the content height.
    // Fill the toolbar symmetrically, including before the clear button appears.
    const size = 13.0;
    final scaled = MediaQuery.textScalerOf(context).scale(size);
    final lineHeight = (scaled * 1.5).round();
    final space = FlintButtonSize.toolbar.height - lineHeight;
    return InspectorFrame(
      child: FlintField(
        controller: _search,
        focusNode: _searchFocus,
        prefix: FlintGlyph.search,
        hint: '搜索任务或分支',
        clearable: true,
        onRail: true,
        toolbar: true,
        fontSize: size,
        padding: EdgeInsets.symmetric(
          horizontal: 12,
          vertical: space > 0 ? space / 2 : 0,
        ),
      ),
    );
  }

  Widget _list(bool idle) {
    final preview = _preview;
    final trees = preview != null || _query.isEmpty
        ? _trees
        : _trees
              .where(
                (tree) =>
                    (tree.title ?? '').toLowerCase().contains(_query) ||
                    tree.branch.toLowerCase().contains(_query) ||
                    (_shortBranch(tree.branch)?.contains(_query) ?? false),
              )
              .toList();
    final count = preview?.length ?? trees.length;
    if (count == 0 && idle && _error == null) {
      if (preview == null && _query.isNotEmpty) {
        return const Center(child: Text('没有匹配的任务或分支'));
      }
      return Center(
        child: Text(preview == null ? '当前工作区暂无受管工作树' : '暂无可清理的工作树'),
      );
    }
    return FlintSlideSwitch(
      direction: preview == null ? -1 : 1,
      child: ListView.separated(
        key: ValueKey(preview != null),
        padding: const EdgeInsets.only(bottom: 12),
        itemCount: count,
        separatorBuilder: (_, _) => const SizedBox(height: 8),
        itemBuilder: (_, i) => KeyedSubtree(
          key: ValueKey(preview == null ? trees[i].branch : preview[i].branch),
          child: preview == null
              ? _tree(trees[i], idle)
              : _candidate(preview[i], idle),
        ),
      ),
    );
  }

  Widget _title(String text) => Text(
    text,
    maxLines: 2,
    overflow: TextOverflow.ellipsis,
    style: FlintText.style(
      weight: FontWeight.w600,
      color: FlintPalette.of(context).fg,
    ),
  );

  // Keep the original footprint while an operation owns its single flight.
  Widget _action({required bool pending, required Widget button}) {
    if (!pending) return button;
    return Stack(
      children: [
        Visibility.maintain(visible: false, child: button),
        Positioned.fill(
          child: ClipRRect(
            borderRadius: BorderRadius.circular(FlintButtonSize.radius),
            child: ColoredBox(
              color: FlintPalette.of(context).active,
              child: Center(child: _busy()),
            ),
          ),
        ),
      ],
    );
  }

  Widget _busy() => Semantics(
    liveRegion: true,
    child: Row(
      mainAxisSize: MainAxisSize.min,
      spacing: 6,
      children: [
        const FlintSpinner(size: 12),
        Flexible(
          child: Text(_progress!, maxLines: 2, overflow: TextOverflow.ellipsis),
        ),
      ],
    ),
  );

  Widget _tree(WorkspaceWorktree tree, bool idle) {
    final p = FlintPalette.of(context);
    final check = _check?.branch == tree.branch ? _check : null;
    final expanded = check != null && _expanded;
    final (stats, status) =
        _latest[tree.branch] ?? (tree.stats, tree.mergeCheck);
    final canCheck = tree.sessionId != null && tree.turnId != null;
    final title = tree.title?.trim();
    final session = tree.sessionId;
    final open = idle && session != null && widget.onSession != null
        ? () => _open(session)
        : null;
    final card = _card([
      Row(
        spacing: 6,
        children: [
          Expanded(
            child: _title(
              title != null && title.isNotEmpty && title != '新对话'
                  ? title
                  : session == null
                  ? '会话已删除'
                  : '新隔离任务',
            ),
          ),
          if (tree.active)
            DecoratedBox(
              decoration: BoxDecoration(
                color: p.diffAddFg,
                shape: BoxShape.circle,
              ),
              child: const SizedBox.square(dimension: 6),
            ),
          Text(
            tree.active ? '运行中' : '空闲',
            style: TextStyle(color: tree.active ? p.diffAddFg : p.muted),
          ),
        ],
      ),
      Wrap(
        spacing: 6,
        runSpacing: 4,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          _branch(tree.branch),
          if (session != null && widget.onSession != null)
            FlintButton(
              size: FlintButtonSize.compact,
              label: '打开会话',
              trailingIcon: FlintGlyph.chevronRight,
              onPressed: open,
            ),
        ],
      ),
      if (stats != null)
        Wrap(
          spacing: 12,
          runSpacing: 4,
          children: [
            Text('未提交 ${stats.dirtyFiles} 个文件'),
            Text('领先 ${stats.ahead}'),
            Text('落后 ${stats.behind}'),
          ],
        )
      else
        const Text('暂无变更统计'),
      SizedBox(
        width: double.infinity,
        child: Wrap(
          alignment: WrapAlignment.spaceBetween,
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: 8,
          runSpacing: 4,
          children: [
            if (stats != null) _delta(stats.insertions, stats.deletions),
            if (!expanded && status == MergeCheck.conflicts)
              Text('有冲突', style: TextStyle(color: p.diffDelFg)),
            if (!canCheck)
              Text(session == null ? '缺少会话，无法预检' : '等待首轮任务')
            else
              FlintButton(
                size: FlintButtonSize.compact,
                tonal: true,
                label: expanded ? '收起预检' : '合并预检',
                tooltip: '只读检查与默认分支的合并冲突',
                onPressed: !idle
                    ? null
                    : expanded
                    ? () => setState(() => _expanded = false)
                    : () => _run('正在预检合并', () => _preflight(tree)),
              ),
          ],
        ),
      ),
      FlintAccordion(
        expanded: expanded,
        child: check == null
            ? const SizedBox.shrink()
            : SelectionArea(child: _details(check, tree.active, idle)),
      ),
    ]);
    return MouseRegion(
      cursor: open == null ? MouseCursor.defer : SystemMouseCursors.click,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: open,
        child: card,
      ),
    );
  }

  String? _shortBranch(String name) {
    final match = _taskRef.firstMatch(name);
    return match == null ? null : 'task/${match[1]}';
  }

  Future<void> _copy(String name) async {
    try {
      await Clipboard.setData(ClipboardData(text: name));
    } on PlatformException {
      if (mounted) setState(() => _error = '复制分支名失败，请重试。');
      return;
    }
    if (!mounted) return;
    _copyTimer?.cancel();
    setState(() => _copied = name);
    _copyTimer = Timer(const Duration(milliseconds: 1400), () {
      setState(() => _copied = null);
    });
  }

  Widget _branch(String name) {
    final short = _shortBranch(name);
    if (short == null) {
      return Text(name, style: FlintText.style(size: 12, monospace: true));
    }
    final copied = _copied == name;
    final duration = FlintMotion.resolve(context, FlintMotion.close);
    final p = FlintPalette.of(context);
    return Tooltip(
      message: name,
      child: InspectorRow(
        tonal: true,
        onPressed: _progress == null ? () => _copy(name) : null,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 8),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            spacing: 6,
            children: [
              FlintIcon(FlintGlyph.branch, size: 14, color: p.muted),
              Flexible(
                child: Stack(
                  alignment: Alignment.center,
                  children: [
                    AnimatedOpacity(
                      opacity: copied ? 0 : 1,
                      duration: duration,
                      child: Text(
                        short,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: FlintText.style(
                          size: 12,
                          monospace: true,
                          color: p.fg,
                        ),
                      ),
                    ),
                    AnimatedSwitcher(
                      duration: duration,
                      child: copied
                          ? Text(
                              '已复制',
                              style: FlintText.style(
                                size: 12,
                                color: p.diffAddFg,
                              ),
                            )
                          : null,
                    ),
                  ],
                ),
              ),
              FlintIcon(
                copied ? FlintGlyph.check : FlintGlyph.copy,
                size: 13,
                color: copied ? p.diffAddFg : p.muted,
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _delta(int added, int removed) {
    final p = FlintPalette.of(context);
    final style = FlintText.style(
      size: 12,
      weight: FontWeight.w500,
      monospace: true,
    );
    return Wrap(
      spacing: 6,
      children: [
        Text('+$added', style: style.copyWith(color: p.diffAddFg)),
        Text('-$removed', style: style.copyWith(color: p.diffDelFg)),
      ],
    );
  }

  Widget _details(
    DesktopReplyWorktreeMergePreflight check,
    bool active,
    bool idle,
  ) {
    final p = FlintPalette.of(context);
    final conflicts = check.conflicts.toSet();
    final changes = {for (final file in check.files) file.path: file};
    final (label, color) = switch (check.mergeCheck) {
      MergeCheck.clean => ('可干净合入', p.diffAddFg),
      MergeCheck.conflicts => ('${conflicts.length} 个冲突文件', p.diffDelFg),
      MergeCheck.unavailable => ('暂时无法判断冲突', p.muted),
    };
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        Text(
          '$label · ${check.targetBranch}',
          key: _resultHeading,
          style: FlintText.style(
            size: 13,
            weight: FontWeight.w600,
            color: color,
          ),
        ),
        if (check.mergeCheck == MergeCheck.clean &&
            conflicts.isEmpty &&
            !active &&
            !widget.workspaceRunning) ...[
          if (check.stats.dirtyFiles > 0)
            FlintButton(
              size: FlintButtonSize.compact,
              tonal: true,
              label: '前往 Git 提交变更',
              onPressed: idle && widget.onSession != null
                  ? () => _open(check.sessionId, git: true)
                  : null,
            )
          else if (check.stats.ahead > 0 && changes.isNotEmpty)
            Wrap(
              spacing: 8,
              runSpacing: 6,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                FlintPopoverMenu(
                  label: _strategy == MergeStrategy.merge ? 'Merge' : 'Squash',
                  options: const ['保留历史 · Merge', '压缩提交 · Squash'],
                  index: _strategy == MergeStrategy.merge ? 0 : 1,
                  compact: true,
                  onSelected: !idle
                      ? null
                      : (i) => setState(
                          () => _strategy = i == 0
                              ? MergeStrategy.merge
                              : MergeStrategy.squash,
                        ),
                ),
                FlintButton(
                  size: FlintButtonSize.compact,
                  primary: true,
                  icon: FlintGlyph.shield,
                  label: '合入 ${check.targetBranch}',
                  tooltip: '核对合入内容并申请一次性审批',
                  onPressed: idle
                      ? () => _run('正在核验合入条件', () => _merge(check))
                      : null,
                ),
              ],
            )
          else
            const Text('没有需要合入的新变更'),
        ],
        for (final path in conflicts) _file(path, changes[path], p.diffDelFg),
        if (changes.keys.any((path) => !conflicts.contains(path))) ...[
          Text(conflicts.isEmpty ? '变更文件' : '其他变更'),
          for (final file in changes.values)
            if (!conflicts.contains(file.path)) _file(file.path, file, p.fg),
        ],
      ],
    );
  }

  Widget _file(String path, MergeFile? file, Color color) => InspectorRow(
    onPressed: _progress != null
        ? null
        : () => _run('正在读取文件差异', () => _showDiff(path)),
    child: Padding(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 4),
      child: Row(
        spacing: 6,
        children: [
          FlintIcon(FlintGlyph.diff, size: 14, color: color),
          Expanded(
            child: Text(
              path,
              style: FlintText.style(size: 12, color: color, monospace: true),
            ),
          ),
          if (file != null)
            if (file.insertions != null && file.deletions != null)
              ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 80),
                child: _delta(file.insertions!, file.deletions!),
              )
            else
              const Text('二进制文件'),
          FlintIcon(
            FlintGlyph.chevronRight,
            size: 12,
            color: FlintPalette.of(context).muted,
          ),
        ],
      ),
    ),
  );

  Widget _candidate(_PruneRow item, bool idle) {
    final title = item.tree?.title?.trim();
    final p = FlintPalette.of(context);
    final reason = switch (item.status) {
      PruneStatus.eligible => null,
      PruneStatus.active => '会话正在运行',
      PruneStatus.dirty => '含未提交、未跟踪或忽略文件',
      PruneStatus.incomplete => '任务尚未完成',
      PruneStatus.locked => '工作树已锁定或 Git 操作未完成',
      PruneStatus.unverified => '无法验证工作树身份',
    };
    return _card([
      if (title != null && title.isNotEmpty) _title(title),
      _branch(item.branch),
      if (reason != null)
        Row(
          spacing: 6,
          children: [
            const FlintIcon(FlintGlyph.shield, size: 14),
            Expanded(
              child: Text('已跳过 · $reason', style: TextStyle(color: p.fg)),
            ),
          ],
        )
      else
        FlintButton(
          size: FlintButtonSize.compact,
          label: '核对清理项',
          tonal: true,
          onPressed: idle ? () => _run('正在核对工作树', () => _propose(item)) : null,
        ),
    ]);
  }

  Widget _review(DesktopReplyGitApproval approval, bool idle) {
    final merge = approval.operation == 'git_merge';
    final args = approval.arguments;
    final p = FlintPalette.of(context);
    return FlintFadeIn(
      child: ListView(
        children: [
          _card([
            _title(merge ? '审批合入 · ${args[4]}' : '确认清理工作树？'),
            if (merge) ...[
              Text(
                '${args[2]} → ${args[4]}',
                style: FlintText.style(size: 12, monospace: true, color: p.fg),
              ),
              Text('${args[6]} · ${args[7]} 个提交 · ${args[8]} 个文件'),
              _delta(int.parse(args[9]), int.parse(args[10])),
              Text('来源提交  ${args[3]}'),
              Text('目标提交  ${args[5]}'),
              for (final commit in approval.commits)
                Text('${commit.hash}  ${commit.subject}'),
              for (final path in args.skip(11)) Text(path),
            ] else
              _branch(args[2]),
            Text(
              approval.target,
              style: FlintText.style(size: 12, monospace: true, color: p.fg),
            ),
            Text(approval.impact),
            Text(approval.risk, style: TextStyle(color: p.dangerFg)),
            _action(
              pending: !idle,
              button: Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  FlintButton(
                    label: '取消',
                    tonal: true,
                    onPressed: idle
                        ? () => _run('正在取消', () => _resolve(false))
                        : null,
                  ),
                  FlintButton(
                    label: merge ? '批准并合入' : '确认清理',
                    primary: merge,
                    danger: !merge,
                    onPressed: idle
                        ? () => _run(
                            merge ? '正在合入' : '正在清理工作树',
                            () => _resolve(true),
                          )
                        : null,
                  ),
                ],
              ),
            ),
          ], spacing: 12),
        ],
      ),
    );
  }

  Widget _card(List<Widget> children, {double spacing = 6}) {
    final p = FlintPalette.of(context);
    return InspectorFrame(
      cardColor: Theme.of(context).brightness == Brightness.dark
          ? p.surface
          : p.bg,
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: spacing,
          children: children,
        ),
      ),
    );
  }
}
