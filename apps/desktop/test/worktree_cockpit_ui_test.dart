import 'dart:async';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/inspector.dart';
import 'package:flint/ui/markdown.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/worktree_cockpit.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/rendering.dart' show RenderRepaintBoundary;
import 'package:flutter/services.dart';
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
const _extra = [
  WorkspaceWorktree(
    branch: 'flint/Docs',
    baseCommit: 'base',
    title: '整理文档',
    active: false,
    mergeCheck: MergeCheck.unavailable,
  ),
  WorkspaceWorktree(
    branch: 'flint/Queue',
    baseCommit: 'base',
    title: '队列压测',
    active: false,
    mergeCheck: MergeCheck.unavailable,
  ),
];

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

DesktopReplyWorktreeMergePreflight _result(
  MergeCheck check, {
  String targetHead = 'tip',
  WorkspaceWorktree tree = _task,
  List<String>? conflicts,
}) => DesktopReplyWorktreeMergePreflight(
  workspaceId: 4,
  sessionId: tree.sessionId!,
  turnId: tree.turnId!,
  branch: tree.branch,
  targetBranch: 'main',
  targetHead: targetHead,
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
  conflicts:
      conflicts ??
      (check == MergeCheck.conflicts
          ? const ['lib/state.dart', 'docs/合并说明.md']
          : const []),
  files: const [
    MergeFile(path: 'lib/state.dart', insertions: 23, deletions: 6),
    MergeFile(path: 'lib/ui/inspector.dart', insertions: 78, deletions: 3),
    MergeFile(path: 'assets/logo.png'),
  ],
);

typedef _Command = Future<DesktopReply> Function(DesktopCommand);
const _surface = ValueKey('inspector-surface');

Future<void> _mount(
  WidgetTester tester,
  _Command command, {
  WorktreeSessionOpener? onSession,
  HistoryPipeOpener? openPipe,
  SessionController? session,
  int workspaceId = 4,
  int tab = worktreeTab,
  bool visible = true,
  bool running = false,
  Set<String> runningSessionIds = const {},
  double width = 380,
  Brightness brightness = Brightness.light,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(brightness),
      home: Scaffold(
        body: Align(
          alignment: Alignment.centerRight,
          child: RepaintBoundary(
            key: _surface,
            child: SizedBox(
              width: width,
              child: StatefulBuilder(
                builder: (context, rebuild) => FlintInspector(
                  session: session,
                  workspaceRunning: running || runningSessionIds.isNotEmpty,
                  runningSessionIds: runningSessionIds,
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
                  onOpenWorktreeSession: onSession,
                ),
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
  await tester.pump();
  await tester.tap(button);
  await tester.pumpAndSettle();
}

Future<void> _tapWhilePending(
  WidgetTester tester,
  String label,
  String progress,
  Completer<void> gate,
) async {
  final target = find.text(label);
  await tester.ensureVisible(target);
  await tester.pumpAndSettle();
  final point = tester.getCenter(target);
  await tester.tapAt(point);
  await tester.pump();
  expect(find.text(progress), findsOneWidget);
  expect(find.byType(FlintSpinner), findsOneWidget);
  await tester.tapAt(point);
  await tester.pump(const Duration(milliseconds: 180));
  expect(find.text(progress), findsOneWidget);
  gate.complete();
  await tester.pumpAndSettle();
  expect(find.byType(FlintSpinner), findsNothing);
}

Future<Uint32List> _pixels(WidgetTester tester) async {
  final boundary = tester.renderObject<RenderRepaintBoundary>(
    find.byKey(_surface),
  );
  return (await tester.runAsync(() async {
    final image = await boundary.toImage();
    final data = await image.toByteData(format: ui.ImageByteFormat.rawRgba);
    image.dispose();
    return data!.buffer.asUint32List();
  }))!;
}

// Compare a three-pixel strip on every side and the rounded corners. The
// interior must actually change, so a missing hover/focus state cannot pass.
void _expectClipped(
  Uint32List before,
  Uint32List after,
  Rect bounds,
  int width,
) {
  final rounded = RRect.fromRectAndRadius(
    bounds,
    const Radius.circular(8),
  ).inflate(1);
  var changed = 0;
  for (var y = bounds.top.floor() - 3; y < bounds.bottom.ceil() + 3; y++) {
    for (var x = bounds.left.floor() - 3; x < bounds.right.ceil() + 3; x++) {
      final i = y * width + x;
      if (before[i] == after[i]) continue;
      if (!rounded.contains(Offset(x + .5, y + .5))) {
        fail('Unexpected paint at ($x, $y) outside $bounds');
      }
      changed++;
    }
  }
  expect(changed, greaterThan(10), reason: 'No visual response inside $bounds');
}

Future<void> _exercise(
  WidgetTester tester,
  TestGesture mouse,
  Finder target,
) async {
  final surface = tester.getRect(find.byKey(_surface));
  final rect = tester.getRect(target);
  final local = rect.shift(-surface.topLeft);
  final clips = find.descendant(of: target, matching: find.byType(ClipRRect));
  expect(tester.getRect(clips.first), rect);
  final before = await _pixels(tester);
  await mouse.moveTo(rect.center);
  await tester.pumpAndSettle();
  expect(tester.getRect(target), rect);
  _expectClipped(before, await _pixels(tester), local, surface.width.toInt());
  await mouse.moveTo(Offset.zero);
  await tester.pumpAndSettle();

  final field = find.descendant(of: target, matching: find.byType(TextField));
  final node = field.evaluate().isNotEmpty
      ? tester.widget<TextField>(field).focusNode!
      : Focus.of(
          tester.element(
            find
                .descendant(
                  of: target,
                  matching: find.byWidgetPredicate(
                    (w) => w is Text || w is FlintIcon,
                  ),
                )
                .first,
          ),
        );
  node.requestFocus();
  await tester.pump();
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 200));
  expect(node.hasPrimaryFocus, isTrue);
  expect(tester.getRect(target), rect);
  _expectClipped(before, await _pixels(tester), local, surface.width.toInt());
  node.unfocus();
  await tester.pumpAndSettle();
}

final class _ReviewPipe extends HistoryPipe {
  _ReviewPipe(
    this.onApprove, {
    this.arguments,
    this.target = 'worktrees/archived',
  });

  final VoidCallback onApprove;
  final List<String>? arguments;
  final String target;
  final sent = <DesktopCommand>[];
  Completer<void>? gate;

  @override
  Future<T> request<T>(Object message) async {
    sent.add(message as DesktopCommand);
    if (message is DesktopCommandPruneStaleWorktrees) {
      return DesktopReplyGitApproval(
        requestId: 'ticket',
        operation: 'git_discard',
        target: target,
        arguments:
            arguments ??
            ['workspace-4', _orphan.branch, _orphan.branch, 'head'],
        impact: '保留本地分支和提交。',
        risk: '无法在原位置恢复快照。',
        expiresAtMs: WireU64('9999999999999'),
        commits: const [],
      ) as T;
    }
    if ((message as DesktopCommandResolveGit).approved) {
      await gate?.future;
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

  Future<HistoryPipe> open() async {
    final pipe = _ReviewPipe(() => removed = true);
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

const _clean = WorkspaceWorktree(
  sessionId: 'chat-4',
  turnId: 'first',
  title: '搜索关键词高亮',
  branch: 'flint/task-14cfbb657ee127091cc34765',
  baseCommit: 'base',
  active: false,
  stats: WorktreeStats(
    head: 'tip2',
    dirtyFiles: 0,
    insertions: 7,
    deletions: 2,
    ahead: 1,
    behind: 0,
  ),
  mergeCheck: MergeCheck.clean,
);
DesktopReplyWorktreeMergePreflight _cleanReview() =>
    DesktopReplyWorktreeMergePreflight(
      workspaceId: 4,
      sessionId: _clean.sessionId!,
      turnId: 'first',
      branch: _clean.branch,
      targetBranch: 'main',
      targetHead: 'tip',
      mergeBase: 'tip',
      stats: _clean.stats!,
      mergeCheck: MergeCheck.clean,
      conflicts: const [],
      files: const [
        MergeFile(path: 'lib/search.dart', insertions: 7, deletions: 2),
      ],
    );

void main() {
  testWidgets(
    'search stays centered before and after typing at larger scales',
    (tester) async {
      final dispatcher = tester.platformDispatcher;
      addTearDown(dispatcher.clearTextScaleFactorTestValue);
      await _mount(tester, (_) async => _list([_clean, _orphan, ..._extra]));
      final field = find.byType(TextField);
      final icon = find.byWidgetPredicate(
        (w) => w is FlintIcon && w.glyph == FlintGlyph.search,
      );
      for (final scale in [1.0, 1.25, 1.5]) {
        dispatcher.textScaleFactorTestValue = scale;
        await tester.pumpAndSettle();
        final center = tester.getCenter(field).dy;
        for (final query in ['', '文档']) {
          await tester.enterText(field, query);
          await tester.pumpAndSettle();
          for (final target in [
            icon,
            find.byType(EditableText),
            if (query.isEmpty) find.text('搜索任务或分支') else find.byTooltip('清空搜索'),
          ]) {
            expect(tester.getCenter(target).dy, closeTo(center, 0.75));
          }
        }
      }
    },
  );

  testWidgets(
    'refresh locks across pages and resets hidden or retired filters',
    (tester) async {
      final pending = Completer<DesktopReply>();
      final rows = [_clean, _orphan, ..._extra];
      final reads = <String?>[];
      Future<DesktopReply> read(DesktopCommand command) async {
        final request = command as DesktopCommandListWorkspaceWorktrees;
        reads.add(request.after);
        return switch (reads.length) {
          1 => _list(rows.take(2).toList(), after: 'next'),
          2 => _list([], after: 'missing'),
          3 => _list(_extra),
          4 => _list([], after: 'tail'),
          5 => pending.future,
          _ => _list(rows, workspaceId: request.workspaceId),
        };
      }

      await _mount(tester, read);
      await tester.pumpAndSettle();
      final field = find.byType(TextField);
      await tester.enterText(field, 'queue');
      await tester.pumpAndSettle();
      expect(find.text('队列压测'), findsOneWidget);
      expect(reads, [null, 'next', 'missing']);
      final refresh = find.byWidgetPredicate(
        (w) => w is FlintButton && w.tooltip == '刷新工作树',
      );
      final press = tester.widget<FlintButton>(refresh).onPressed!;
      press();
      press();
      await tester.pump();
      press();
      await tester.pump();
      expect(reads, [null, 'next', 'missing', null, 'tail']);
      expect(tester.widget<FlintButton>(refresh).onPressed, isNull);
      expect(field, findsNothing);
      pending.complete(_list([]));
      await tester.pumpAndSettle();
      expect(find.text('当前工作区暂无受管工作树'), findsOneWidget);
      await tester.tap(refresh);
      await tester.pumpAndSettle();
      expect(tester.widget<TextField>(field).controller!.text, isEmpty);
      await tester.enterText(field, 'xyz');
      await tester.pumpAndSettle();
      expect(find.text('没有匹配的任务或分支'), findsOneWidget);
      await _mount(tester, read, workspaceId: 9);
      await tester.pumpAndSettle();
      expect(tester.widget<TextField>(field).controller!.text, isEmpty);
      expect(find.text(_clean.title!), findsOneWidget);
      expect(reads, hasLength(7));
    },
  );

  testWidgets(
    'four trees filter locally without narrowing the cleanup review',
    (tester) async {
      final inventory = _Inventory();
      var reads = 0;
      await _mount(tester, (cmd) async {
        if (cmd is DesktopCommandListWorkspaceWorktrees) {
          reads++;
          return _list([_clean, _orphan, if (reads == 1) ..._extra]);
        }
        return inventory.read(cmd);
      }, width: 280);
      await tester.pumpAndSettle();
      final field = find.byType(TextField);
      for (final (query, match) in [
        ('  文档 ', '整理文档'),
        ('QUEUE', '队列压测'),
        ('TASK/14CFBB', _clean.title!),
        ('flint/task-14cf', _clean.title!),
        ('xyz', '没有匹配的任务或分支'),
      ]) {
        await tester.enterText(field, query);
        await tester.pumpAndSettle();
        expect(find.text(match), findsOneWidget);
        expect(find.text(_orphan.branch), findsNothing);
      }
      expect(reads, 1);
      await _tap(tester, '清理预览');
      expect(field, findsNothing);
      expect(find.text('核对清理项'), findsOneWidget);
      await _tap(tester, '返回');
      expect(find.text('没有匹配的任务或分支'), findsOneWidget);
      await tester.tap(find.byTooltip('清空搜索'));
      await tester.pumpAndSettle();
      expect(find.text(_orphan.branch), findsOneWidget);
      await tester.enterText(field, 'xyz');
      await tester.tap(find.byTooltip('刷新工作树'));
      await tester.pumpAndSettle();
      expect(field, findsNothing);
      expect(find.text(_clean.title!), findsOneWidget);
      expect(reads, 2);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('preflight expands and folds in place and rechecks on reopen', (
    tester,
  ) async {
    var checks = 0;
    await _mount(
      tester,
      (cmd) async {
        if (cmd is DesktopCommandListWorkspaceWorktrees) return _list([_clean]);
        checks++;
        return _cleanReview();
      },
      width: 280,
      onSession: (_, _, _) async {},
    );
    await tester.pumpAndSettle();
    final card = find.byType(InspectorFrame);
    double height() => tester.getSize(card).height;
    final folded = height();
    await tester.tap(find.text('合并预检'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 90));
    final opening = height();
    await tester.pump(const Duration(milliseconds: 130));
    final expanded = height();
    expect(opening, allOf(greaterThan(folded), lessThan(expanded)));
    await tester.tap(find.text('收起预检'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 80));
    expect(height(), allOf(greaterThan(folded), lessThan(expanded)));
    await tester.pump(const Duration(milliseconds: 90));
    expect(height(), folded);
    expect(find.text('合入 main'), findsNothing);
    await _tap(tester, '合并预检');
    expect(checks, 2);
    expect(tester.takeException(), isNull);
  });

  for (final tone in Brightness.values) {
    testWidgets('mouse and focus stay inside rounded controls · $tone', (
      tester,
    ) async {
      await _mount(
        tester,
        (cmd) async => cmd is DesktopCommandListWorkspaceWorktrees
            ? _list([_clean, _orphan, ..._extra])
            : _cleanReview(),
        brightness: tone,
        width: 320,
        onSession: (_, _, _) async {},
      );
      await tester.pumpAndSettle();
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer(location: Offset.zero);
      addTearDown(mouse.removePointer);
      Finder button(Finder root) =>
          find.descendant(of: root, matching: find.byType(TextButton));
      for (final target in [
        button(find.byKey(const ValueKey('inspector-panel-picker'))),
        button(find.byTooltip('关闭检查器 (Ctrl+Alt+B)')),
        button(find.byTooltip('刷新工作树')),
        find.widgetWithText(TextButton, '清理预览'),
        find.widgetWithText(TextButton, '新建隔离任务'),
        find.ancestor(
          of: find.byType(FlintField),
          matching: find.byType(InspectorFrame),
        ),
        find.widgetWithText(TextButton, 'task/14cfbb'),
        find.widgetWithText(TextButton, '打开会话').first,
        find.widgetWithText(TextButton, '合并预检').first,
      ]) {
        await _exercise(tester, mouse, target);
      }
      await _tap(tester, '合并预检');
      for (final label in ['Merge', '合入 main', 'lib/search.dart']) {
        await _exercise(tester, mouse, find.widgetWithText(TextButton, label));
      }
      for (final element in find.byType(TextButton).evaluate()) {
        final style = TextButtonTheme.of(element).style!;
        expect(style.splashFactory, NoSplash.splashFactory);
        final button = element.widget as TextButton;
        for (final state in [
          WidgetState.hovered,
          WidgetState.focused,
          WidgetState.pressed,
          WidgetState.disabled,
        ]) {
          expect(
            button.style!.mouseCursor!.resolve({state}),
            anyOf(SystemMouseCursors.basic, SystemMouseCursors.click),
          );
          expect(style.shadowColor!.resolve({state}), Colors.transparent);
          expect(style.overlayColor!.resolve({state}), Colors.transparent);
          expect(style.surfaceTintColor!.resolve({state}), Colors.transparent);
          expect(style.elevation!.resolve({state}), 0);
        }
      }
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets(
    'open a bound chat, copy the full ref and switch on isolated creation',
    (tester) async {
      final opened = <String>[];
      final creation = Completer<void>();
      String? copied;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copied = (call.arguments as Map)['text'] as String;
          }
          return null;
        },
      );
      await _mount(
        tester,
        (cmd) async {
          if (cmd is DesktopCommandListWorkspaceWorktrees) {
            return _list([_clean]);
          }
          final create = cmd as DesktopCommandCreateWorktreeSession;
          await creation.future;
          expect(create.workspaceId, 4);
          expect(create.baseBranch, 'main');
          return DesktopReplyCreated(
            session: ChatSession(
              sessionId: 'chat-5',
              workspaceId: 4,
              label: '新对话',
              after: WireU64('0'),
            ),
          );
        },
        onSession: (id, created, git) async {
          expect(git, isFalse);
          if (created != null) expect(created.sessionId, id);
          opened.add(id);
        },
      );
      await tester.pumpAndSettle();
      expect(find.text(_clean.branch), findsNothing);
      expect(find.byTooltip(_clean.branch), findsOneWidget);
      await _tap(tester, 'task/14cfbb');
      expect(copied, _clean.branch);
      expect(find.text('已复制'), findsOneWidget);
      final feedback = find.ancestor(
        of: find.text('已复制'),
        matching: find.byType(AnimatedSwitcher),
      );
      expect(
        tester.widget<AnimatedSwitcher>(feedback.first).duration,
        const Duration(milliseconds: 160),
      );
      await tester.pump(const Duration(milliseconds: 1500));
      await tester.pumpAndSettle();
      expect(find.text('已复制'), findsNothing);
      expect(opened, isEmpty);
      await _tap(tester, _clean.title!);
      await _tap(tester, '打开会话');
      await _tapWhilePending(tester, '新建隔离任务', '正在创建', creation);
      expect(opened, ['chat-4', 'chat-4', 'chat-5']);
    },
  );

  testWidgets(
    'conflict opens its exact Git diff and returns to the projection',
    (tester) async {
      await _mount(tester, (cmd) async {
        if (cmd is DesktopCommandListWorkspaceWorktrees) return _list([_task]);
        if (cmd is DesktopCommandPreflightMergeWorktree) {
          return _result(MergeCheck.conflicts);
        }
        final file = cmd as DesktopCommandWorktreeFileDiff;
        expect(
          [
            file.sessionId,
            file.turnId,
            file.path,
            file.sourceHead,
            file.targetHead,
          ],
          ['s-1', 'turn-7', 'docs/合并说明.md', 'new', 'tip'],
        );
        return DesktopReplyWorktreeFileDiff(
          sessionId: file.sessionId,
          turnId: file.turnId,
          path: file.path,
          diff: '@@ -1 +1 @@\n-a\n+b',
        );
      });
      await _tap(tester, '合并预检');
      expect(find.text('合入 main'), findsNothing);
      final file = tester.widget<TextButton>(
        find.ancestor(
          of: find.text('docs/合并说明.md'),
          matching: find.byType(TextButton),
        ),
      );
      expect(
        file.style?.mouseCursor?.resolve({WidgetState.disabled}),
        SystemMouseCursors.basic,
      );
      await _tap(tester, 'docs/合并说明.md');
      expect(find.byType(FlintDiffView), findsOneWidget);
      await tester.tap(find.byTooltip('返回合并预检'));
      await tester.pumpAndSettle();
      expect(find.text('2 个冲突文件 · main'), findsOneWidget);
    },
  );

  for (final (scenario, width, brightness) in [
    ('approve', 280.0, Brightness.light),
    ('approve', 320.0, Brightness.dark),
    ('squash', 280.0, Brightness.dark),
    ('squash', 320.0, Brightness.light),
    ('deny', 320.0, Brightness.light),
    ('stale', 280.0, Brightness.light),
    ('strategy', 280.0, Brightness.dark),
    ('busy', 320.0, Brightness.dark),
  ]) {
    testWidgets('merge approval · $scenario · $width · $brightness', (
      tester,
    ) async {
      final squash = scenario == 'squash' || scenario == 'strategy';
      var reads = 0;
      final resolutions = <bool>[];
      final commit = Completer<void>();
      await _mount(
        tester,
        (cmd) async {
          if (cmd is DesktopCommandListWorkspaceWorktrees) {
            reads++;
            return _list([_clean]);
          }
          if (cmd is DesktopCommandPreflightMergeWorktree) {
            return _cleanReview();
          }
          if (cmd is DesktopCommandMergeWorktreeBack) {
            expect(cmd.sourceHead, 'tip2');
            expect(cmd.targetHead, 'tip');
            expect(cmd.workspaceId, 4);
            expect(cmd.sessionId, _clean.sessionId);
            expect(cmd.turnId, _clean.turnId);
            expect(cmd.targetBranch, 'main');
            expect(
              cmd.strategy,
              squash ? MergeStrategy.squash : MergeStrategy.merge,
            );
            return DesktopReplyGitApproval(
              requestId: 'merge-1',
              operation: 'git_merge',
              target: 'repo',
              arguments: [
                'chat-4',
                'first',
                _clean.branch,
                'tip2',
                'main',
                scenario == 'stale' ? 'moved' : 'tip',
                scenario == 'squash' ? 'Squash' : 'Merge',
                '1',
                '1',
                '7',
                '2',
                'lib/search.dart',
              ],
              impact: '保留任务分支',
              risk: '修改目标分支',
              expiresAtMs: WireU64('9999999999999'),
              commits: const [GitCommit(hash: 'tip2', subject: '新增高亮')],
            );
          }
          final resolve = cmd as DesktopCommandResolveGit;
          expect(resolve.requestId, 'merge-1');
          resolutions.add(resolve.approved);
          if (resolve.approved) await commit.future;
          return resolve.approved
              ? const DesktopReplyGitResult(
                  operation: 'git_merge',
                  head: 'new-head',
                )
              : const DesktopReplyAccepted();
        },
        running: scenario == 'busy',
        width: width,
        brightness: brightness,
      );
      await _tap(tester, '合并预检');
      if (scenario == 'busy') {
        expect(find.text('合入 main'), findsNothing);
        return;
      }
      if (squash) {
        await _tap(tester, 'Merge');
        await _tap(tester, '压缩提交 · Squash');
        expect(find.text('Squash'), findsOneWidget);
      }
      await _tap(tester, '合入 main');
      expect(resolutions, isEmpty);
      if (scenario == 'stale' || scenario == 'strategy') {
        expect(find.text('批准并合入'), findsNothing);
        return;
      }
      final label = squash ? 'Squash' : 'Merge';
      expect(find.text('$label · 1 个提交 · 1 个文件'), findsOneWidget);
      expect(find.text('来源提交  tip2'), findsOneWidget);
      expect(find.text('目标提交  tip'), findsOneWidget);
      expect(tester.takeException(), isNull);
      final approve = scenario == 'approve' || scenario == 'squash';
      if (approve) {
        await _tapWhilePending(tester, '批准并合入', '正在合入', commit);
      } else {
        await _tap(tester, '取消');
      }
      expect(resolutions, [approve]);
      expect(reads, approve ? 2 : 1);
      if (approve) expect(find.textContaining('已合入 main'), findsOneWidget);
    });
  }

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
        'task/14cfbb',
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

  testWidgets(
    'empty intermediate pages continue and empty previews can return',
    (tester) async {
      await _mount(tester, (cmd) async {
        if (cmd is DesktopCommandListWorkspaceWorktrees) {
          return cmd.after == null ? _list([], after: 'gone') : _list([_task]);
        }
        return const DesktopReplyWorktreePrunePreview(
          workspaceId: 4,
          dryRun: true,
          candidates: [],
        );
      });
      expect(find.text('受管工作树 · 1'), findsOneWidget);
      await _tap(tester, '清理预览');
      expect(find.text('暂无可清理的工作树'), findsOneWidget);
      await _tap(tester, '返回');
      expect(find.text('task/14cfbb'), findsOneWidget);
    },
  );

  for (final invalid in ['cursor', 'duplicate', 'base']) {
    testWidgets('invalid page ($invalid) never exposes partial results', (
      tester,
    ) async {
      var reads = 0;
      await _mount(tester, (cmd) async {
        reads++;
        if (reads == 1) return _list([_task], after: 'first');
        return switch (invalid) {
          'cursor' => _list([_orphan], after: 'first'),
          'duplicate' => _list([_task]),
          _ => const DesktopReplyWorkspaceWorktrees(
            workspaceId: 4,
            targetBranch: 'main',
            targetHead: 'new-head',
            worktrees: [_orphan],
          ),
        };
      });
      await tester.pumpAndSettle();
      expect(reads, 2);
      expect(find.text('task/14cfbb'), findsNothing);
      expect(find.textContaining('请刷新'), findsOneWidget);
    });
  }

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
    'a parallel session ending retires its review even while another runs',
    (tester) async {
      final inventory = _Inventory();
      Future<void> update(Set<String> ids) => _mount(
        tester,
        inventory.read,
        openPipe: inventory.open,
        runningSessionIds: ids,
      );

      await update({'a', 'b'});
      await _tap(tester, '清理预览');
      await _tap(tester, '核对清理项');
      final pipe = inventory.pipes.single;
      await update({'b', 'a'});
      expect(pipe.isClosed, isFalse);
      expect(find.text('确认清理'), findsOneWidget);
      await update({'b'});
      await tester.pumpAndSettle();
      expect(pipe.isClosed, isTrue);
      expect(pipe.sent, hasLength(1));
      expect(find.text('确认清理'), findsNothing);
      expect(
        inventory.commands.whereType<DesktopCommandListWorkspaceWorktrees>(),
        hasLength(2),
      );
    },
  );

  testWidgets(
    'activity invalidates an in-flight page before it can replace fresh data',
    (tester) async {
      final stale = Completer<DesktopReply>();
      var reads = 0;
      Future<DesktopReply> read(DesktopCommand cmd) async {
        reads++;
        return reads == 1 ? stale.future : _list([_task]);
      }

      await _mount(tester, read);
      await _mount(tester, read, running: true);
      stale.complete(_list([_orphan], after: _orphan.branch));
      await tester.pumpAndSettle();
      expect(reads, 2);
      expect(find.text(_orphan.branch), findsNothing);
      expect(find.text('task/14cfbb'), findsOneWidget);
    },
  );

  testWidgets(
    'changing sessions in one workspace retires the outstanding ticket',
    (tester) async {
      final inventory = _Inventory();
      Future<void> select(String id) async {
        final session = SessionController(
          id,
          SessionFeed(HistoryPipe.desktop, SessionCursor(sessionId: id)),
          command: inventory.read,
        );
        addTearDown(session.dispose);
        await _mount(
          tester,
          inventory.read,
          session: session,
          openPipe: inventory.open,
        );
      }

      await select('a');
      await _tap(tester, '清理预览');
      await _tap(tester, '核对清理项');
      await select('b');
      await tester.pumpAndSettle();
      expect(inventory.pipes.single.isClosed, isTrue);
      expect(inventory.pipes.single.sent, hasLength(1));
      expect(find.text('确认清理'), findsNothing);
      expect(find.text('受管工作树 · 2'), findsOneWidget);
    },
  );

  testWidgets(
    'activity while opening a review never sends the stale proposal',
    (tester) async {
      final inventory = _Inventory();
      final connection = Completer<HistoryPipe>();
      await _mount(tester, inventory.read, openPipe: () => connection.future);
      await _tap(tester, '清理预览');
      await tester.tap(find.text('核对清理项'));
      await tester.pump();
      await _mount(tester, inventory.read, running: true);
      final pipe = await inventory.open();
      connection.complete(pipe);
      await tester.pumpAndSettle();
      expect(pipe.isClosed, isTrue);
      expect(inventory.pipes.single.sent, isEmpty);
      expect(find.text('确认清理'), findsNothing);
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
    'eligible preview cannot override active, dirty or unrecognized inventory',
    (tester) async {
      const dirty = WorkspaceWorktree(
        branch: 'flint/dirty',
        baseCommit: 'base',
        active: false,
        stats: _stats,
        mergeCheck: MergeCheck.clean,
      );
      await _mount(tester, (cmd) async {
        if (cmd is DesktopCommandListWorkspaceWorktrees) {
          return _list([_task, dirty]);
        }
        return DesktopReplyWorktreePrunePreview(
          workspaceId: 4,
          dryRun: true,
          candidates: [
            for (final tree in [_task, dirty, _orphan])
              PruneCandidate(
                branch: tree.branch,
                sessionId: tree.sessionId,
                turnId: tree.turnId,
                status: PruneStatus.eligible,
              ),
          ],
        );
      });
      await _tap(tester, '清理预览');
      expect(find.text('核对清理项'), findsNothing);
      expect(find.text('可清理 0 · 已跳过 3'), findsOneWidget);
      expect(find.text('已跳过 · 会话正在运行'), findsOneWidget);
      expect(find.text('已跳过 · 含未提交、未跟踪或忽略文件'), findsOneWidget);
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
      final gate = pipe.gate = Completer<void>();
      await _tapWhilePending(tester, '确认清理', '正在清理工作树', gate);
      expect(pipe.sent.whereType<DesktopCommandResolveGit>(), hasLength(1));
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
      expect(find.text('task/14cfbb'), findsOneWidget);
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
      expect(
        inventory.commands.whereType<DesktopCommandListWorkspaceWorktrees>(),
        hasLength(2),
      );
    },
  );

  for (final field in ['session', 'turn', 'branch', 'head', null]) {
    testWidgets(
      'owned checkout requires a matching ticket (mismatch: $field)',
      (tester) async {
        const tree = WorkspaceWorktree(
          branch: 'flint/done',
          baseCommit: 'base',
          sessionId: 's-1',
          turnId: 't-2',
          active: false,
          mergeCheck: MergeCheck.clean,
          stats: WorktreeStats(
            head: 'head',
            dirtyFiles: 0,
            insertions: 0,
            deletions: 0,
            ahead: 1,
            behind: 0,
          ),
        );
        var removed = false;
        final pipe = _ReviewPipe(
          () => removed = true,
          arguments: [
            field == 'session' ? 'other' : tree.sessionId!,
            field == 'turn' ? 'other' : tree.turnId!,
            field == 'branch' ? 'other' : tree.branch,
            field == 'head' ? 'changed' : 'head',
          ],
          target: 'worktrees/${'segment/' * 48}done',
        );
        await _mount(
          tester,
          (cmd) async {
            if (cmd is DesktopCommandListWorkspaceWorktrees) {
              return _list([if (!removed) tree]);
            }
            return DesktopReplyWorktreePrunePreview(
              workspaceId: 4,
              dryRun: true,
              candidates: [
                PruneCandidate(
                  branch: tree.branch,
                  sessionId: tree.sessionId,
                  turnId: tree.turnId,
                  status: PruneStatus.eligible,
                ),
              ],
            );
          },
          width: 280,
          openPipe: () async => pipe,
        );
        await _tap(tester, '清理预览');
        await _tap(tester, '核对清理项');
        expect(pipe.sent, hasLength(1));
        expect(removed, isFalse);
        if (field == null) {
          expect(find.text(pipe.target), findsOneWidget);
          await _tap(tester, '确认清理');
          expect(removed, isTrue);
          expect(find.text('当前工作区暂无受管工作树'), findsOneWidget);
        } else {
          expect(find.textContaining('审批内容与工作树不符'), findsOneWidget);
          expect(find.text('核对清理项'), findsNothing);
          expect(find.text('受管工作树 · 1'), findsOneWidget);
        }
        expect(find.text('确认清理'), findsNothing);
        expect(pipe.isClosed, isTrue);
        expect(tester.takeException(), isNull);
      },
    );
  }

  testWidgets(
    'preflight after target movement cannot mix two comparison bases',
    (tester) async {
      await _mount(
        tester,
        (cmd) async => cmd is DesktopCommandListWorkspaceWorktrees
            ? _list([_task])
            : _result(MergeCheck.clean, targetHead: 'different'),
      );
      await _tap(tester, '合并预检');
      expect(find.text('可干净合入 · main'), findsNothing);
      expect(find.text('+124'), findsOneWidget);
      expect(find.textContaining('请刷新'), findsOneWidget);
    },
  );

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
      expect(find.text('task/14cfbb'), findsNothing);
      expect(find.text('当前工作区暂无受管工作树'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  for (final width in [280.0, 320.0]) {
    testWidgets('long branches and exact conflict paths wrap at $width px', (
      tester,
    ) async {
      final tree = WorkspaceWorktree(
        branch: 'flint/${'b' * 220}',
        baseCommit: 'base',
        title: '任务' * 80,
        sessionId: 's',
        turnId: 't',
        active: true,
        mergeCheck: MergeCheck.conflicts,
        stats: _stats,
      );
      final path = 'src/${'层级/' * 45}${'x' * 200}.dart';
      await _mount(
        tester,
        (cmd) async => cmd is DesktopCommandListWorkspaceWorktrees
            ? _list([tree])
            : _result(
                MergeCheck.conflicts,
                tree: tree,
                conflicts: [path, path],
              ),
        width: width,
      );
      await _tap(tester, '合并预检');
      expect(find.text('1 个冲突文件 · main'), findsOneWidget);
      for (final text in [tree.branch, path]) {
        final finder = find.text(text);
        expect(finder, findsOneWidget);
        expect(tester.widget<Text>(finder).maxLines, isNull);
        expect(tester.getSize(finder).width, lessThan(width));
        expect(tester.getSize(finder).height, greaterThan(60));
      }
      expect(
        find.ancestor(
          of: find.text(path),
          matching: find.byType(SelectionArea),
        ),
        findsOneWidget,
      );
      expect(tester.takeException(), isNull);
    });
  }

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
