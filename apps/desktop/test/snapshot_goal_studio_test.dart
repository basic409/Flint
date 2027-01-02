import 'dart:async';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/goal_card.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/snapshot_panel.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _goal = SessionGoal(
  objective: '让每次文件修改都能安全撤销',
  criteria: [
    GoalCriterion(id: 'a', text: '按轮次整理文件快照', done: true),
    GoalCriterion(id: 'b', text: '恢复前展示逐行差异', done: true),
    GoalCriterion(id: 'c', text: '验证撤销和重做后的文件内容'),
    GoalCriterion(id: 'd', text: '检查深色模式下的对比度'),
  ],
);

const _titles = {8: '补全恢复操作的安全检查', 7: '在检查器中展示文件差异', 6: '为每轮修改保留文件快照'};
const _files = [
  (8, 'guard', 'lib/session/restore_guard.dart', 24, 6),
  (8, 'test', 'test/session/restore_guard_test.dart', 38, 2),
  (7, 'panel', 'lib/ui/snapshot_panel.dart', 46, 12),
  (7, 'diff', 'lib/ui/components/diff_view.dart', 18, 5),
  (6, 'store', 'lib/storage/snapshot_store.dart', 32, 4),
];

SnapshotEntry _row(int turn, String id, String path, int minute) =>
    SnapshotEntry(
      snapshotId: id,
      sessionId: 'studio',
      turnId: 'turn-$turn',
      relativePath: path,
      createdAtMs: WireU64(
        '${DateTime(2026, 12, 18, 14, minute).millisecondsSinceEpoch}',
      ),
      existedBefore: id != 'test',
      sizeBytes: WireU64(id == 'test' ? '0' : '240'),
    );

class _Studio {
  _Studio() {
    session =
        SessionController(
            'studio',
            SessionFeed(
              HistoryPipe.desktop,
              SessionCursor(sessionId: 'studio'),
            ),
            command: command,
          )
          ..synchronize(
            HistoryPage(
              sessionId: 'studio',
              turns: [
                for (final entry in _titles.entries)
                  HistoryTurn(
                    number: entry.key,
                    userText: entry.value,
                    assistantText: '',
                    turnId: 'turn-${entry.key}',
                    artifacts: const [],
                  ),
              ],
            ),
          )
          ..setCaughtUp(true);
    addTearDown(session.dispose);
    addTearDown(focus.dispose);
    addTearDown(busy.dispose);
  }

  late final SessionController session;
  final focus = FocusNode();
  final rows = [
    for (final (index, (turn, id, path, _, _)) in _files.indexed)
      _row(turn, id, path, 48 - index * 7),
  ];
  final restores = <String>[];
  final busy = ValueNotifier(false);
  Completer<DesktopReply>? toggle;
  Completer<void>? restoring;
  SessionGoal? goal = _goal;
  bool editing = false;

  Future<DesktopReply> command(DesktopCommand cmd) async {
    switch (cmd) {
      case DesktopCommandListSessionSnapshots():
        return DesktopReplySessionSnapshots(snapshots: rows, truncated: false);
      case DesktopCommandChanges():
        return DesktopReplyChanges(
          files: [
            for (final (turn, id, path, plus, minus) in _files)
              FileChange(
                number: turn,
                turnId: 'turn-$turn',
                path: path,
                undone: false,
                diff: HistoryArtifact(
                  callId: id,
                  kind: ArtifactKind.diff,
                  body: HistoryBodyInline(
                    text: InlineText(
                      '--- a/file\n+++ b/file\n@@ -1,$minus +1,$plus @@\n'
                      '${'-old\n' * minus}${'+new\n' * plus}',
                    ),
                  ),
                ),
              ),
          ],
        );
      case DesktopCommandPreviewSnapshotDiff(:final snapshotId):
        final row = rows.firstWhere((e) => e.snapshotId == snapshotId);
        return DesktopReplySnapshotDiff(
          preview: SnapshotDiffPreview(
            snapshotId: snapshotId,
            relativePath: row.relativePath,
            unifiedDiff: '@@ -1 +1 @@\n-current\n+previous\n',
            hasConflictsOrDrifted: true,
            currentExists: true,
          ),
        );
      case DesktopCommandRestoreSnapshot(:final snapshotId):
        restores.add(snapshotId);
        await restoring?.future;
        final id = 'rollback-${restores.length}';
        rows.add(_row(8, id, _files.first.$3, 50 + restores.length));
        return DesktopReplySnapshotRestored(backupSnapshotId: id);
      case DesktopCommandGetSessionGoal():
        return DesktopReplySessionGoal(chatId: 'studio', goal: goal);
      case DesktopCommandSetSessionGoal():
        goal = cmd.goal;
        return DesktopReplySessionGoal(chatId: 'studio', goal: goal);
      case DesktopCommandToggleGoalCriterion():
        expect((cmd.criterionId, cmd.done), ('c', true));
        return toggle!.future;
      default:
        throw StateError('Unexpected ${cmd.runtimeType}');
    }
  }

  Widget get panel => ValueListenableBuilder(
    valueListenable: busy,
    builder: (_, running, _) =>
        SnapshotPanel(session: session, workspaceRunning: running),
  );

  Widget get card => StatefulBuilder(
    builder: (_, update) => GoalCard(
      chatId: 'studio',
      command: command,
      editing: editing,
      onEditingChanged: (value) => update(() => editing = value),
      onSaveDraft: (_) async {},
      titleFocus: focus,
    ),
  );
}

Finder _key(String name) => find.byKey(ValueKey(name));

Future<void> _mount(
  WidgetTester t,
  Widget child, {
  double width = 420,
  bool reduceMotion = false,
  Brightness tone = Brightness.light,
}) async {
  await t.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(tone),
      home: Scaffold(
        body: MediaQuery(
          data: MediaQueryData(disableAnimations: reduceMotion),
          child: SizedBox(width: width, child: child),
        ),
      ),
    ),
  );
  await t.pumpAndSettle();
}

void _flat(WidgetTester t) {
  expect(t.takeException(), isNull);
  for (final element in t.allElements) {
    switch (element.widget) {
      case DecoratedBox(:final decoration):
        if (decoration is BoxDecoration) {
          expect(decoration.boxShadow ?? [], isEmpty);
        } else if (decoration is ShapeDecoration) {
          expect(decoration.shadows ?? [], isEmpty);
        }
      case Material(:final elevation):
        expect(elevation, 0);
      case PhysicalShape(:final elevation):
        expect(elevation, 0);
      case PhysicalModel(:final elevation):
        expect(elevation, 0);
      case MouseRegion(:final cursor):
        expect(cursor, isNot(SystemMouseCursors.forbidden));
    }
  }
}

Future<void> _hover(WidgetTester t, Finder target) async {
  final mouse = await t.createGesture(kind: PointerDeviceKind.mouse);
  await mouse.addPointer(location: const Offset(1, 1));
  await mouse.moveTo(t.getCenter(target));
  await t.pump();
  await t.pump(const Duration(milliseconds: 70));
  _flat(t);
  await t.pump(const Duration(milliseconds: 70));
  _flat(t);
  await mouse.removePointer();
}

Future<void> _tap(WidgetTester t, Finder target) async {
  await t.tap(target);
  await t.pumpAndSettle();
}

// Inspect the interpolated decoration, not the target color in ButtonStyle.
BoxDecoration _surface(WidgetTester t, Finder target) {
  final decorated = find.descendant(
    of: target,
    matching: find.byWidgetPredicate(
      (w) => w is DecoratedBox && w.decoration is BoxDecoration,
    ),
  );
  return t.widget<DecoratedBox>(decorated.first).decoration as BoxDecoration;
}

Future<void> _checkHover(
  WidgetTester t,
  Finder target,
  Map<Finder, Color> fills,
) async {
  final mouse = await t.createGesture(kind: PointerDeviceKind.mouse);
  await mouse.addPointer(location: const Offset(1, 1));
  final initial = {for (final f in fills.keys) f: _surface(t, f).color!};
  for (final f in fills.keys) {
    final layer = find.descendant(
      of: f,
      matching: find.byType(AnimatedContainer),
    );
    final animation = t.widget<AnimatedContainer>(layer.first);
    expect(animation.duration, const Duration(milliseconds: 140));
    expect(animation.curve, FlintMotion.easeOut);
    expect(initial[f], isNot(fills[f]));
  }
  for (final entering in [true, false]) {
    await mouse.moveTo(entering ? t.getCenter(target) : const Offset(1, 1));
    await t.pump();
    for (final f in fills.keys) {
      expect(_surface(t, f).color, entering ? initial[f] : fills[f]);
    }
    await t.pump(const Duration(milliseconds: 70));
    for (final f in fills.keys) {
      final color = _surface(t, f).color!;
      expect(color, isNot(anyOf(initial[f], fills[f])));
      expect(color.r, color.g);
      expect(color.g, color.b);
    }
    _flat(t);
    await t.pump(const Duration(milliseconds: 70));
    for (final f in fills.keys) {
      expect(_surface(t, f).color, entering ? fills[f] : initial[f]);
    }
  }
  await mouse.removePointer();
}

double _turns(WidgetTester t) => t
    .widget<RotationTransition>(
      find.descendant(
        of: _key('goal-expand'),
        matching: find.byType(RotationTransition),
      ),
    )
    .turns
    .value;

void _centered(WidgetTester t, String key, String value) {
  final field = _key(key);
  expect(t.widget(field), isA<FlintField>());
  final center = t.getCenter(field).dy;
  final editor = find.descendant(
    of: field,
    matching: find.byType(EditableText),
  );
  final widget = t.widget<EditableText>(editor);
  expect(widget.maxLines, 1);
  expect(widget.selectionControls, same(desktopTextSelectionHandleControls));
  expect(widget.focusNode.hasFocus, isTrue);
  expect(widget.controller.text, value);
  final render = t.state<EditableTextState>(editor).renderEditable;
  final bounds = render.getBoxesForSelection(
    TextSelection(baseOffset: 0, extentOffset: value.length),
  );
  expect(bounds, isNotEmpty);
  final caret = render.getLocalRectForCaret(widget.controller.selection.extent);
  for (final y in [
    t.getCenter(editor).dy,
    render.localToGlobal(caret.center).dy,
    for (final box in bounds) render.localToGlobal(box.toRect().center).dy,
  ]) {
    expect(y, closeTo(center, 1.5), reason: key);
  }
}

void main() {
  for (final tone in Brightness.values) {
    testWidgets('轮次摘要、文件差异、时间顺序和文件行悬停 · ${tone.name}', (t) async {
      final studio = _Studio();
      await _mount(t, studio.panel, tone: tone);
      expect(
        t.getTopLeft(find.text(_titles[8]!)).dy,
        lessThan(t.getTopLeft(find.text(_titles[7]!)).dy),
      );
      expect(find.text('第 8 轮 · 2 个文件'), findsOneWidget);
      final checkpoint = _key('checkpoint-guard');
      final box = _surface(t, checkpoint);
      expect(box.borderRadius, BorderRadius.circular(10));
      expect((box.border! as Border).top.width, 1);
      final row = _key('snapshot-guard');
      for (final value in ['+24', '-6']) {
        expect(
          find.descendant(of: row, matching: find.text(value)),
          findsOneWidget,
        );
      }
      expect(find.text('+62'), findsOneWidget);
      expect(find.text('-8'), findsOneWidget);
      for (final item in t.widgetList<Text>(
        find.descendant(
          of: find.byType(SnapshotPanel),
          matching: find.byType(Text),
        ),
      )) {
        if (RegExp(r'^[+-]\d+$').hasMatch(item.data ?? '')) continue;
        if (item.style?.color case final color?) {
          expect(color.r, color.g);
          expect(color.g, color.b);
        }
      }
      final button = t.widget<TextButton>(row);
      expect(
        button.style!.animationDuration,
        const Duration(milliseconds: 140),
      );
      final p = FlintPalette.of(t.element(row));
      final cardHover = Color.lerp(p.bg, p.popoverHover, .5)!;
      await _checkHover(t, find.text(_titles[8]!), {checkpoint: cardHover});
      await _checkHover(t, row, {checkpoint: cardHover, row: p.hover});
      await _tap(t, row);
      final preview = FlintPalette.of(t.element(find.text('+previous')));
      for (final color in [
        preview.diffAddFg,
        preview.diffAddBg,
        preview.diffDelFg,
        preview.diffDelBg,
        preview.diffHunkBg,
      ]) {
        expect(color.r, color.g);
        expect(color.g, color.b);
      }
    });

    testWidgets('目标折叠与立即勾选，保存失败恢复原进度 · ${tone.name}', (t) async {
      final studio = _Studio()..toggle = Completer<DesktopReply>();
      await _mount(t, SingleChildScrollView(child: studio.card), tone: tone);
      final expand = _key('goal-expand');
      final card = find.byType(GoalCard);
      final size = find.descendant(
        of: card,
        matching: find.byType(AnimatedSize),
      );
      expect(
        t.widget<AnimatedSize>(size.first).duration,
        const Duration(milliseconds: 160),
      );
      expect(t.widget<AnimatedSize>(size.first).curve, FlintMotion.easeOut);
      final arrow = t.widget<AnimatedRotation>(
        find.descendant(of: expand, matching: find.byType(AnimatedRotation)),
      );
      expect(arrow.duration, FlintMotion.close);
      expect(arrow.curve, FlintMotion.easeOut);
      expect(_turns(t), .25);
      await _checkHover(t, expand, {
        expand: FlintPalette.of(t.element(expand)).hover,
      });
      final full = t.getSize(card).height;
      await t.tap(expand);
      await t.pump();
      await t.pump(const Duration(milliseconds: 80));
      final middle = t.getSize(card).height;
      expect(_turns(t), allOf(greaterThan(0), lessThan(.25)));
      expect(find.byType(Checkbox), findsNWidgets(4));
      await t.pumpAndSettle();
      expect(_turns(t), 0);
      expect(middle, lessThan(full));
      expect(middle, greaterThan(t.getSize(card).height));
      expect(t.getSize(card).height, lessThanOrEqualTo(48));
      expect(find.text(_goal.objective), findsOneWidget);
      expect(find.text('2/4'), findsOneWidget);
      expect(t.getSize(_key('goal-progress')).height, 2);
      expect(find.byType(Checkbox), findsNothing);
      await t.tap(expand);
      await t.pump();
      await t.pump(const Duration(milliseconds: 80));
      expect(_turns(t), allOf(greaterThan(0), lessThan(.25)));
      expect(
        t.getSize(card).height,
        allOf(greaterThan(middle), lessThan(full)),
      );
      await t.pumpAndSettle();
      expect(_turns(t), .25);
      expect(t.getSize(card).height, full);
      await _hover(t, _key('goal-check-c'));
      await t.tap(_key('goal-check-c'));
      await t.pump();
      expect(find.text('3/4'), findsOneWidget);
      expect(t.widget<Checkbox>(_key('goal-check-c')).value, isTrue);
      studio.toggle!.completeError(const BackendErrorRejected(reason: '未保存'));
      await t.pumpAndSettle();
      expect(find.text('2/4'), findsOneWidget);
      expect(t.widget<Checkbox>(_key('goal-check-c')).value, isFalse);
      expect(find.textContaining('保存失败'), findsOneWidget);
      _flat(t);
    });
  }

  testWidgets('只用确认返回的备份撤销及重做，任务运行时禁用，等待中保留预览', (t) async {
    final studio = _Studio()..restoring = Completer<void>();
    await _mount(t, studio.panel);
    await _tap(t, _key('snapshot-guard'));
    final action = _key('snapshot-restore');
    for (final label in ['恢复到此快照', '撤销本次恢复', '重做本次恢复']) {
      expect(find.text(label), findsOneWidget);
      studio.busy.value = true;
      await t.pumpAndSettle();
      expect(t.widget<FlintButton>(action).onPressed, isNull);
      await _hover(t, action);
      studio.busy.value = false;
      await t.pumpAndSettle();
      expect(t.widget<FlintButton>(action).onPressed, isNotNull);
      await _tap(t, action);
      await _tap(t, find.text('确认恢复'));
      if (!studio.restoring!.isCompleted) {
        expect(t.widget<FlintButton>(action).onPressed, isNull);
        expect(find.text('+previous'), findsOneWidget);
        studio.restoring!.complete();
        await t.pumpAndSettle();
      }
      _flat(t);
    }
    expect(studio.restores, ['guard', 'rollback-1', 'rollback-2']);
    expect(find.text('撤销本次恢复'), findsOneWidget);
  });

  testWidgets('空快照和窄面板保留文件名，不显示内部存储信息', (t) async {
    final studio = _Studio()..rows.clear();
    await _mount(t, studio.panel, width: 260);
    expect(find.textContaining('暂无快照'), findsOneWidget);
    expect(find.textContaining(RegExp('L[123]|KiB')), findsNothing);
    expect(_key('snapshot-restore'), findsNothing);
    studio.rows.add(_row(8, 'deep', '${'目录/' * 30}main.dart', 20));
    await _tap(t, find.byTooltip('刷新快照'));
    expect(find.textContaining(RegExp(r'^…/.*main\.dart$')), findsOneWidget);
    await _hover(t, _key('snapshot-deep'));
    _flat(t);
  });

  testWidgets('收起途中反向展开，清单与箭头从当前帧继续', (t) async {
    await _mount(t, SingleChildScrollView(child: _Studio().card));
    final header = _key('goal-expand');
    final card = find.byType(GoalCard);
    final full = t.getSize(card);
    await t.tap(header);
    await t.pump();
    await t.pump(const Duration(milliseconds: 40));
    final height = t.getSize(card).height;
    final angle = _turns(t);
    expect(height, lessThan(full.height));
    await t.tap(header);
    await t.pump();
    expect(t.getSize(card).height, closeTo(height, .01));
    expect(_turns(t), closeTo(angle, .001));
    await t.pump(const Duration(milliseconds: 40));
    expect(t.getSize(card).height, greaterThan(height));
    expect(_turns(t), greaterThan(angle));
    await t.pumpAndSettle();
    expect(t.getSize(card), full);
    expect(_turns(t), .25);
    expect(find.byType(Checkbox), findsNWidgets(4));
    _flat(t);
  });

  testWidgets('减少动态效果立即折叠，窄卡可展开', (t) async {
    final studio = _Studio();
    await _mount(
      t,
      SingleChildScrollView(child: studio.card),
      width: 200,
      reduceMotion: true,
    );
    await t.tap(_key('goal-expand'));
    await t.pump();
    expect(t.getSize(find.byType(GoalCard)).height, lessThanOrEqualTo(48));
    expect(_turns(t), 0);
    await t.tap(_key('goal-expand'));
    await t.pump();
    expect(_turns(t), .25);
    expect(find.byType(Checkbox), findsNWidgets(4));
    _flat(t);
  });

  testWidgets('减少动态效果时，检查点和文件行在同一帧更新底色', (t) async {
    await _mount(t, _Studio().panel, reduceMotion: true);
    final row = _key('snapshot-guard');
    final p = FlintPalette.of(t.element(row));
    final mouse = await t.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: const Offset(1, 1));
    await mouse.moveTo(t.getCenter(row));
    await t.pump();
    expect(_surface(t, row).color, p.hover);
    expect(
      _surface(t, _key('checkpoint-guard')).color,
      Color.lerp(p.bg, p.popoverHover, .5),
    );
    await mouse.removePointer();
    _flat(t);
  });

  testWidgets('内联目标和新增验收项的文本、光标垂直居中，保存保留已勾选项', (t) async {
    final studio = _Studio();
    await _mount(t, SingleChildScrollView(child: studio.card));
    await _tap(t, _key('goal-edit'));
    const title = '恢复文件 v2';
    await t.enterText(_key('goal-title'), title);
    await t.pumpAndSettle();
    await _hover(t, _key('goal-title'));
    _centered(t, 'goal-title', title);
    await _tap(t, find.text('添加验收项'));
    await _tap(t, _key('goal-save'));
    expect(find.text('请输入验收项'), findsOneWidget);
    const item = '检查文件 diff';
    await t.enterText(_key('goal-item-4'), item);
    await t.pumpAndSettle();
    await _hover(t, _key('goal-item-4'));
    _centered(t, 'goal-item-4', item);
    await _tap(t, _key('goal-save'));
    expect(studio.goal!.objective, title);
    expect(studio.goal!.criteria.last.text, item);
    expect(find.text('2/5'), findsOneWidget);
    _flat(t);
  });
}
