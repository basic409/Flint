import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import '../ipc/history_pipe.dart';
import 'primitives.dart';
import 'tokens.dart';

/// The inspector scopes each instance to a visible workspace and session.
class WorktreeCockpit extends StatefulWidget {
  const WorktreeCockpit({
    super.key,
    required this.workspaceId,
    this.command,
    this.openPipe,
  });

  final int workspaceId;
  final Future<DesktopReply> Function(DesktopCommand)? command;
  final HistoryPipeOpener? openPipe;

  @override
  State<WorktreeCockpit> createState() => _WorktreeCockpitState();
}

typedef _PruneRow = ({
  String branch,
  WorkspaceWorktree? tree,
  PruneStatus status,
});

class _WorktreeCockpitState extends State<WorktreeCockpit> {
  final _resultHeading = GlobalKey();
  final _latest = <String, (WorktreeStats, MergeCheck)>{};
  List<WorkspaceWorktree> _trees = const [];
  (String, String)? _target;
  DesktopReplyWorktreeMergePreflight? _check;
  List<_PruneRow>? _preview;
  DesktopReviewSession? _pipe;
  DesktopReplyGitApproval? _approval;
  String? _progress;
  String? _error;
  String? _notice;

  @override
  void initState() {
    super.initState();
    _refresh();
  }

  @override
  void dispose() {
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
  }

  Future<void> _preflight(WorkspaceWorktree tree) async {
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
      if (result is! DesktopReplyGitResult ||
          result.operation != approval.operation ||
          result.head != approval.arguments[3]) {
        throw const FormatException();
      }
      _notice = '已清理工作树，分支和提交已保留。';
    } finally {
      await _closePipe();
      if (approved && mounted) {
        _preview = null;
        await _load();
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final preview = _preview;
    final approval = _approval;
    final idle = _progress == null;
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
              if (!idle)
                _busy()
              else if (preview != null)
                Text('可清理 $eligible · 已跳过 ${preview.length - eligible}')
              else if (_target != null)
                Text(
                  '默认分支  ${_target!.$1}',
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                ),
              const SizedBox(height: 12),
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

  Widget _list(bool idle) {
    final preview = _preview;
    final trees = _trees;
    final count = preview?.length ?? trees.length;
    if (count == 0 && idle && _error == null) {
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
        itemBuilder: (_, i) => preview == null
            ? _tree(trees[i], idle)
            : _candidate(preview[i], idle),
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

  Widget _busy() => Row(
    spacing: 8,
    children: [
      const FlintSpinner(),
      Expanded(child: Text(_progress!)),
    ],
  );

  Widget _tree(WorkspaceWorktree tree, bool idle) {
    final p = FlintPalette.of(context);
    final check = _check?.branch == tree.branch ? _check : null;
    final (stats, status) =
        _latest[tree.branch] ?? (tree.stats, tree.mergeCheck);
    final canCheck = tree.sessionId != null && tree.turnId != null;
    final title = tree.title?.trim();
    return _card([
      Row(
        spacing: 6,
        children: [
          Expanded(
            child: _title(
              title != null && title.isNotEmpty
                  ? title
                  : tree.sessionId ?? '会话已删除',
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
      _branch(tree.branch),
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
            if (check == null && status == MergeCheck.conflicts)
              Text('有冲突', style: TextStyle(color: p.diffDelFg)),
            if (!canCheck)
              const Text('缺少会话，无法预检')
            else
              FlintButton(
                size: FlintButtonSize.compact,
                tonal: true,
                label: check == null ? '合并预检' : '收起预检',
                tooltip: '只读检查与默认分支的合并冲突',
                onPressed: !idle
                    ? null
                    : check != null
                    ? () => setState(() => _check = null)
                    : () => _run('正在预检合并', () => _preflight(tree)),
              ),
          ],
        ),
      ),
      if (check != null)
        FlintFadeIn(child: SelectionArea(child: _details(check))),
    ]);
  }

  Widget _branch(String name) => Row(
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 6,
    children: [
      const Padding(
        padding: EdgeInsets.only(top: 2),
        child: FlintIcon(FlintGlyph.branch, size: 14),
      ),
      Expanded(
        child: Text(name, style: FlintText.style(size: 12, monospace: true)),
      ),
    ],
  );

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

  Widget _details(DesktopReplyWorktreeMergePreflight check) {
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
        for (final path in conflicts) _file(path, changes[path], p.diffDelFg),
        if (changes.keys.any((path) => !conflicts.contains(path))) ...[
          Text(conflicts.isEmpty ? '变更文件' : '其他变更'),
          for (final file in changes.values)
            if (!conflicts.contains(file.path)) _file(file.path, file, p.fg),
        ],
      ],
    );
  }

  Widget _file(String path, MergeFile? file, Color color) => SizedBox(
    width: double.infinity,
    child: Wrap(
      alignment: WrapAlignment.spaceBetween,
      crossAxisAlignment: WrapCrossAlignment.center,
      spacing: 6,
      children: [
        Text(
          path,
          style: FlintText.style(size: 12, color: color, monospace: true),
        ),
        if (file != null)
          if (file.insertions != null && file.deletions != null)
            _delta(file.insertions!, file.deletions!)
          else
            const Text('二进制文件'),
      ],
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
    final p = FlintPalette.of(context);
    return FlintFadeIn(
      child: ListView(
        children: [
          _card([
            _title('确认清理工作树？'),
            _branch(approval.arguments[2]),
            Text(
              approval.target,
              style: FlintText.style(size: 12, monospace: true, color: p.fg),
            ),
            Text(approval.impact),
            Text(approval.risk, style: TextStyle(color: p.dangerFg)),
            if (!idle)
              _busy()
            else
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  FlintButton(
                    label: '取消',
                    tonal: true,
                    onPressed: () => _run('正在取消', () => _resolve(false)),
                  ),
                  FlintButton(
                    label: '确认清理',
                    danger: true,
                    onPressed: () => _run('正在清理工作树', () => _resolve(true)),
                  ),
                ],
              ),
          ], spacing: 12),
        ],
      ),
    );
  }

  Widget _card(List<Widget> children, {double spacing = 6}) {
    final p = FlintPalette.of(context);
    return Container(
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: Theme.of(context).brightness == Brightness.dark
            ? p.surface
            : p.bg,
        borderRadius: BorderRadius.circular(12),
        border: p.hairline,
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: spacing,
        children: children,
      ),
    );
  }
}
