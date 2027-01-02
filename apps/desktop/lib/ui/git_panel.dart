import 'dart:async';
import 'dart:collection';
import 'dart:convert';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import '../ipc/history_pipe.dart';
import '../session_controller.dart';
import 'primitives.dart';
import 'syntax.dart';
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
    this.onQuoteDiff,
  });

  final Workspace? workspace;
  final bool directWorkspace;
  final bool workspaceRunning;
  final SessionController? session;
  final Future<DesktopReply> Function(DesktopCommand)? command;
  final HistoryPipeOpener? openPipe;
  final VoidCallback? onBranchChanged;
  final ValueChanged<String>? onQuoteDiff;

  @override
  State<FlintGitPanel> createState() => _FlintGitPanelState();
}

class _FlintGitPanelState extends State<FlintGitPanel> {
  bool _loading = false;
  int _reviewRefresh = 0;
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
          spacing: 8,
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
              outlined: true,
              size: FlintButtonSize.toolbar,
              icon: FlintGlyph.refresh,
              tooltip: '刷新 Git 状态',
              disabledTooltip: '正在更新 Git 状态，请稍候',
              onPressed: _loading || _busy
                  ? null
                  : () {
                      _reviewRefresh++;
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
              : _GitApprovalCard(
                  approval: _pendingApproval!,
                  busy: _busy,
                  approveDisabledTooltip: _mutationBlock,
                  onApprove: () => unawaited(_resolveApproval(true)),
                  onDeny: () => unawaited(_resolveApproval(false)),
                ),
        ),
        if (widget.session case final session?)
          ValueListenableBuilder(
            valueListenable: session.reviewRevision,
            builder: (context, _, _) => session.changesReady
                ? _GitChanges(
                    key: ValueKey((
                      session,
                      session.changesVersion,
                      _reviewRefresh,
                    )),
                    session: session,
                    onQuote: widget.onQuoteDiff,
                  )
                : const SizedBox.shrink(),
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
                    outlined: true,
                    size: FlintButtonSize.toolbar,
                    label: _showCreateBranch ? '收起' : '新建分支',
                    tonal: true,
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
                    Flexible(
                      child: FlintPopoverMenu(
                        outlined: true,
                        compact: true,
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
                      ConstrainedBox(
                        constraints: const BoxConstraints(maxWidth: 88),
                        child: Text(
                          '↑${currentBranch?.ahead ?? 0} ↓${currentBranch?.behind ?? 0}',
                          style: FlintText.style(
                            size: 12,
                            color: p.muted,
                            monospace: true,
                          ),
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
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.end,
                  spacing: 8,
                  children: [
                    FlintField(
                      outlined: true,
                      controller: _newBranchCtrl,
                      focusNode: _newBranchFocus,
                      hint: '新分支名称，例如 feat/ui',
                      onRail: true,
                    ),
                    FlintButton(
                      outlined: true,
                      label: '创建并切换',
                      primary: true,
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
                        outlined: true,
                        controller: _commitMsgCtrl,
                        focusNode: _commitMsgFocus,
                        hint: '输入提交说明（Commit Message）',
                        onRail: true,
                      ),
                    ),
                    FlintButton(
                      outlined: true,
                      label: '提交',
                      primary: true,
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
                      outlined: true,
                      size: FlintButtonSize.toolbar,
                      label: '合并回 ${currentBranch?.name ?? 'main'}',
                      tooltip: '合并回 ${currentBranch?.name ?? 'main'}',
                      tonal: true,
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
                      outlined: true,
                      size: FlintButtonSize.toolbar,
                      label: '清理工作树',
                      tonal: true,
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
                      outlined: true,
                      size: FlintButtonSize.toolbar,
                      label: _showPushForm ? '收起' : '推送分支',
                      tonal: true,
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
                  spacing: 10,
                  children: [
                    Align(
                      alignment: Alignment.centerLeft,
                      child: FlintPopoverMenu(
                        outlined: true,
                        label:
                            _selectedRemote ?? _remotes.firstOrNull?.name ?? '',
                        options: [for (final r in _remotes) r.name],
                        index: _remotes.indexWhere(
                          (r) => r.name == _selectedRemote,
                        ),
                        onSelected: (i) =>
                            setState(() => _selectedRemote = _remotes[i].name),
                      ),
                    ),
                    FlintField(
                      outlined: true,
                      controller: _pushSourceCtrl,
                      focusNode: _pushSourceFocus,
                      hint: '源分支（例如 main）',
                      onRail: true,
                    ),
                    FlintField(
                      outlined: true,
                      controller: _pushTargetCtrl,
                      focusNode: _pushTargetFocus,
                      hint: '目标分支（例如 main）',
                      onRail: true,
                    ),
                    Align(
                      alignment: Alignment.centerRight,
                      child: FlintButton(
                        outlined: true,
                        label: '发起推送审批',
                        primary: true,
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

/// Use the same validated changes and byte cursors as the Changes tab. The
/// parent keys this state by session and review version, invalidating in-flight
/// reads on resync or undo without disturbing the Git approval connection.
class _GitChanges extends StatefulWidget {
  const _GitChanges({super.key, required this.session, required this.onQuote});

  final SessionController session;
  final ValueChanged<String>? onQuote;

  @override
  State<_GitChanges> createState() => _GitChangesState();
}

class _GitChangesState extends State<_GitChanges> {
  final _files = <FileChange>[];
  int? _before;
  int _index = 0;
  bool _loading = false;
  bool _failed = false;

  String _revision(FileChange file) =>
      '第 ${file.number} 轮${file.undone ? ' · 已撤销' : ''}';

  @override
  void initState() {
    super.initState();
    unawaited(_load());
  }

  Future<void> _load() async {
    if (_loading) return;
    setState(() {
      _loading = true;
      _failed = false;
    });
    try {
      final page = await widget.session.loadChanges(before: _before);
      if (!mounted) return;
      _files.addAll(page.files);
      _before = page.nextBefore;
    } on Object {
      _failed = true;
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    if (_files.isEmpty && !_failed) return const SizedBox.shrink();
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (_files.isNotEmpty) ...[
            Row(
              spacing: 6,
              children: [
                Expanded(
                  child: FlintPopoverMenu(
                    outlined: true,
                    compact: true,
                    icon: FlintGlyph.diff,
                    label: _files[_index].path,
                    options: [for (final f in _files) f.path],
                    subtitles: {
                      for (final (i, f) in _files.indexed) i: _revision(f),
                    },
                    index: _index,
                    onSelected: (i) => setState(() => _index = i),
                    footer: _before == null || _loading
                        ? null
                        : (
                            label: '加载更早变更',
                            icon: FlintGlyph.chevronDown,
                            action: _load,
                          ),
                  ),
                ),
                ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 132),
                  child: Text(
                    _revision(_files[_index]),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: FlintText.style(size: 12, color: p.muted),
                  ),
                ),
              ],
            ),
            const SizedBox(height: 4),
            _ReviewFile(
              key: ValueKey(_index),
              file: _files[_index],
              session: widget.session,
              onQuote: widget.onQuote,
            ),
          ],
          if (_failed)
            FlintButton(
              outlined: true,
              label: '读取变更失败，重试',
              size: FlintButtonSize.toolbar,
              onPressed: _load,
            ),
        ],
      ),
    );
  }
}

class _ReviewFile extends StatefulWidget {
  const _ReviewFile({
    super.key,
    required this.file,
    required this.session,
    required this.onQuote,
  });
  final FileChange file;
  final SessionController session;
  final ValueChanged<String>? onQuote;

  @override
  State<_ReviewFile> createState() => _ReviewFileState();
}

class _ReviewFileState extends State<_ReviewFile> {
  String _text = '';
  int? _next;
  bool _loading = false;
  bool _failed = false;

  @override
  void initState() {
    super.initState();
    switch (widget.file.diff.body) {
      case HistoryBodyInline(:final text):
        _text = text.value;
      case HistoryBodyExternal():
        _next = 0;
        unawaited(_read());
    }
  }

  Future<void> _read() async {
    setState(() => _loading = true);
    try {
      final page = await widget.session.readDiff(widget.file, _next!);
      if (!mounted) return;
      _text += page.text;
      _next = page.nextOffset;
      _failed = false;
    } on Object {
      _failed = true;
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (_text.isNotEmpty)
          FlintGitDiff(
            path: widget.file.path,
            text: _text,
            onQuote: widget.onQuote,
            partial: _next != null,
          ),
        if (_next != null)
          FlintButton(
            outlined: true,
            size: FlintButtonSize.toolbar,
            label: _loading
                ? '读取中…'
                : _failed
                ? '读取失败，重试'
                : '继续读取',
            onPressed: _loading ? null : _read,
          ),
      ],
    );
  }
}

final _hunkHeader = RegExp(r'^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@');

class _Line {
  _Line(this.raw, this.oldNumber, this.newNumber);

  final String raw;
  final int? oldNumber;
  final int? newNumber;
  bool get added => raw.startsWith('+');
  bool get removed => raw.startsWith('-');
  bool get annotation => raw.startsWith(r'\');
  String get code =>
      added || removed || raw.startsWith(' ') ? raw.substring(1) : raw;

  _Replacement? replacement;
}

class _Replacement {
  _Replacement(this.before, this.after);
  final _Line before;
  final _Line after;
  late final words = changedWordRanges(before.code, after.code);
}

typedef _Pair = (_Line?, _Line?);

class _Hunk {
  _Hunk(this.header, this.location);

  final String header;
  final String location;
  final lines = <_Line>[];
  final pairs = <_Pair>[];

  // Pair only adjacent removal/addition runs. Context anchors both columns,
  // including after a pure insertion or a deletion of unequal length.
  void align() {
    var i = 0;
    while (i < lines.length) {
      if (!lines[i].added && !lines[i].removed) {
        pairs.add((lines[i], lines[i]));
        i++;
        continue;
      }
      final start = i;
      while (i < lines.length && lines[i].removed) {
        i++;
      }
      // Git can annotate either side with "\ No newline at end of file".
      // The annotation belongs below that side, not between the two runs.
      final endOld = i;
      final oldNote = i < lines.length && lines[i].annotation
          ? lines[i++]
          : null;
      final startNew = i;
      while (i < lines.length && lines[i].added) {
        i++;
      }
      for (var n = 0; start + n < endOld || startNew + n < i; n++) {
        final left = start + n < endOld ? lines[start + n] : null;
        final right = startNew + n < i ? lines[startNew + n] : null;
        if (left != null && right != null) {
          left.replacement = right.replacement = _Replacement(left, right);
        }
        pairs.add((left, right));
      }
      final newNote = i < lines.length && lines[i].annotation
          ? lines[i++]
          : null;
      if (oldNote != null || newNote != null) pairs.add((oldNote, newNote));
    }
  }

  String quote(String path, {required bool partial}) {
    // Keep both sides even when a long deletion precedes the first addition.
    var removed = 0, added = 0;
    final excerpt = lines.length <= 12
        ? lines
        : lines
              .where(
                (line) =>
                    (line.removed && removed++ < 6) ||
                    (line.added && added++ < 6),
              )
              .toList();
    String clip(String line) =>
        line.length > 180 ? '${line.characters.take(180)}…' : line;
    return [
      '$path$location',
      clip(header),
      for (final line in excerpt) clip(line.raw),
      if (partial || excerpt.length < lines.length) '…',
    ].join('\n');
  }
}

List<_Hunk> _parsePatch(String patch) {
  final hunks = <_Hunk>[];
  final preamble = <String>[];
  int? oldLine, newLine;
  for (final raw in const LineSplitter().convert(patch)) {
    final match = _hunkHeader.firstMatch(raw);
    if (match != null) {
      oldLine = int.tryParse(match[1]!);
      newLine = int.tryParse(match[3]!);
      final deleted = match[4] == '0';
      final start = deleted ? oldLine : newLine;
      final count = int.tryParse(match[deleted ? 2 : 4] ?? '1');
      final location = start == null || count == null || count <= 0
          ? ''
          : count == 1
          ? ':L$start'
          : ':L$start-L${start + count - 1}';
      hunks.add(_Hunk(raw, location));
    } else if (hunks.isEmpty) {
      preamble.add(raw);
    } else if (raw.startsWith(r'\')) {
      hunks.last.lines.add(_Line(raw, null, null));
    } else {
      final old = raw.startsWith('+') ? null : oldLine;
      final next = raw.startsWith('-') ? null : newLine;
      hunks.last.lines.add(_Line(raw, old, next));
      if (old != null) oldLine = old + 1;
      if (next != null) newLine = next + 1;
    }
  }
  if (hunks.isEmpty && preamble.isNotEmpty) {
    final fallback = _Hunk('变更片段', '');
    for (final raw in preamble) {
      if (!raw.startsWith('--- ') &&
          !raw.startsWith('+++ ') &&
          !raw.startsWith('diff --git ')) {
        fallback.lines.add(_Line(raw, null, null));
      }
    }
    if (fallback.lines.isNotEmpty) hunks.add(fallback);
  }
  for (final hunk in hunks) {
    hunk.align();
  }
  return hunks;
}

/// Both sides share a vertical viewport. A long line scrolls independently
/// inside its column, leaving the line numbers and opposite side in place.
class FlintGitDiff extends StatefulWidget {
  const FlintGitDiff({
    super.key,
    required this.path,
    required this.text,
    required this.onQuote,
    this.partial = false,
  });

  final String path;
  final String text;
  final ValueChanged<String>? onQuote;
  final bool partial;

  @override
  State<FlintGitDiff> createState() => _FlintGitDiffState();
}

class _FlintGitDiffState extends State<FlintGitDiff> {
  // The inspector caps at 520 and the Git list has 14px insets on each side.
  static const _splitWidth = 520 - 2 * 14;
  final _folded = <int>{};
  late bool _preferSplit;
  late List<_Hunk> _hunks;
  late int _digits;
  late int _added;
  late int _removed;

  @override
  void initState() {
    super.initState();
    // Changing files replaces the patch state. Keep the layout choice on this
    // route, without persisting a narrow panel's automatic fallback.
    _preferSplit =
        PageStorage.maybeOf(context)
            ?.readState(context, identifier: FlintGitDiff) ==
        true;
    _parse();
  }

  void _selectMode(bool split) {
    PageStorage.maybeOf(context)
        ?.writeState(context, split, identifier: FlintGitDiff);
    setState(() => _preferSplit = split);
  }

  @override
  void didUpdateWidget(FlintGitDiff oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.path != oldWidget.path ||
        widget.text != oldWidget.text ||
        widget.partial != oldWidget.partial) {
      if (widget.path != oldWidget.path ||
          !widget.text.startsWith(oldWidget.text)) {
        _folded.clear();
      }
      _parse();
    }
  }

  void _parse() {
    // A byte page can end halfway through a hunk header or code line.
    final text = widget.text;
    _hunks = _parsePatch(
      widget.partial ? text.substring(0, text.lastIndexOf('\n') + 1) : text,
    );
    _added = _removed = 0;
    var largest = 99;
    for (final h in _hunks) {
      for (final line in h.lines) {
        if (line.added) _added++;
        if (line.removed) _removed++;
        if ((line.oldNumber ?? 0) > largest) largest = line.oldNumber!;
        if ((line.newNumber ?? 0) > largest) largest = line.newNumber!;
      }
    }
    _digits = largest.toString().length;
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    if (_hunks.isEmpty) {
      return Text(
        widget.partial ? '变更片段尚未读完' : '无文本变更',
        style: FlintText.style(size: 12, color: p.muted),
      );
    }
    return LayoutBuilder(
      builder: (context, bounds) {
        final wide = bounds.maxWidth >= _splitWidth;
        final split = wide && _preferSplit;
        // Index only headers on resize. Resolve code rows lazily, even for
        // a single hunk with thousands of replacements.
        final headers = SplayTreeMap<int, int>();
        var rowCount = 0;
        for (final (i, hunk) in _hunks.indexed) {
          headers[rowCount++] = i;
          if (!_folded.contains(i)) {
            rowCount += split ? hunk.pairs.length : hunk.lines.length;
          }
        }
        // Fallback fonts do not all have the same digit advance. Use one
        // measurement for both sides so crossing a power of ten stays aligned.
        final digits = TextPainter(
          text: TextSpan(
            text: '0' * _digits,
            style: FlintText.style(size: 11, monospace: true),
          ),
          textDirection: TextDirection.ltr,
          textScaler: MediaQuery.textScalerOf(context),
        )..layout();
        final gutter = (digits.width.ceilToDouble() + 8).clamp(
          22.0,
          bounds.maxWidth * .28,
        );
        digits.dispose();
        return ClipRRect(
          borderRadius: BorderRadius.circular(10),
          child: ColoredBox(
            color: p.bg,
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                _toolbar(p, wide, split),
                ConstrainedBox(
                  constraints: const BoxConstraints(maxHeight: 460),
                  child: SelectionArea(
                    child: ListView.builder(
                      primary: false,
                      shrinkWrap: true,
                      padding: EdgeInsets.zero,
                      itemCount: rowCount,
                      itemBuilder: (context, index) {
                        final header = headers.lastKeyBefore(index + 1)!;
                        final i = headers[header]!;
                        if (index == header) return _header(p, i);
                        final row = index - header - 1;
                        final hunk = _hunks[i];
                        if (!split) {
                          return _cell(p, hunk.lines[row], gutter, null);
                        }
                        final (left, right) = hunk.pairs[row];
                        return IntrinsicHeight(
                          child: Row(
                            crossAxisAlignment: CrossAxisAlignment.stretch,
                            children: [
                              Expanded(child: _cell(p, left, gutter, false)),
                              VerticalDivider(
                                width: 1,
                                thickness: 1,
                                color: p.divider,
                              ),
                              Expanded(child: _cell(p, right, gutter, true)),
                            ],
                          ),
                        );
                      },
                    ),
                  ),
                ),
              ],
            ),
          ),
        );
      },
    );
  }

  Widget _toolbar(FlintPalette p, bool wide, bool split) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(10, 6, 6, 6),
      child: Row(
        children: [
          Expanded(
            child: FittedBox(
              fit: BoxFit.scaleDown,
              alignment: Alignment.centerLeft,
              child: Row(
                spacing: 10,
                children: [
                  if (wide)
                    Text(
                      '${_hunks.length} 个变更块',
                      style: FlintText.style(
                        size: 12,
                        weight: FontWeight.w500,
                        color: p.fg,
                      ),
                    ),
                  Text(
                    '+$_added',
                    style: FlintText.style(
                      size: 12,
                      monospace: true,
                      color: p.diffAddFg,
                    ),
                  ),
                  Text(
                    '−$_removed',
                    style: FlintText.style(
                      size: 12,
                      monospace: true,
                      color: p.diffDelFg,
                    ),
                  ),
                ],
              ),
            ),
          ),
          ClipRRect(
            borderRadius: BorderRadius.circular(10),
            child: DecoratedBox(
              decoration: BoxDecoration(
                color: p.surface,
                border: p.hairline,
                borderRadius: BorderRadius.circular(10),
              ),
              child: Padding(
                padding: const EdgeInsets.all(2),
                child: Row(
                  children: [
                    FlintButton(
                      outlined: true,
                      label: '统一',
                      size: FlintButtonSize.compact,
                      selected: !split,
                      onPressed: () => _selectMode(false),
                    ),
                    FlintButton(
                      outlined: true,
                      label: '并排',
                      size: FlintButtonSize.compact,
                      selected: split,
                      tooltip: wide ? '旧版在左，新版在右' : '将检查器拉宽至 520 像素以并排查看',
                      onPressed: wide ? () => _selectMode(true) : null,
                    ),
                  ],
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _header(FlintPalette p, int i) {
    final hunk = _hunks[i];
    final folded = _folded.contains(i);
    final quote = widget.onQuote;
    return ColoredBox(
      color: p.diffHunkBg,
      child: SelectionContainer.disabled(
        child: Padding(
          padding: const EdgeInsets.all(3),
          child: Row(
            spacing: 4,
            children: [
              Expanded(
                child: Semantics(
                  expanded: !folded,
                  child: FlintButton(
                    outlined: true,
                    size: FlintButtonSize.compact,
                    icon: folded
                        ? FlintGlyph.chevronRight
                        : FlintGlyph.chevronDown,
                    label: hunk.header,
                    tooltip: hunk.header,
                    alignment: Alignment.centerLeft,
                    padding: const EdgeInsets.symmetric(horizontal: 6),
                    labelStyle: FlintText.style(
                      monospace: true,
                      size: 11.5,
                      color: p.muted,
                    ),
                    onPressed: () => setState(() {
                      if (folded) {
                        _folded.remove(i);
                      } else {
                        _folded.add(i);
                      }
                    }),
                  ),
                ),
              ),
              if (quote != null)
                FlintButton(
                  outlined: true,
                  label: '引用',
                  icon: FlintGlyph.quote,
                  tooltip: '引用此变更块到输入框',
                  size: FlintButtonSize.compact,
                  onPressed: () => quote(
                    hunk.quote(
                      widget.path,
                      partial: widget.partial && i == _hunks.length - 1,
                    ),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }

  // null = unified gutters, false = old column, true = new column.
  Widget _cell(FlintPalette p, _Line? line, double gutter, bool? right) {
    if (line == null) return ColoredBox(color: p.sidebar);
    final bg = line.added
        ? p.diffAddBg
        : line.removed
        ? p.diffDelBg
        : p.bg;
    final fg = line.added
        ? p.diffAddFg
        : line.removed
        ? p.diffDelFg
        : p.muted;
    final edits = line.replacement?.words;
    final mark = line.added
        ? '+'
        : line.removed
        ? '−'
        : '';
    Widget number(int? value) => SizedBox(
      width: gutter,
      child: FittedBox(
        fit: BoxFit.scaleDown,
        alignment: Alignment.topRight,
        child: Text(
          value?.toString() ?? '',
          maxLines: 1,
          textAlign: TextAlign.right,
          style: FlintText.style(
            size: 11,
            monospace: true,
            color: fg,
            height: 1.75,
          ),
        ),
      ),
    );
    return ColoredBox(
      color: bg,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(0, 1, 6, 1),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            SelectionContainer.disabled(
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  if (right != true) number(line.oldNumber),
                  if (right != false) number(line.newNumber),
                  SizedBox(
                    width: 18,
                    child: Text(
                      mark,
                      textAlign: TextAlign.center,
                      style: FlintText.style(
                        size: 12,
                        monospace: true,
                        color: fg,
                        height: 1.6,
                      ),
                    ),
                  ),
                ],
              ),
            ),
            Expanded(
              child: SingleChildScrollView(
                key: ObjectKey(line),
                primary: false,
                scrollDirection: Axis.horizontal,
                child: Text.rich(
                  buildHighlightedCodeSpan(
                    line.code,
                    language: widget.path,
                    dark: Theme.of(context).brightness == Brightness.dark,
                    palette: p,
                    fontSize: 12,
                    height: 1.6,
                    changes:
                        (line.added ? edits?.added : edits?.removed) ??
                        const [],
                    changeBackground: Color.lerp(bg, fg, .22),
                  ),
                  textDirection: TextDirection.ltr,
                  softWrap: false,
                ),
              ),
            ),
          ],
        ),
      ),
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
        borderRadius: BorderRadius.circular(10),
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
        color: danger ? p.elevated : p.surface,
        borderRadius: BorderRadius.circular(10),
      ),
      child: Row(
        spacing: 8,
        children: [
          Expanded(
            child: Text(text, style: FlintText.style(size: 12, color: p.fg)),
          ),
          if (actionLabel != null && onAction != null)
            FlintButton(
              outlined: true,
              size: FlintButtonSize.compact,
              label: actionLabel!,
              tonal: true,
              onPressed: onAction,
            ),
          FlintButton(
            outlined: true,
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
        border: p.hairline,
        borderRadius: BorderRadius.circular(10),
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
          Wrap(
            runSpacing: 8,
            alignment: WrapAlignment.end,
            spacing: 8,
            children: [
              FlintButton(
                outlined: true,
                label: '拒绝',
                tonal: true,
                disabledTooltip: '正在处理 Git 操作，请稍候',
                onPressed: busy ? null : onDeny,
              ),
              FlintButton(
                outlined: true,
                label: '批准执行',
                danger: true,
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
