import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import '../ipc/history_pipe.dart';
import 'primitives.dart';
import 'tokens.dart';

/// The inspector mounts one cockpit per visible workspace, even without a chat.
class WorktreeCockpit extends StatefulWidget {
  const WorktreeCockpit({
    super.key,
    required this.workspaceId,
    required this.workspaceRunning,
    this.command,
    this.openPipe,
  });

  final int workspaceId;
  final bool workspaceRunning;
  final Future<DesktopReply> Function(DesktopCommand)? command;
  final HistoryPipeOpener? openPipe;

  @override
  State<WorktreeCockpit> createState() => _WorktreeCockpitState();
}

class _WorktreeCockpitState extends State<WorktreeCockpit> {
  final _resultHeading = GlobalKey();
  final _latest = <String, (WorktreeStats, MergeCheck)>{};
  List<WorkspaceWorktree> _trees = const [];
  String? _target;
  DesktopReplyWorktreeMergePreflight? _check;
  List<PruneCandidate>? _preview;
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
  void didUpdateWidget(WorktreeCockpit oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.workspaceRunning != oldWidget.workspaceRunning &&
        _preview == null) {
      _refresh();
    }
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

  Future<DesktopReply> _read(DesktopCommand command) =>
      (widget.command ?? HistoryPipe.command)(command);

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
      if (mounted) setState(() => _progress = null);
    }
  }

  void _refresh() => unawaited(_run('正在读取工作树', _load));

  // Empty pages can still have a cursor when a checkout has disappeared.
  Future<List<T>> _pages<T>(
    Future<(List<T>, String?)> Function(String?) fetch,
  ) async {
    final rows = <T>[];
    final seen = <String>{};
    String? after;
    do {
      final (items, next) = await fetch(after);
      rows.addAll(items);
      if (next != null && !seen.add(next)) throw const FormatException();
      after = next;
    } while (mounted && after != null);
    return rows;
  }

  Future<void> _load() async {
    DesktopReplyWorkspaceWorktrees? first;
    _check = null;
    _trees = await _pages<WorkspaceWorktree>((after) async {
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
      first ??= page;
      if (page.targetBranch != first!.targetBranch ||
          page.targetHead != first!.targetHead) {
        throw const FormatException();
      }
      return (page.worktrees, page.nextAfter);
    });
    _target = first!.targetBranch;
    _latest.clear();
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
    if (!mounted) return;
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
    _preview = await _pages<PruneCandidate>((after) async {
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
  }

  // dryRun: false requests a single-use ticket. Only ResolveGit on this
  // same connection can authorize removal of the reviewed directory.
  Future<void> _propose(PruneCandidate candidate) async {
    if (candidate.status != PruneStatus.eligible) return;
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
      if (reply is! DesktopReplyGitApproval ||
          reply.operation != 'git_discard' ||
          reply.arguments.length != 4 ||
          reply.arguments[2] != candidate.branch) {
        throw const FormatException();
      }
      _approval = reply;
    } finally {
      if (_approval == null) await _closePipe();
    }
  }

  Future<void> _resolve(bool approved) async {
    try {
      final result = await _pipe!.send(
        DesktopCommandResolveGit(
          requestId: _approval!.requestId,
          approved: approved,
        ),
      );
      if (!approved || !mounted) return;
      if (result is! DesktopReplyGitResult ||
          result.operation != 'git_discard') {
        throw const FormatException();
      }
      _notice = '已清理工作树，分支和提交已保留。';
    } finally {
      await _closePipe();
      if (approved) _preview = null;
    }
    if (mounted) {
      _trees = const [];
      await _load();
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
    final count = preview?.length ?? _trees.length;
    final titles = {
      if (preview != null)
        for (final tree in _trees) tree.branch: tree.title?.trim(),
    };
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
                    child: Text(
                      preview == null ? '受管工作树 · ${_trees.length}' : '清理预览',
                      style: FlintText.style(
                        size: 14,
                        weight: FontWeight.w600,
                        color: p.fg,
                      ),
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
                  '默认分支  $_target',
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
              child: approval != null
                  ? _review(approval, idle)
                  : count == 0 && idle && _error == null
                  ? Center(
                      child: Text(
                        preview == null ? '当前工作区暂无受管工作树' : '暂无可清理的工作树',
                      ),
                    )
                  : FlintSlideSwitch(
                      direction: preview == null ? -1 : 1,
                      child: ListView.builder(
                        key: ValueKey(preview != null),
                        padding: const EdgeInsets.only(bottom: 12),
                        itemCount: count,
                        itemBuilder: (context, i) => Padding(
                          padding: const EdgeInsets.only(bottom: 8),
                          child: _Surface(
                            child: preview == null
                                ? _tree(_trees[i], idle)
                                : _candidate(
                                    preview[i],
                                    titles[preview[i].branch],
                                    idle,
                                  ),
                          ),
                        ),
                      ),
                    ),
            ),
          ],
        ),
      ),
    );
  }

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
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        Row(
          spacing: 6,
          children: [
            Expanded(
              child: Text(
                title != null && title.isNotEmpty
                    ? title
                    : tree.sessionId ?? '会话已删除',
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
                style: FlintText.style(
                  size: 14,
                  color: p.fg,
                  weight: FontWeight.w600,
                ),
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
        if (check != null) FlintFadeIn(child: _details(check)),
      ],
    );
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
    return Wrap(
      spacing: 6,
      children: [
        Text(
          '+$added',
          style: FlintText.style(
            size: 12,
            color: p.diffAddFg,
            weight: FontWeight.w500,
            monospace: true,
          ),
        ),
        Text(
          '-$removed',
          style: FlintText.style(
            size: 12,
            color: p.diffDelFg,
            weight: FontWeight.w500,
            monospace: true,
          ),
        ),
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

  Widget _candidate(PruneCandidate item, String? title, bool idle) {
    final p = FlintPalette.of(context);
    final reason = switch (item.status) {
      PruneStatus.eligible => null,
      PruneStatus.active => '会话正在运行',
      PruneStatus.dirty => '含未提交、未跟踪或忽略文件',
      PruneStatus.incomplete => '任务尚未完成',
      PruneStatus.locked => '工作树已锁定或 Git 操作未完成',
      PruneStatus.unverified => '无法验证工作树身份',
    };
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 8,
      children: [
        if (title != null && title.isNotEmpty)
          Text(
            title,
            maxLines: 2,
            overflow: TextOverflow.ellipsis,
            style: FlintText.style(
              size: 14,
              weight: FontWeight.w600,
              color: p.fg,
            ),
          ),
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
            onPressed: idle
                ? () => _run('正在核对工作树', () => _propose(item))
                : null,
          ),
      ],
    );
  }

  Widget _review(DesktopReplyGitApproval approval, bool idle) {
    final p = FlintPalette.of(context);
    return FlintFadeIn(
      child: ListView(
        children: [
          _Surface(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 12,
              children: [
                Text(
                  '确认清理工作树？',
                  style: FlintText.style(
                    size: 15,
                    weight: FontWeight.w600,
                    color: p.fg,
                  ),
                ),
                _branch(approval.arguments[2]),
                Text(
                  approval.target,
                  style: FlintText.style(
                    size: 12,
                    monospace: true,
                    color: p.fg,
                  ),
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
              ],
            ),
          ),
        ],
      ),
    );
  }
}

class _Surface extends StatelessWidget {
  const _Surface({required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context) {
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
      child: child,
    );
  }
}
