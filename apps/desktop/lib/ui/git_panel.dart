import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import '../ipc/history_pipe.dart';
import '../session_controller.dart';
import 'primitives.dart';
import 'tokens.dart';

/// Borderless Git & GitHub delivery panel inside the right Inspector drawer.
/// Every mutating Git operation opens a dedicated `DesktopReviewSession` so the
/// connection-bound `GitApproval` -> `ResolveGit` handshake runs on the exact
/// same peer connection and closes cleanly afterward.
class FlintGitPanel extends StatefulWidget {
  const FlintGitPanel({
    super.key,
    required this.workspace,
    this.directWorkspace = false,
    this.workspaceRunning = false,
    required this.session,
    this.command,
    this.openPipe,
    this.onBranchChanged,
  });

  final Workspace? workspace;
  final bool directWorkspace;
  final bool workspaceRunning;
  final SessionController? session;
  final Future<DesktopReply> Function(DesktopCommand)? command;
  final HistoryPipeOpener? openPipe;
  final VoidCallback? onBranchChanged;

  @override
  State<FlintGitPanel> createState() => _FlintGitPanelState();
}

class _FlintGitPanelState extends State<FlintGitPanel> {
  bool _loading = false;
  bool _busy = false;
  String? get _mutationBlock {
    if (_busy) return '正在处理 Git 操作，请稍候';
    if (widget.session?.generating.value != null) {
      return runningHint('更改 Git 状态');
    }
    if (widget.workspaceRunning) return '此项目有任务正在执行，停止或等待任务完成后可操作 Git';
    if (widget.session?.compacting == true) return '正在压缩上下文，请稍候';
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
      (widget.command ?? HistoryPipe.command)(cmd);

  String? get _latestWorktreeTurnId {
    final s = widget.session;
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
  void didUpdateWidget(FlintGitPanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.workspace?.workspaceId != widget.workspace?.workspaceId ||
        oldWidget.session?.feed.cursor.sessionId !=
            widget.session?.feed.cursor.sessionId) {
      unawaited(_closeReviewPipe());
      unawaited(_refresh());
    }
  }

  @override
  void dispose() {
    unawaited(_closeReviewPipe());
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
    final ws = widget.workspace;
    if (ws == null || widget.directWorkspace) {
      if (mounted) {
        setState(() {
          _branches = const [];
          _remotes = const [];
          _summary = null;
          _loading = false;
          _error = null;
        });
      }
      return;
    }
    if (mounted) {
      setState(() {
        _loading = true;
        _error = null;
      });
    }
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
      final s = widget.session;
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
    if (_mutationBlock != null) return;
    setState(() {
      _busy = true;
      _error = null;
      _notice = null;
      _compareUrl = null;
    });
    await _closeReviewPipe();
    if (!mounted) return;
    try {
      final pipe = await DesktopReviewSession.open(
        command: widget.command,
        openPipe: widget.openPipe,
      );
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
          _notice = '${reply.operation} 完成（HEAD ${_shortHash(reply.head)}）';
          _compareUrl = reply.compareUrl;
        });
        widget.onBranchChanged?.call();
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
          _error = '发起 Git 操作失败，请检查服务连接。';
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
          _notice = '已拒绝 ${approval.operation}';
        } else if (reply is DesktopReplyGitResult) {
          _notice = '${reply.operation} 完成（HEAD ${_shortHash(reply.head)}）';
          _compareUrl = reply.compareUrl;
          if (reply.operation == 'worktree_commit') {
            _commitMsgCtrl.clear();
          }
          if (reply.operation == 'git_switch_branch') {
            _showCreateBranch = false;
            _newBranchCtrl.clear();
          }
        } else {
          _notice = '已完成 ${approval.operation}';
        }
      });
      if (approved) {
        widget.onBranchChanged?.call();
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
      widget.session?.generating,
      widget.session?.compactionFeedback,
    ]),
    builder: (context, _) => _buildPanel(context),
  );

  Widget _buildPanel(BuildContext context) {
    final p = FlintPalette.of(context);
    final ws = widget.workspace;
    if (ws == null || widget.directWorkspace) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(24),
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

    return ListView(
      padding: const EdgeInsets.fromLTRB(14, 4, 14, 20),
      children: [
        Row(
          children: [
            Expanded(
              child: Text(
                ws.displayName,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: FlintText.style(
                  size: 13,
                  weight: FontWeight.w600,
                  color: p.fg,
                ),
              ),
            ),
            FlintButton(
              icon: FlintGlyph.refresh,
              tooltip: '刷新 Git 状态',
              disabledTooltip: '正在更新 Git 状态，请稍候',
              height: FlintControl.toolbar,
              iconSize: 15,
              onPressed: _loading || _busy ? null : () => unawaited(_refresh()),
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
              : _GitApprovalCard(
                  approval: _pendingApproval!,
                  busy: _busy,
                  approveDisabledTooltip: _mutationBlock,
                  onApprove: () => unawaited(_resolveApproval(true)),
                  onDeny: () => unawaited(_resolveApproval(false)),
                ),
        ),
        // Section 1: Branches
        _GitCard(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 10,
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
                    label: _showCreateBranch ? '收起' : '新建分支',
                    tonal: true,
                    height: FlintControl.toolbar,
                    fontSize: 12.5,
                    disabledTooltip: _mutationBlock,
                    onPressed: _mutationBlock != null
                        ? null
                        : () => setState(
                            () => _showCreateBranch = !_showCreateBranch,
                          ),
                  ),
                ],
              ),
              if (localBranches.isNotEmpty)
                Row(
                  spacing: 8,
                  children: [
                    Expanded(
                      child: FlintPopoverMenu(
                        label: currentBranch?.name ?? '选择分支',
                        options: [for (final b in localBranches) b.name],
                        index: currentIdx,
                        disabledTooltip:
                            widget.session?.generating.value != null
                            ? runningHint('切换分支')
                            : _mutationBlock,
                        showLockBadge: true,
                        onSelected: _mutationBlock != null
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
              FlintAccordion(
                expanded: _showCreateBranch,
                child: Row(
                  spacing: 6,
                  children: [
                    Expanded(
                      child: FlintField(
                        controller: _newBranchCtrl,
                        focusNode: _newBranchFocus,
                        hint: '新分支名称，例如 feat/ui',
                        onRail: true,
                        fontSize: 12,
                      ),
                    ),
                    FlintButton(
                      label: '创建并切换',
                      primary: true,
                      height: FlintControl.toolbar,
                      fontSize: 12,
                      disabledTooltip: _mutationBlock,
                      onPressed: _mutationBlock != null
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
            ],
          ),
        ),
        // Section 2: Active Task Worktree Delivery
        if (_summary case final sum?)
          _GitCard(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 10,
              children: [
                Row(
                  spacing: 8,
                  children: [
                    Expanded(
                      child: Text(
                        '任务工作树 · ${sum.branch}',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: FlintText.style(
                          size: 13,
                          weight: FontWeight.w600,
                          color: p.fg,
                        ),
                      ),
                    ),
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
                Text(
                  '基准 ${_shortHash(sum.baseCommit)} -> HEAD ${_shortHash(sum.head)} · '
                  '${sum.filesChanged} 个改动文件 · '
                  '${sum.dirty ? '有未提交变更' : '工作树干净'} · '
                  '${sum.canFastForward ? '可快进合并' : '需核对合并'}',
                  style: FlintText.style(size: 12, color: p.muted, height: 1.4),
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
                Row(
                  spacing: 6,
                  children: [
                    Expanded(
                      child: FlintField(
                        controller: _commitMsgCtrl,
                        focusNode: _commitMsgFocus,
                        hint: '输入提交说明（Commit Message）',
                        onRail: true,
                        fontSize: 12,
                      ),
                    ),
                    FlintButton(
                      label: '提交',
                      primary: true,
                      height: FlintControl.toolbar,
                      fontSize: 12,
                      disabledTooltip: _mutationBlock,
                      onPressed: _mutationBlock != null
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
                  spacing: 6,
                  runSpacing: 6,
                  children: [
                    FlintButton(
                      label: '合并回 ${currentBranch?.name ?? 'main'}',
                      tonal: true,
                      height: FlintControl.toolbar,
                      fontSize: 12.5,
                      disabledTooltip: _mutationBlock,
                      onPressed: _mutationBlock != null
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
                      label: '清理工作树',
                      danger: true,
                      height: FlintControl.toolbar,
                      fontSize: 12.5,
                      disabledTooltip: _mutationBlock,
                      onPressed: _mutationBlock != null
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
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 10,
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
                      label: _showPushForm ? '收起' : '推送分支',
                      tonal: true,
                      height: FlintControl.toolbar,
                      fontSize: 12.5,
                      disabledTooltip: _mutationBlock,
                      onPressed: _mutationBlock != null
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
                    spacing: 2,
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
              FlintAccordion(
                expanded: _showPushForm && _remotes.isNotEmpty,
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  spacing: 8,
                  children: [
                    FlintPopoverMenu(
                      label:
                          _selectedRemote ?? _remotes.firstOrNull?.name ?? '',
                      options: [for (final r in _remotes) r.name],
                      index: _remotes.indexWhere(
                        (r) => r.name == _selectedRemote,
                      ),
                      onSelected: (i) =>
                          setState(() => _selectedRemote = _remotes[i].name),
                    ),
                    FlintField(
                      controller: _pushSourceCtrl,
                      focusNode: _pushSourceFocus,
                      hint: '源分支（例如 main）',
                      onRail: true,
                      fontSize: 12,
                    ),
                    FlintField(
                      controller: _pushTargetCtrl,
                      focusNode: _pushTargetFocus,
                      hint: '目标分支（例如 main）',
                      onRail: true,
                      fontSize: 12,
                    ),
                    FlintButton(
                      label: '发起推送审批',
                      primary: true,
                      height: FlintControl.toolbar,
                      fontSize: 12,
                      disabledTooltip: _mutationBlock,
                      onPressed: _mutationBlock != null
                          ? null
                          : () {
                              final remote =
                                  _selectedRemote ?? _remotes.first.name;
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
                  ],
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }
}

class _GitCard extends StatelessWidget {
  const _GitCard({required this.child});
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Container(
      margin: const EdgeInsets.only(bottom: 10),
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: p.surface,
        borderRadius: BorderRadius.circular(12),
      ),
      child: child,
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
      margin: const EdgeInsets.only(bottom: 10),
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
      decoration: BoxDecoration(
        color: danger ? p.dangerBg : p.surface,
        borderRadius: BorderRadius.circular(10),
      ),
      child: Row(
        spacing: 8,
        children: [
          Expanded(
            child: Text(
              text,
              style: FlintText.style(
                size: 12,
                color: danger ? p.dangerFg : p.fg,
              ),
            ),
          ),
          if (actionLabel != null && onAction != null)
            FlintButton(
              label: actionLabel!,
              tonal: true,
              height: FlintControl.toolbar,
              fontSize: 12.5,
              onPressed: onAction,
            ),
          FlintButton(
            icon: FlintGlyph.close,
            tooltip: '关闭',
            height: 28,
            iconSize: 13.5,
            onPressed: onDismiss,
          ),
        ],
      ),
    );
  }
}

class _GitApprovalCard extends StatelessWidget {
  const _GitApprovalCard({
    required this.approval,
    required this.busy,
    required this.approveDisabledTooltip,
    required this.onApprove,
    required this.onDeny,
  });

  final DesktopReplyGitApproval approval;
  final bool busy;
  final String? approveDisabledTooltip;
  final VoidCallback onApprove;
  final VoidCallback onDeny;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Container(
      margin: const EdgeInsets.only(bottom: 10),
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: p.dangerBg,
        borderRadius: BorderRadius.circular(12),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 6,
        children: [
          Row(
            spacing: 6,
            children: [
              FlintIcon(FlintGlyph.shield, size: 14, color: p.dangerFg),
              Expanded(
                child: Text(
                  '待审批 · ${approval.operation}',
                  style: FlintText.style(
                    size: 13,
                    weight: FontWeight.w600,
                    color: p.dangerFg,
                  ),
                ),
              ),
            ],
          ),
          Text(
            '目标：${approval.target}',
            style: FlintText.style(size: 12, color: p.fg, monospace: true),
          ),
          if (approval.arguments.isNotEmpty)
            Text(
              '参数：${approval.arguments.join(' · ')}',
              style: FlintText.style(size: 12, color: p.muted, monospace: true),
            ),
          Text(
            '影响：${approval.impact}',
            style: FlintText.style(size: 12, color: p.fg),
          ),
          Text(
            '风险：${approval.risk}',
            style: FlintText.style(size: 12, color: p.dangerFg),
          ),
          if (approval.commits.isNotEmpty)
            Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 2,
              children: [
                Text(
                  '涉及提交（${approval.commits.length}）：',
                  style: FlintText.style(
                    size: 11,
                    weight: FontWeight.w600,
                    color: p.muted,
                  ),
                ),
                for (final c in approval.commits.take(6))
                  Text(
                    '${c.hash.length > 8 ? c.hash.substring(0, 8) : c.hash}  ${c.subject}',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: FlintText.style(
                      size: 11,
                      color: p.fg,
                      monospace: true,
                    ),
                  ),
              ],
            ),
          const SizedBox(height: 4),
          Row(
            mainAxisAlignment: MainAxisAlignment.end,
            spacing: 8,
            children: [
              FlintButton(
                label: '拒绝',
                tonal: true,
                height: 32,
                fontSize: 13,
                disabledTooltip: '正在处理 Git 操作，请稍候',
                onPressed: busy ? null : onDeny,
              ),
              FlintButton(
                label: '批准执行',
                danger: true,
                height: 32,
                fontSize: 13,
                disabledTooltip: approveDisabledTooltip,
                onPressed: approveDisabledTooltip != null ? null : onApprove,
              ),
            ],
          ),
        ],
      ),
    );
  }
}
