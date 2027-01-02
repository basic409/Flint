import 'dart:async';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ui/inspector.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/worktree_cockpit.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'visual_matchers.dart';

const _stats = WorktreeStats(
  head: 'head',
  dirtyFiles: 3,
  insertions: 124,
  deletions: 18,
  ahead: 5,
  behind: 2,
);
const _task = WorkspaceWorktree(
  branch: 'flint/task-14cfbb657ee127091cc34765',
  baseCommit: 'base',
  sessionId: 's-1',
  title: '改进并行任务进度',
  turnId: 'turn-7',
  active: true,
  stats: _stats,
  mergeCheck: MergeCheck.conflicts,
);
const _orphan = WorkspaceWorktree(
  branch: 'flint/archived',
  baseCommit: 'base',
  active: false,
  mergeCheck: MergeCheck.unavailable,
);

DesktopReplyWorkspaceWorktrees _list(
  List<WorkspaceWorktree> trees, {
  int workspaceId = 4,
  String? after,
}) => DesktopReplyWorkspaceWorktrees(
  workspaceId: workspaceId,
  targetBranch: 'main',
  targetHead: 'tip',
  worktrees: trees,
  nextAfter: after,
);

DesktopReplyWorktreeMergePreflight _result(MergeCheck check) =>
    DesktopReplyWorktreeMergePreflight(
      workspaceId: 4,
      sessionId: _task.sessionId!,
      turnId: _task.turnId!,
      branch: _task.branch,
      targetBranch: 'main',
      targetHead: 'tip',
      mergeBase: 'base',
      stats: const WorktreeStats(
        head: 'new',
        dirtyFiles: 4,
        insertions: 101,
        deletions: 9,
        ahead: 6,
        behind: 2,
      ),
      mergeCheck: check,
      conflicts: check == MergeCheck.conflicts
          ? const ['lib/state.dart', 'docs/合并说明.md']
          : const [],
      files: const [
        MergeFile(path: 'lib/state.dart', insertions: 23, deletions: 6),
        MergeFile(path: 'lib/ui/inspector.dart', insertions: 78, deletions: 3),
        MergeFile(path: 'assets/logo.png'),
      ],
    );

typedef _Command = Future<DesktopReply> Function(DesktopCommand);

Future<void> _mount(
  WidgetTester tester,
  _Command command, {
  HistoryPipeOpener? openPipe,
  int workspaceId = 4,
  int tab = worktreeTab,
  bool visible = true,
  bool running = false,
  double width = 380,
  Brightness brightness = Brightness.light,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(brightness),
      home: Scaffold(
        body: Align(
          alignment: Alignment.centerRight,
          child: SizedBox(
            width: width,
            child: StatefulBuilder(
              builder: (context, rebuild) => FlintInspector(
                session: null,
                workspaceRunning: running,
                workspace: Workspace(
                  workspaceId: workspaceId,
                  name: 'Flint',
                  rootPath: 'repo',
                ),
                tab: tab,
                visible: visible,
                onTabChanged: (next) => rebuild(() => tab = next),
                onClose: () {},
                command: command,
                openPipe: openPipe,
              ),
            ),
          ),
        ),
      ),
    ),
  );
  await tester.pump();
}

Future<void> _tap(WidgetTester tester, String label) async {
  final button = find.text(label);
  await tester.ensureVisible(button);
  await tester.tap(button);
  await tester.pumpAndSettle();
}

final class _ReviewPipe extends HistoryPipe {
  _ReviewPipe(this.onApprove, {this.mismatch = false});

  final VoidCallback onApprove;
  final bool mismatch;
  final sent = <DesktopCommand>[];

  @override
  Future<T> request<T>(Object message) async {
    sent.add(message as DesktopCommand);
    if (message is DesktopCommandPruneStaleWorktrees) {
      return DesktopReplyGitApproval(
        requestId: 'ticket',
        operation: 'git_discard',
        target: 'worktrees/archived',
        arguments: [
          'workspace-4',
          _orphan.branch,
          mismatch ? 'other' : _orphan.branch,
          'head',
        ],
        impact: '保留本地分支和提交。',
        risk: '无法在原位置恢复快照。',
        expiresAtMs: WireU64('9999999999999'),
        commits: const [],
      ) as T;
    }
    if ((message as DesktopCommandResolveGit).approved) {
      onApprove();
      return const DesktopReplyGitResult(operation: 'git_discard', head: 'head')
          as T;
    }
    return const DesktopReplyAccepted() as T;
  }

  @override
  Future<void> closeTransport() async {}
}

class _Inventory {
  bool removed = false;
  final commands = <DesktopCommand>[];
  final pipes = <_ReviewPipe>[];

  Future<HistoryPipe> open({bool mismatch = false}) async {
    final pipe = _ReviewPipe(() => removed = true, mismatch: mismatch);
    pipes.add(pipe);
    return pipe;
  }

  Future<DesktopReply> read(DesktopCommand cmd) async {
    commands.add(cmd);
    if (cmd is DesktopCommandListWorkspaceWorktrees) {
      return _list([_task, if (!removed) _orphan]);
    }
    final preview = cmd as DesktopCommandPruneStaleWorktrees;
    return DesktopReplyWorktreePrunePreview(
      workspaceId: 4,
      dryRun: true,
      candidates: preview.after == null
          ? [
              PruneCandidate(
                branch: _orphan.branch,
                status: PruneStatus.eligible,
              ),
              PruneCandidate(branch: _task.branch, status: PruneStatus.active),
            ]
          : const [
              PruneCandidate(branch: 'flint/dirty', status: PruneStatus.dirty),
            ],
      nextAfter: preview.after == null ? _task.branch : null,
    );
  }
}

void main() {
  testWidgets(
    'inspector appends a workspace panel, loads all pages only when open',
    (tester) async {
      expect(kInspectorPanels.map((p) => p.label), [
        '计划',
        '变更',
        '审批',
        '终端',
        'Git',
        '文件',
        '快照',
        '工作树',
      ]);
      final reads = <DesktopCommandListWorkspaceWorktrees>[];
      await _mount(tester, (cmd) async {
        reads.add(cmd as DesktopCommandListWorkspaceWorktrees);
        return cmd.after == null
            ? _list([_task], after: _task.branch)
            : _list([_orphan]);
      }, tab: 0);
      expect(reads, isEmpty);
      await tester.tap(find.byKey(const ValueKey('inspector-panel-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('工作树 · 合并预检与安全清理'));
      await tester.pumpAndSettle();
      expect(reads.map((r) => r.workspaceId), [4, 4]);
      expect(reads.map((r) => r.after), [null, _task.branch]);
      for (final label in [
        '受管工作树 · 2',
        '默认分支  main',
        _task.branch,
        _task.title!,
        '运行中',
        '未提交 3 个文件',
        '+124',
        '-18',
        '领先 5',
        '落后 2',
        '有冲突',
        _orphan.branch,
        '会话已删除',
        '暂无变更统计',
        '缺少会话，无法预检',
      ]) {
        expect(find.text(label), findsOneWidget);
      }
      expect(find.text('合并预检'), findsOneWidget);
    },
  );

  for (final check in MergeCheck.values) {
    testWidgets(
      'read-only preflight uses the owning turn and the default branch: $check',
      (tester) async {
        final commands = <DesktopCommand>[];
        await _mount(tester, (cmd) async {
          commands.add(cmd);
          return cmd is DesktopCommandListWorkspaceWorktrees
              ? _list([_task])
              : _result(check);
        });
        await _tap(tester, '合并预检');
        final request = commands.last as DesktopCommandPreflightMergeWorktree;
        expect(request.workspaceId, 4);
        expect(request.sessionId, _task.sessionId);
        expect(request.turnId, _task.turnId);
        expect(request.targetBranch, isNull);
        expect(find.text('+101'), findsOneWidget);
        expect(find.text('-9'), findsOneWidget);
        expect(find.text('lib/state.dart'), findsOneWidget);
        expect(find.text('+23'), findsOneWidget);
        expect(find.text('-6'), findsOneWidget);
        expect(find.text('二进制文件'), findsOneWidget);
        expect(
          find.text('可干净合入 · main'),
          check == MergeCheck.clean ? findsOneWidget : findsNothing,
        );
        if (check == MergeCheck.conflicts) {
          expect(find.text('2 个冲突文件 · main'), findsOneWidget);
          expect(find.text('docs/合并说明.md'), findsOneWidget);
          expect(find.text('其他变更'), findsOneWidget);
        }
        if (check == MergeCheck.unavailable) {
          expect(find.text('暂时无法判断冲突 · main'), findsOneWidget);
        }
        await _tap(tester, '收起预检');
        expect(find.text('lib/state.dart'), findsNothing);
        expect(find.text('+101'), findsOneWidget);
        expect(
          find.text('有冲突'),
          check == MergeCheck.conflicts ? findsOneWidget : findsNothing,
        );
        expect(commands, hasLength(2));
      },
    );
  }
  testWidgets(
    'refreshes inventory on workspace activity, not on every rebuild',
    (tester) async {
      var reads = 0;
      Future<DesktopReply> read(DesktopCommand cmd) async {
        reads++;
        return _list([if (reads > 1) _task]);
      }

      await _mount(tester, read);
      await _mount(tester, read);
      expect(reads, 1);
      await _mount(tester, read, running: true);
      await tester.pumpAndSettle();
      expect(reads, 2);
      expect(find.text('运行中'), findsOneWidget);
    },
  );

  testWidgets(
    'dry run protects active and dirty trees, back and cancel never remove',
    (tester) async {
      final inventory = _Inventory();
      await _mount(tester, inventory.read, openPipe: inventory.open);
      await _tap(tester, '清理预览');
      final previews = inventory.commands
          .whereType<DesktopCommandPruneStaleWorktrees>();
      expect(previews.map((p) => p.after), [null, _task.branch]);
      expect(
        previews.every(
          (p) => p.dryRun == true && p.branch == null && p.workspaceId == 4,
        ),
        isTrue,
      );
      expect(find.text('可清理 1 · 已跳过 2'), findsOneWidget);
      expect(find.text('已跳过 · 会话正在运行'), findsOneWidget);
      expect(find.text('已跳过 · 含未提交、未跟踪或忽略文件'), findsOneWidget);
      expect(find.text('核对清理项'), findsOneWidget);
      await _tap(tester, '返回');
      expect(inventory.pipes, isEmpty);
      await _tap(tester, '清理预览');
      await _tap(tester, '核对清理项');
      final pipe = inventory.pipes.single;
      expect(pipe.sent, hasLength(1));
      await _tap(tester, '取消');
      final resolve = pipe.sent.last as DesktopCommandResolveGit;
      expect(resolve.requestId, 'ticket');
      expect(resolve.approved, isFalse);
      expect(pipe.isClosed, isTrue);
      expect(inventory.removed, isFalse);
      expect(find.text('确认清理'), findsNothing);
    },
  );

  testWidgets(
    'only the selected branch is approved on the same pipe and refreshed',
    (tester) async {
      final inventory = _Inventory();
      await _mount(
        tester,
        inventory.read,
        openPipe: inventory.open,
        width: 260,
      );
      await _tap(tester, '清理预览');
      await _tap(tester, '核对清理项');
      final pipe = inventory.pipes.single;
      final proposal = pipe.sent.single as DesktopCommandPruneStaleWorktrees;
      expect(proposal.dryRun, isFalse);
      expect(proposal.branch, _orphan.branch);
      expect(proposal.workspaceId, 4);
      expect(proposal.after, isNull);
      expect(find.text('worktrees/archived'), findsOneWidget);
      expect(find.text('保留本地分支和提交。'), findsOneWidget);
      expect(find.text('无法在原位置恢复快照。'), findsOneWidget);
      expect(inventory.removed, isFalse);
      await _tap(tester, '确认清理');
      final resolution = pipe.sent.last as DesktopCommandResolveGit;
      expect(resolution.requestId, 'ticket');
      expect(resolution.approved, isTrue);
      expect(pipe.isClosed, isTrue);
      expect(inventory.removed, isTrue);
      expect(
        inventory.commands.whereType<DesktopCommandListWorkspaceWorktrees>(),
        hasLength(2),
      );
      expect(find.text(_orphan.branch), findsNothing);
      expect(find.text(_task.branch), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'a protected checkout at approval time reports rejection without retrying',
    (tester) async {
      final inventory = _Inventory();
      final pipe = _ReviewPipe(
        () => throw const BackendErrorRejected(reason: '会话仍在运行，不能回收'),
      );
      await _mount(tester, inventory.read, openPipe: () async => pipe);
      await _tap(tester, '清理预览');
      await _tap(tester, '核对清理项');
      await _tap(tester, '确认清理');
      expect(pipe.isClosed, isTrue);
      expect(pipe.sent.whereType<DesktopCommandResolveGit>(), hasLength(1));
      expect(find.text('会话仍在运行，不能回收'), findsOneWidget);
      expect(find.text('确认清理'), findsNothing);
      expect(find.text(_orphan.branch), findsOneWidget);
    },
  );

  testWidgets('unexpected branch in ticket is never offered for approval', (
    tester,
  ) async {
    final inventory = _Inventory();
    await _mount(
      tester,
      inventory.read,
      openPipe: () => inventory.open(mismatch: true),
    );
    await _tap(tester, '清理预览');
    await _tap(tester, '核对清理项');
    expect(find.text('确认清理'), findsNothing);
    expect(inventory.pipes.single.isClosed, isTrue);
    expect(inventory.removed, isFalse);
  });

  testWidgets(
    'leaving the inspector drops a pending approval and ignores late reads',
    (tester) async {
      final inventory = _Inventory();
      await _mount(tester, inventory.read, openPipe: inventory.open);
      await _tap(tester, '清理预览');
      await _tap(tester, '核对清理项');
      final reads = inventory.commands.length;
      await _mount(tester, inventory.read, visible: false);
      expect(inventory.pipes.single.isClosed, isTrue);
      expect(inventory.pipes.single.sent, hasLength(1));
      expect(inventory.commands.length, reads);
      final delayed = Completer<DesktopReply>();
      await _mount(tester, (_) => delayed.future);
      await _mount(
        tester,
        (_) async => _list([], workspaceId: 9),
        workspaceId: 9,
      );
      delayed.complete(_list([_task]));
      await tester.pumpAndSettle();
      expect(find.text(_task.branch), findsNothing);
      expect(find.text('当前工作区暂无受管工作树'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  for (final brightness in Brightness.values) {
    testWidgets(
      'neutral surfaces and narrow inspector with long paths: $brightness',
      (tester) async {
        final dark = brightness == Brightness.dark;
        final p = dark ? FlintPalette.dark : FlintPalette.light;
        await _mount(
          tester,
          (cmd) async => cmd is DesktopCommandListWorkspaceWorktrees
              ? _list([_task])
              : _result(MergeCheck.conflicts),
          width: 260,
          brightness: brightness,
        );
        await _tap(tester, '合并预检');
        final cockpit = find.byType(WorktreeCockpit);
        final sidebar = tester.widgetList<ColoredBox>(
          find.ancestor(of: cockpit, matching: find.byType(ColoredBox)),
        );
        expect(
          sidebar.map((box) => box.color),
          contains(dark ? const Color(0xFF161618) : const Color(0xFFF7F7F8)),
        );
        final surfaces = tester
            .widgetList<DecoratedBox>(
              find.descendant(of: cockpit, matching: find.byType(DecoratedBox)),
            )
            .map((box) => box.decoration)
            .whereType<BoxDecoration>();
        final card = surfaces.firstWhere((d) => d.border == p.hairline);
        expect(
          card.color,
          dark ? const Color(0xFF1C1C1F) : const Color(0xFFFFFFFF),
        );
        for (final d in surfaces) {
          expect(d.boxShadow, isNull);
          if (d.color != null && d.shape != BoxShape.circle) {
            expect(d.color, isFlintSurface);
          }
        }
        expect(
          tester.widget<Text>(find.text('+101')).style?.color,
          p.diffAddFg,
        );
        expect(tester.widget<Text>(find.text('-9')).style?.color, p.diffDelFg);
        expect(tester.takeException(), isNull);
      },
    );
  }
}
