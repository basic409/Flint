import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import '../ipc/history_pipe.dart';
import '../session_controller.dart';
import 'choice_prompt.dart';
import 'primitives.dart';
import 'tokens.dart';

/// Borderless Git & GitHub delivery panel inside the right Inspector drawer.
/// Every mutating Git operation opens a dedicated `DesktopReviewSession` so the
/// connection-bound `GitApproval` -> `ResolveGit` handshake runs on the exact
/// same peer connection and closes cleanly afterward.
class FlintGitPanel extends StatelessWidget {
  const FlintGitPanel({
    super.key,
    required this.workspace,
    this.directWorkspace = false,
    this.workspaceRunning = false,
    required this.session,
    this.command,
    this.onBranchChanged,
  });

  final Workspace? workspace;
  final bool directWorkspace;
  final bool workspaceRunning;
  final SessionController? session;
  final Future<DesktopReply> Function(DesktopCommand)? command;
  final VoidCallback? onBranchChanged;

  // Drafts, focus and pending decisions all belong to one review context.
  @override
  Widget build(BuildContext context) => _RepositoryView(
    key: ValueKey((
      workspace?.workspaceId,
      session?.feed.cursor.sessionId,
      directWorkspace,
    )),
    panel: this,
  );
}

class _RepositoryView extends StatefulWidget {
  const _RepositoryView({super.key, required this.panel});
  final FlintGitPanel panel;

  @override
  State<_RepositoryView> createState() => _RepositoryViewState();
}

class _RepositoryViewState extends State<_RepositoryView> {
  FlintGitPanel get panel => widget.panel;

  final _scroll = ScrollController();
  bool _loading = false;
  bool _busy = false;
  String? get _mutationBlock {
    if (_busy) return '正在处理 Git 操作，请稍候';
    if (panel.session?.generating.value != null) {
      return runningHint('更改 Git 状态');
    }
    if (panel.workspaceRunning) return '此项目有任务正在执行，停止或等待任务完成后可操作 Git';
    if (panel.session?.compacting == true) return '正在压缩上下文，请稍候';
    return null;
  }

  String? _error;
  String? _notice;
  String? _compareUrl;

  List<GitBranch> _branches = const [];
  List<GitRemote> _remotes = const [];
  DesktopReplyWorktreeSummary? _summary;

  bool _showCreateBranch = false;
  final _newBranchCtrl = TextEditingController();
  final _newBranchFocus = FocusNode();

  final _commitMsgCtrl = TextEditingController();
  final _commitMsgFocus = FocusNode();

  bool _showPushForm = false;
  String? _selectedRemote;
  final _pushSourceCtrl = TextEditingController();
  final _pushSourceFocus = FocusNode();
  final _pushTargetCtrl = TextEditingController();
  final _pushTargetFocus = FocusNode();

  DesktopReviewSession? _reviewPipe;
  DesktopReplyGitApproval? _pendingApproval;

  Future<DesktopReply> _exec(DesktopCommand cmd) =>
      (panel.command ?? HistoryPipe.command)(cmd);

  String? get _latestWorktreeTurnId {
    final s = panel.session;
    if (s == null || s.length == 0) return null;
    final turnId = s[0].turnId;
    if (turnId == null || turnId.isEmpty) return null;
    return s.head?.worktree != null ? turnId : null;
  }

  String _shortHash(String hash) =>
      hash.length > 8 ? hash.substring(0, 8) : hash;

  @override
  void initState() {
    super.initState();
    unawaited(_refresh());
  }

  @override
  void dispose() {
    unawaited(_closeReviewPipe());
    _scroll.dispose();
    _newBranchCtrl.dispose();
    _newBranchFocus.dispose();
    _commitMsgCtrl.dispose();
    _commitMsgFocus.dispose();
    _pushSourceCtrl.dispose();
    _pushSourceFocus.dispose();
    _pushTargetCtrl.dispose();
    _pushTargetFocus.dispose();
    super.dispose();
  }

  Future<void> _closeReviewPipe() async {
    final pipe = _reviewPipe;
    _reviewPipe = null;
    if (pipe != null) {
      try {
        await pipe.close();
      } on Object {
        // Ignore transport close errors on teardown.
      }
    }
  }

  Future<void> _refresh() async {
    final ws = panel.workspace;
    if (ws == null || panel.directWorkspace) return;
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final branchReply = await _exec(
        DesktopCommandGitBranches(workspaceId: ws.workspaceId),
      );
      if (!mounted) return;
      final remoteReply = await _exec(
        DesktopCommandGitRemotes(workspaceId: ws.workspaceId),
      );
      if (!mounted) return;
      DesktopReplyWorktreeSummary? summary;
      final s = panel.session;
      final turnId = _latestWorktreeTurnId;
      if (s != null && turnId != null) {
        try {
          final sumReply = await _exec(
            DesktopCommandWorktreeSummary(
              sessionId: s.feed.cursor.sessionId,
              turnId: turnId,
            ),
          );
          if (sumReply is DesktopReplyWorktreeSummary) {
            summary = sumReply;
          }
        } on Object {
          // Worktree summary is optional when no active worktree exists.
        }
      }
      if (!mounted) return;
      final branches = branchReply is DesktopReplyGitBranches
          ? branchReply.branches
          : const <GitBranch>[];
      final remotes = remoteReply is DesktopReplyGitRemotes
          ? remoteReply.remotes
          : const <GitRemote>[];
      final current = branches
          .where((b) => b.current && !b.remote)
          .firstOrNull
          ?.name;
      setState(() {
        _branches = branches;
        _remotes = remotes;
        _summary = summary;
        _loading = false;
        _selectedRemote ??= remotes.firstOrNull?.name;
        if (_pushSourceCtrl.text.isEmpty && current != null) {
          _pushSourceCtrl.text = current;
        }
        if (_pushTargetCtrl.text.isEmpty && current != null) {
          _pushTargetCtrl.text = current;
        }
      });
    } on BackendErrorRejected catch (e) {
      if (mounted) {
        setState(() {
          _loading = false;
          _error = e.reason;
        });
      }
    } on Object {
      if (mounted) {
        setState(() {
          _loading = false;
          _error = '读取 Git 仓库状态失败，请确认当前工作区为有效 Git 仓库。';
        });
      }
    }
  }

  Future<void> _propose(DesktopCommand cmd) async {
    if (_mutationBlock != null || _pendingApproval != null) return;
    for (final field in [
      _newBranchFocus,
      _commitMsgFocus,
      _pushSourceFocus,
      _pushTargetFocus,
    ]) {
      if (field.hasFocus) field.unfocus();
    }
    setState(() {
      _busy = true;
      _error = null;
      _notice = null;
      _compareUrl = null;
    });
    await _closeReviewPipe();
    if (!mounted) return;
    try {
      final pipe = await DesktopReviewSession.open(command: panel.command);
      if (!mounted) {
        await pipe.close();
        return;
      }
      _reviewPipe = pipe;
      final reply = await pipe.send(cmd);
      if (!mounted) {
        await _closeReviewPipe();
        return;
      }
      if (reply is DesktopReplyGitApproval) {
        if (_scroll.hasClients) _scroll.jumpTo(0);
        setState(() {
          _pendingApproval = reply;
          _busy = false;
        });
        return;
      }
      await _closeReviewPipe();
      if (!mounted) return;
      if (reply is DesktopReplyGitResult) {
        setState(() {
          _busy = false;
          _notice =
              '${_operationLabel(reply.operation)} 完成（HEAD ${_shortHash(reply.head)}）';
          _compareUrl = reply.compareUrl;
        });
        panel.onBranchChanged?.call();
        unawaited(_refresh());
      } else {
        setState(() => _busy = false);
        unawaited(_refresh());
      }
    } on BackendErrorRejected catch (e) {
      await _closeReviewPipe();
      if (mounted) {
        setState(() {
          _busy = false;
          _error = e.reason;
        });
      }
    } on Object {
      await _closeReviewPipe();
      if (mounted) {
        setState(() {
          _busy = false;
          _error = '发起 Git 操作失败，请检查本地连接。';
        });
      }
    }
  }

  Future<void> _resolveApproval(bool approved) async {
    final approval = _pendingApproval;
    final pipe = _reviewPipe;
    if (approval == null || pipe == null || _busy) return;
    if (approved && _mutationBlock != null) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final reply = await pipe.send(
        DesktopCommandResolveGit(
          requestId: approval.requestId,
          approved: approved,
        ),
      );
      await _closeReviewPipe();
      if (!mounted) return;
      setState(() {
        _pendingApproval = null;
        _busy = false;
        if (!approved) {
          _notice = '已拒绝 ${_operationLabel(approval.operation)}';
        } else if (reply is DesktopReplyGitResult) {
          _notice =
              '${_operationLabel(reply.operation)} 完成（HEAD ${_shortHash(reply.head)}）';
          _compareUrl = reply.compareUrl;
          if (reply.operation == 'worktree_commit') {
            _commitMsgCtrl.clear();
          }
          if (reply.operation == 'git_switch_branch') {
            _showCreateBranch = false;
            _newBranchCtrl.clear();
          }
        } else {
          _notice = '已完成 ${_operationLabel(approval.operation)}';
        }
      });
      if (approved) {
        panel.onBranchChanged?.call();
        unawaited(_refresh());
      }
    } on BackendErrorRejected catch (e) {
      await _closeReviewPipe();
      if (mounted) {
        setState(() {
          _pendingApproval = null;
          _busy = false;
          _error = e.reason;
        });
      }
    } on Object {
      await _closeReviewPipe();
      if (mounted) {
        setState(() {
          _pendingApproval = null;
          _busy = false;
          _error = '审批回复未确认（连接可能已断开或已过期），请重新发起。';
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: Listenable.merge([
      panel.session?.generating,
      panel.session?.compactionFeedback,
    ]),
    builder: (context, _) => _buildPanel(context),
  );

  Widget _buildPanel(BuildContext context) {
    final p = FlintPalette.of(context);
    final ws = panel.workspace;
    if (ws == null || panel.directWorkspace) {
      return Center(
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(16),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            spacing: 8,
            children: [
              FlintIcon(FlintGlyph.branch, size: 24, color: p.muted),
              Text(
                ws == null ? '当前未绑定工作区' : '当前工作区未初始化 Git',
                style: FlintText.style(
                  size: 14,
                  weight: FontWeight.w500,
                  color: p.fg,
                ),
              ),
              Text(
                ws == null
                    ? '选择本地 Git 项目工作区后，可在此切换分支、提交工作树变更并受控推送到远端。'
                    : '非 Git 目录可直接读写并按轮撤销快照；初始化 Git 仓库后即可使用分支切换与受控推送。',
                textAlign: TextAlign.center,
                style: FlintText.style(size: 12.5, color: p.muted, height: 1.5),
              ),
            ],
          ),
        ),
      );
    }

    final localBranches = _branches.where((b) => !b.remote).toList();
    final currentBranch = localBranches.where((b) => b.current).firstOrNull;
    final currentIdx = currentBranch == null
        ? -1
        : localBranches.indexOf(currentBranch);

    final blocked = _pendingApproval == null
        ? _mutationBlock
        : '请先处理待审批的 Git 操作';
    return ListView(
      controller: _scroll,
      padding: const EdgeInsets.fromLTRB(12, 8, 12, 16),
      children: [
        Row(
          spacing: 8,
          children: [
            Expanded(
              child: Text(
                ws.displayName,
                style: FlintText.style(
                  size: 13,
                  weight: FontWeight.w600,
                  color: p.fg,
                ),
              ),
            ),
            FlintButton(
              size: FlintButtonSize.toolbar,
              icon: FlintGlyph.refresh,
              tooltip: '刷新 Git 状态',
              disabledTooltip: '正在更新 Git 状态，请稍候',
              onPressed: _loading || _busy
                  ? null
                  : () {
                      panel.onBranchChanged?.call();
                      unawaited(_refresh());
                    },
            ),
          ],
        ),
        const SizedBox(height: 8),
        if (_error != null)
          _GitBanner(
            text: _error!,
            danger: true,
            onDismiss: () => setState(() => _error = null),
          ),
        if (_notice != null)
          _GitBanner(
            text: _notice!,
            danger: false,
            actionLabel: _compareUrl != null ? '复制 PR 链接' : null,
            onAction: _compareUrl == null
                ? null
                : () {
                    unawaited(
                      Clipboard.setData(ClipboardData(text: _compareUrl!)),
                    );
                    setState(() => _notice = '已复制 Compare / PR 链接到剪贴板');
                  },
            onDismiss: () => setState(() {
              _notice = null;
              _compareUrl = null;
            }),
          ),
        FlintAccordion(
          expanded: _pendingApproval != null,
          child: _pendingApproval == null
              ? const SizedBox.shrink()
              : _approvalCard(_pendingApproval!),
        ),
        // Section 1: Branches
        _GitCard(
          content: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 12,
            children: [
              Row(
                spacing: 8,
                children: [
                  FlintIcon(FlintGlyph.branch, size: 14, color: p.muted),
                  Expanded(
                    child: Text(
                      '分支管理',
                      style: FlintText.style(
                        size: 13,
                        weight: FontWeight.w600,
                        color: p.fg,
                      ),
                    ),
                  ),
                  FlintButton(
                    size: FlintButtonSize.toolbar,
                    label: _showCreateBranch ? '收起' : '新建分支',
                    tonal: true,
                    disabledTooltip: blocked,
                    onPressed: blocked != null
                        ? null
                        : () => setState(
                            () => _showCreateBranch = !_showCreateBranch,
                          ),
                  ),
                ],
              ),
              if (localBranches.isNotEmpty)
                Wrap(
                  alignment: WrapAlignment.spaceBetween,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  spacing: 8,
                  runSpacing: 8,
                  children: [
                    FlintPopoverMenu(
                      compact: true,
                      label: currentBranch?.name ?? '选择分支',
                      options: [for (final b in localBranches) b.name],
                      index: currentIdx,
                      disabledTooltip: panel.session?.generating.value != null
                          ? runningHint('切换分支')
                          : blocked,
                      showLockBadge: true,
                      onSelected: blocked != null
                          ? null
                          : (i) {
                              final target = localBranches[i];
                              if (target.current) return;
                              unawaited(
                                _propose(
                                  DesktopCommandGitSwitchBranch(
                                    workspaceId: ws.workspaceId,
                                    branch: target.name,
                                    create: false,
                                  ),
                                ),
                              );
                            },
                    ),
                    if (currentBranch?.ahead != null ||
                        currentBranch?.behind != null)
                      Text(
                        '↑${currentBranch?.ahead ?? 0} ↓${currentBranch?.behind ?? 0}',
                        style: FlintText.style(
                          size: 12,
                          color: p.muted,
                          monospace: true,
                        ),
                      ),
                  ],
                )
              else
                Text(
                  _loading ? '正在加载分支…' : '未检测到本地分支',
                  style: FlintText.style(size: 12, color: p.muted),
                ),
            ],
          ),
          expanded: _showCreateBranch,
          form: Column(
            crossAxisAlignment: CrossAxisAlignment.end,
            spacing: 8,
            children: [
              FlintField(
                controller: _newBranchCtrl,
                focusNode: _newBranchFocus,
                hint: '新分支名称，例如 feat/ui',
                onRail: true,
              ),
              FlintButton(
                label: '创建并切换',
                primary: true,
                disabledTooltip: blocked,
                onPressed: blocked != null
                    ? null
                    : () {
                        final name = _newBranchCtrl.text.trim();
                        if (name.isEmpty) return;
                        unawaited(
                          _propose(
                            DesktopCommandGitSwitchBranch(
                              workspaceId: ws.workspaceId,
                              branch: name,
                              create: true,
                            ),
                          ),
                        );
                      },
              ),
            ],
          ),
        ),
        // Section 2: Active Task Worktree Delivery
        if (_summary case final sum?)
          _GitCard(
            content: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 12,
              children: [
                Text(
                  '任务工作树 · ${sum.branch}',
                  style: FlintText.style(
                    size: 14,
                    weight: FontWeight.w600,
                    color: p.fg,
                  ),
                ),
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  alignment: WrapAlignment.spaceBetween,
                  children: [
                    Text(
                      '${sum.filesChanged} 个改动文件',
                      style: FlintText.style(
                        size: 12,
                        color: p.muted,
                        monospace: true,
                      ),
                    ),
                    Wrap(
                      spacing: 8,
                      children: [
                        Text(
                          '+${sum.insertions}',
                          style: FlintText.style(
                            size: 12,
                            weight: FontWeight.w600,
                            color: p.diffAddFg,
                            monospace: true,
                          ),
                        ),
                        Text(
                          '-${sum.deletions}',
                          style: FlintText.style(
                            size: 12,
                            weight: FontWeight.w600,
                            color: p.diffDelFg,
                            monospace: true,
                          ),
                        ),
                      ],
                    ),
                  ],
                ),
                Text(
                  '基准 ${_shortHash(sum.baseCommit)} → HEAD ${_shortHash(sum.head)}\n'
                  '${sum.dirty ? '有未提交变更' : '工作树干净'} · '
                  '${sum.canFastForward ? '可快进合并' : '需核对合并'}',
                  style: FlintText.style(
                    size: 12,
                    color: p.muted,
                    monospace: true,
                    height: 1.5,
                  ),
                ),
                if (sum.commits.isNotEmpty)
                  Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    spacing: 4,
                    children: [
                      for (final c in sum.commits.take(5))
                        Text(
                          '${_shortHash(c.hash)}  ${c.subject}',
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: FlintText.style(
                            size: 12,
                            color: p.fg,
                            monospace: true,
                          ),
                        ),
                    ],
                  ),
                Column(
                  crossAxisAlignment: CrossAxisAlignment.end,
                  spacing: 8,
                  children: [
                    FlintField(
                      controller: _commitMsgCtrl,
                      focusNode: _commitMsgFocus,
                      hint: '输入提交说明（Commit Message）',
                      onRail: true,
                    ),
                    FlintButton(
                      label: '提交',
                      primary: true,
                      disabledTooltip: blocked,
                      onPressed: blocked != null
                          ? null
                          : () {
                              final msg = _commitMsgCtrl.text.trim();
                              if (msg.isEmpty) return;
                              unawaited(
                                _propose(
                                  DesktopCommandWorktreeCommit(
                                    sessionId: sum.sessionId,
                                    turnId: sum.turnId,
                                    message: msg,
                                  ),
                                ),
                              );
                            },
                    ),
                  ],
                ),
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  children: [
                    FlintButton(
                      size: FlintButtonSize.toolbar,
                      label: '合并回 ${currentBranch?.name ?? 'main'}',
                      tooltip: '合并回 ${currentBranch?.name ?? 'main'}',
                      tonal: true,
                      disabledTooltip: blocked,
                      onPressed: blocked != null
                          ? null
                          : () => unawaited(
                              _propose(
                                DesktopCommandWorktreeMerge(
                                  sessionId: sum.sessionId,
                                  turnId: sum.turnId,
                                  targetBranch: currentBranch?.name ?? 'main',
                                ),
                              ),
                            ),
                    ),
                    FlintButton(
                      size: FlintButtonSize.toolbar,
                      label: '清理工作树',
                      danger: true,
                      disabledTooltip: blocked,
                      onPressed: blocked != null
                          ? null
                          : () => unawaited(
                              _propose(
                                DesktopCommandWorktreeDiscard(
                                  sessionId: sum.sessionId,
                                  turnId: sum.turnId,
                                  confirm: true,
                                ),
                              ),
                            ),
                    ),
                  ],
                ),
              ],
            ),
          ),
        // Section 3: Remotes and push approval
        _GitCard(
          content: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 12,
            children: [
              Row(
                spacing: 8,
                children: [
                  FlintIcon(FlintGlyph.link, size: 14, color: p.muted),
                  Expanded(
                    child: Text(
                      '远端与受控推送',
                      style: FlintText.style(
                        size: 13,
                        weight: FontWeight.w600,
                        color: p.fg,
                      ),
                    ),
                  ),
                  if (_remotes.isNotEmpty)
                    FlintButton(
                      size: FlintButtonSize.toolbar,
                      label: _showPushForm ? '收起' : '推送分支',
                      tonal: true,
                      disabledTooltip: blocked,
                      onPressed: blocked != null
                          ? null
                          : () =>
                                setState(() => _showPushForm = !_showPushForm),
                    ),
                ],
              ),
              if (_remotes.isEmpty)
                Text(
                  '未配置 Git 远端（本地纯仓库模式）。',
                  style: FlintText.style(size: 12, color: p.muted),
                )
              else
                for (final r in _remotes)
                  Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    spacing: 4,
                    children: [
                      Text(
                        r.name,
                        style: FlintText.style(
                          size: 12,
                          weight: FontWeight.w600,
                          color: p.fg,
                        ),
                      ),
                      Text(
                        r.url,
                        style: FlintText.style(
                          size: 12,
                          color: p.muted,
                          monospace: true,
                        ),
                      ),
                    ],
                  ),
            ],
          ),
          expanded: _showPushForm && _remotes.isNotEmpty,
          form: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 12,
            children: [
              Align(
                alignment: Alignment.centerLeft,
                child: FlintPopoverMenu(
                  label: _selectedRemote ?? _remotes.firstOrNull?.name ?? '',
                  options: [for (final r in _remotes) r.name],
                  index: _remotes.indexWhere((r) => r.name == _selectedRemote),
                  onSelected: (i) =>
                      setState(() => _selectedRemote = _remotes[i].name),
                ),
              ),
              FlintField(
                controller: _pushSourceCtrl,
                focusNode: _pushSourceFocus,
                hint: '源分支（例如 main）',
                onRail: true,
              ),
              FlintField(
                controller: _pushTargetCtrl,
                focusNode: _pushTargetFocus,
                hint: '目标分支（例如 main）',
                onRail: true,
              ),
              Align(
                alignment: Alignment.centerRight,
                child: FlintButton(
                  label: '发起推送审批',
                  primary: true,
                  disabledTooltip: blocked,
                  onPressed: blocked != null
                      ? null
                      : () {
                          final remote = _selectedRemote ?? _remotes.first.name;
                          final src = _pushSourceCtrl.text.trim();
                          final dst = _pushTargetCtrl.text.trim();
                          if (src.isEmpty || dst.isEmpty) return;
                          unawaited(
                            _propose(
                              DesktopCommandGitPush(
                                workspaceId: ws.workspaceId,
                                remote: remote,
                                sourceBranch: src,
                                targetBranch: dst,
                              ),
                            ),
                          );
                        },
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }

  Widget _approvalCard(DesktopReplyGitApproval approval) => Padding(
    padding: const EdgeInsets.only(bottom: 12),
    child: FlintDecisionCard(
      key: ValueKey(approval.requestId),
      title: '待审批 · ${_operationLabel(approval.operation)}',
      details: [
        ('目标', approval.target),
        if (approval.arguments.isNotEmpty)
          ('参数', approval.arguments.join(' · ')),
        ('影响', approval.impact),
        if (approval.commits.isNotEmpty)
          (
            '涉及提交',
            [
              for (final c in approval.commits)
                '${_shortHash(c.hash)}  ${c.subject}',
            ].join('\n'),
          ),
      ],
      risk: approval.risk,
      confirmLabel: '批准执行',
      disabledReason: _mutationBlock,
      onConfirm: _mutationBlock == null
          ? () => unawaited(_resolveApproval(true))
          : null,
      onReject: _busy ? null : () => unawaited(_resolveApproval(false)),
    ),
  );
}

String _operationLabel(String operation) => switch (operation) {
  'git_switch' || 'git_switch_branch' => '切换分支',
  'git_commit' || 'worktree_commit' => '提交变更',
  'git_push' => '推送分支',
  'git_merge' => '合并分支',
  'git_discard' => '丢弃变更',
  _ => operation,
};

class _GitCard extends StatelessWidget {
  const _GitCard({required this.content, this.expanded = false, this.form});
  final Widget content;
  final bool expanded;
  final Widget? form;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Container(
      margin: const EdgeInsets.only(bottom: 12),
      padding: const EdgeInsets.all(FlintCorners.cardInset),
      decoration: BoxDecoration(
        color: p.surface,
        borderRadius: BorderRadius.circular(FlintCorners.card),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          content,
          if (form != null)
            FlintAccordion(
              expanded: expanded,
              child: Padding(
                padding: const EdgeInsets.only(top: 12),
                child: form!,
              ),
            ),
        ],
      ),
    );
  }
}

class _GitBanner extends StatelessWidget {
  const _GitBanner({
    required this.text,
    required this.danger,
    this.actionLabel,
    this.onAction,
    required this.onDismiss,
  });

  final String text;
  final bool danger;
  final String? actionLabel;
  final VoidCallback? onAction;
  final VoidCallback onDismiss;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Container(
      margin: const EdgeInsets.only(bottom: 12),
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
      decoration: BoxDecoration(
        color: danger ? p.dangerBg : p.surface,
        borderRadius: BorderRadius.circular(12),
      ),
      child: Row(
        spacing: 8,
        children: [
          Expanded(
            child: Wrap(
              spacing: 8,
              runSpacing: 8,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(
                  text,
                  style: FlintText.style(
                    size: 12,
                    color: danger ? p.dangerFg : p.fg,
                  ),
                ),
                if (actionLabel != null && onAction != null)
                  FlintButton(
                    size: FlintButtonSize.compact,
                    label: actionLabel!,
                    tonal: true,
                    onPressed: onAction,
                  ),
              ],
            ),
          ),
          FlintButton(
            size: FlintButtonSize.compact,
            icon: FlintGlyph.close,
            tooltip: '关闭',
            onPressed: onDismiss,
          ),
        ],
      ),
    );
  }
}
