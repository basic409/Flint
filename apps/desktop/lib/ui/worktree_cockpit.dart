import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import '../ipc/history_pipe.dart';
import 'markdown.dart';
import 'primitives.dart';
import 'tokens.dart';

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
  final _resultHeading = GlobalKey();
  final _latest = <String, (WorktreeStats, MergeCheck)>{};
  List<WorkspaceWorktree> _trees = const [];
  (String, String)? _target;
  DesktopReplyWorktreeMergePreflight? _check;
  List<_PruneRow>? _preview;
  DesktopReviewSession? _pipe;
  DesktopReplyGitApproval? _approval;
  DesktopReplyWorktreeFileDiff? _diff;
  MergeStrategy _strategy = MergeStrategy.merge;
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
  Widget build(BuildContext context) {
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
                      child: !idle
                          ? _busy()
                          : Text(
                              _target == null ? '' : '默认分支  ${_target!.$1}',
                              maxLines: 2,
                              overflow: TextOverflow.ellipsis,
                            ),
                    ),
                    FlintButton(
                      size: FlintButtonSize.compact,
                      primary: true,
                      icon: FlintGlyph.plus,
                      label: '新建隔离任务',
                      onPressed: idle && _target != null
                          ? () => _run('正在创建', _create)
                          : null,
                    ),
                  ],
                ),
              ] else if (!idle)
                _busy()
              else
                Text('可清理 $eligible · 已跳过 ${preview.length - eligible}'),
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
            if (check == null && status == MergeCheck.conflicts)
              Text('有冲突', style: TextStyle(color: p.diffDelFg)),
            if (!canCheck)
              Text(session == null ? '缺少会话，无法预检' : '等待首轮任务')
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
        FlintFadeIn(
          child: SelectionArea(child: _details(check, tree.active, idle)),
        ),
    ]);
    if (open == null) return card;
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: open,
        child: card,
      ),
    );
  }

  Widget _branch(String name) {
    final match = RegExp(r'^flint/task-([0-9a-f]{6})[0-9a-f]{18}$')
        .firstMatch(name);
    if (match == null) {
      return Text(name, style: FlintText.style(size: 12, monospace: true));
    }
    return FlintButton(
      size: FlintButtonSize.compact,
      tonal: true,
      icon: FlintGlyph.branch,
      label: 'task/${match[1]}',
      tooltip: name,
      trailingIcon: FlintGlyph.copy,
      onPressed: _progress != null
          ? null
          : () => _run('正在复制', () async {
              await Clipboard.setData(ClipboardData(text: name));
              _notice = '已复制完整分支名';
            }),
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

  Widget _file(String path, MergeFile? file, Color color) => TextButton(
    style: TextButton.styleFrom(
      alignment: Alignment.centerLeft,
      enabledMouseCursor: SystemMouseCursors.click,
      disabledMouseCursor: SystemMouseCursors.basic,
      padding: const EdgeInsets.symmetric(vertical: 4),
      minimumSize: const Size(0, 30),
      tapTargetSize: MaterialTapTargetSize.shrinkWrap,
      animationDuration: FlintMotion.fast,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(6)),
    ),
    onPressed: _progress != null
        ? null
        : () => _run('正在读取文件差异', () => _showDiff(path)),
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
                    label: merge ? '批准并合入' : '确认清理',
                    primary: merge,
                    danger: !merge,
                    onPressed: () =>
                        _run(merge ? '正在合入' : '正在清理工作树', () => _resolve(true)),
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
