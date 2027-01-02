import 'dart:async';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/inspector.dart';
import 'package:flint/ui/markdown.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/snapshot_panel.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

SnapshotEntry _row(
  String id, {
  String? path,
  bool existed = true,
  int ms = 1000,
  String session = 'chat-1',
}) => SnapshotEntry(
  snapshotId: id,
  sessionId: session,
  turnId: 'edit',
  relativePath: path ?? 'src/$id.txt',
  createdAtMs: WireU64('$ms'),
  existedBefore: existed,
  sizeBytes: WireU64(existed ? '512' : '0'),
);

DesktopReplySnapshotDiff _preview(
  SnapshotEntry entry, {
  bool changed = true,
  bool exists = true,
  String? text,
}) => DesktopReplySnapshotDiff(
  preview: SnapshotDiffPreview(
    snapshotId: entry.snapshotId,
    relativePath: entry.relativePath,
    unifiedDiff:
        text ?? '--- a/x\n+++ b/x\n@@ -17,1 +23,1 @@\n-current\n+saved\n',
    hasConflictsOrDrifted: changed,
    currentExists: exists,
  ),
);

class _Fixture {
  _Fixture({this.id = 'chat-1'}) {
    rows = [_row('a', session: id)];
    session = SessionController(
      id,
      SessionFeed(HistoryPipe.desktop, SessionCursor(sessionId: id)),
      command: _handle,
    );
    session.synchronize(HistoryPage(sessionId: id, turns: const []));
    session.setCaughtUp(true);
    addTearDown(session.dispose);
  }
  final String id;
  late final SessionController session;
  late List<SnapshotEntry> rows;
  final restores = <String>[];
  final previews = <String>[];
  final lists = <String>[];
  Future<DesktopReply> Function(SnapshotEntry)? showPreview;
  Future<DesktopReply> Function()? onRestore;
  bool truncated = false;
  bool failList = false;

  Future<DesktopReply> _handle(DesktopCommand command) async {
    switch (command) {
      case DesktopCommandListSessionSnapshots(:final sessionId):
        lists.add(sessionId);
        if (failList) throw const BackendErrorRejected(reason: '无法获取记录');
        return DesktopReplySessionSnapshots(
          snapshots: rows,
          truncated: truncated,
        );
      case DesktopCommandPreviewSnapshotDiff(
        :final sessionId,
        :final snapshotId,
      ):
        expect(sessionId, id);
        previews.add(snapshotId);
        final row = rows.firstWhere((e) => e.snapshotId == snapshotId);
        if (showPreview != null) return showPreview!(row);
        return _preview(row);
      case DesktopCommandRestoreSnapshot(:final sessionId, :final snapshotId):
        expect(sessionId, id);
        restores.add(snapshotId);
        if (onRestore != null) return onRestore!();
        rows = [
          _row(
            'rollback-${restores.length}',
            path: rows
                .firstWhere((row) => row.snapshotId == snapshotId)
                .relativePath,
            ms: 9000 + restores.length,
            session: id,
          ),
          ...rows,
        ];
        return DesktopReplySnapshotRestored(
          backupSnapshotId: rows.first.snapshotId,
        );
      case DesktopCommandChanges():
        return const DesktopReplyChanges(files: []);
      default:
        throw StateError('unexpected command');
    }
  }

  Future<void> mount(
    WidgetTester t, {
    bool visible = true,
    bool busy = false,
    bool inspector = false,
    bool dark = false,
    double width = 320,
    double height = 560,
    double scale = 1,
  }) async {
    await t.pumpWidget(
      MaterialApp(
        theme: buildFlintTheme(dark ? Brightness.dark : Brightness.light),
        builder: (context, child) => MediaQuery(
          data: MediaQuery.of(context)
              .copyWith(textScaler: TextScaler.linear(scale)),
          child: child!,
        ),
        home: Scaffold(
          body: SizedBox(
            width: width,
            height: height,
            child: inspector
                ? FlintInspector(
                    session: session,
                    tab: snapshotTab,
                    visible: visible,
                    onTabChanged: (_) {},
                    onClose: () {},
                    workspaceRunning: busy,
                  )
                : SnapshotPanel(
                    session: session,
                    visible: visible,
                    workspaceRunning: busy,
                  ),
          ),
        ),
      ),
    );
    await t.pumpAndSettle();
  }
}

final _restore = find.byKey(const ValueKey('snapshot-restore'));
Finder _entry(String id) => find.byKey(ValueKey('snapshot-$id'));
Future<void> _tap(WidgetTester t, Finder target) async {
  await t.ensureVisible(target);
  await t.tap(target);
  await t.pumpAndSettle();
}

Future<void> _open(WidgetTester t, _Fixture f) async {
  await f.mount(t);
  await _tap(t, _entry('a'));
}

Future<void> _confirm(WidgetTester t) async {
  await _tap(t, _restore);
  await _tap(t, find.text('确认恢复'));
}

void main() {
  testWidgets('inspector exposes snapshots without shifting existing tabs', (
    t,
  ) async {
    final f = _Fixture();
    await f.mount(t, inspector: true);
    expect(kInspectorPanels[3].label, '终端');
    expect(kInspectorPanels[5].label, '文件');
    final snapshot = find.byTooltip('快照 · 变更时间线与回滚');
    expect(t.getSize(snapshot), const Size.square(32));
    expect(find.byKey(const ValueKey('inspector-panel-picker')), findsNothing);
    expect(
      t
          .widget<Semantics>(
            find.ancestor(of: snapshot, matching: find.byType(Semantics)).first,
          )
          .properties
          .selected,
      isTrue,
    );
    expect(find.byType(SnapshotPanel), findsOneWidget);
    expect(f.lists, ['chat-1']);
  });

  testWidgets('narrow inspectors use one menu instead of shrinking tabs', (
    t,
  ) async {
    final f = _Fixture();
    await f.mount(t, inspector: true, width: 200, scale: 1.8);
    final picker = find.byKey(const ValueKey('inspector-panel-picker'));
    expect(t.getSize(picker).height, greaterThanOrEqualTo(32));
    expect(find.byKey(const ValueKey('inspector-tab-6')), findsNothing);
    await _tap(t, picker);
    await _tap(t, find.text('快照 · 变更时间线与回滚'));
    expect(find.byType(SnapshotPanel), findsOneWidget);
  });

  testWidgets('empty session shows guidance and no restore action', (t) async {
    final f = _Fixture()..rows = [];
    await f.mount(t);
    expect(find.textContaining('暂无快照'), findsOneWidget);
    expect(_restore, findsNothing);
    expect(f.previews, isEmpty);
  });

  testWidgets('newest first with path, local time and creation status', (
    t,
  ) async {
    final f = _Fixture()
      ..rows = [_row('a'), _row('b', ms: 6000, existed: false)];
    await f.mount(t);
    expect(
      t.getTopLeft(_entry('b')).dy,
      lessThan(t.getTopLeft(_entry('a')).dy),
    );
    expect(find.text('src/b.txt'), findsOneWidget);
    expect(
      find.text(
        DateTime.fromMillisecondsSinceEpoch(6000).toString().split('.').first,
      ),
      findsOneWidget,
    );
    expect(find.text('新增'), findsOneWidget);
    expect(find.text('修改'), findsOneWidget);
    expect(f.previews, isEmpty);
  });

  testWidgets('a partial list is clearly marked', (t) async {
    final f = _Fixture()..truncated = true;
    await f.mount(t);
    expect(find.text('最近 1 条快照'), findsOneWidget);
  });

  testWidgets('click opens read-only monospaced diff with two line numbers', (
    t,
  ) async {
    final f = _Fixture();
    await _open(t, f);
    expect(f.previews, ['a']);
    expect(find.text('--- a/x'), findsOneWidget);
    expect(find.text('+++ b/x'), findsOneWidget);
    expect(find.text('17'), findsOneWidget);
    expect(find.text('23'), findsOneWidget);
    expect(find.text('-current'), findsOneWidget);
    expect(
      t.widget<Text>(find.text('+saved')).style?.fontFamily,
      FlintText.mono,
    );
    expect(find.byType(EditableText), findsNothing);
    expect(
      t.widget<FlintDiffView>(find.byType(FlintDiffView)).monochrome,
      isTrue,
    );
    await _tap(t, find.byTooltip('关闭预览'));
    expect(_restore, findsNothing);
  });

  testWidgets('confirmation explains backup and cancel sends nothing', (
    t,
  ) async {
    final f = _Fixture();
    await _open(t, f);
    await _tap(t, _restore);
    expect(find.textContaining('恢复前会自动备份当前版本，可随时再次撤销'), findsOneWidget);
    expect(find.textContaining('覆盖当前文件'), findsOneWidget);
    expect(f.restores, isEmpty);
    await _tap(t, find.text('取消'));
    expect(f.restores, isEmpty);
    expect(find.byType(FlintDiffView), findsOneWidget);
  });

  testWidgets('confirmed restore refreshes and safety copy can undo it', (
    t,
  ) async {
    final f = _Fixture();
    await _open(t, f);
    await _confirm(t);
    expect(f.restores, ['a']);
    expect(f.lists.length, 2);
    expect(find.text('安全备份'), findsOneWidget);
    expect(find.text('撤销本次恢复'), findsOneWidget);
    expect(f.previews, ['a', 'rollback-1']);
    await _confirm(t);
    expect(f.restores, ['a', 'rollback-1']);
  });

  testWidgets(
    'exact returned backup stays selected even with a newer restore',
    (t) async {
      final f = _Fixture();
      f.onRestore = () async {
        f.rows = [
          _row('rollback-other', ms: 4000),
          _row('rollback-own', ms: 3000, path: 'src/a.txt'),
          ...f.rows,
        ];
        return const DesktopReplySnapshotRestored(
          backupSnapshotId: 'rollback-own',
        );
      };
      await _open(t, f);
      await _confirm(t);
      expect(f.previews.last, 'rollback-own');
      expect(find.text('撤销本次恢复'), findsOneWidget);
    },
  );

  testWidgets('no-op restore does not offer an unrelated earlier backup', (
    t,
  ) async {
    final f = _Fixture()
      ..rows = [_row('a'), _row('rollback-previous', ms: 500)]
      ..onRestore = () async => const DesktopReplySnapshotRestored();
    await _open(t, f);
    await _confirm(t);
    expect(find.textContaining('未更改文件'), findsOneWidget);
    expect(find.text('撤销本次恢复'), findsNothing);
    expect(f.previews, ['a']);
  });

  testWidgets('unrelated backup cannot become the undo action on selection', (
    t,
  ) async {
    final f = _Fixture()
      ..rows = [_row('a'), _row('rollback-other', path: 'other.txt')]
      ..onRestore = () async => const DesktopReplySnapshotRestored(
        backupSnapshotId: 'rollback-other',
      );
    await _open(t, f);
    await _confirm(t);
    expect(_restore, findsNothing);
    await _tap(t, _entry('rollback-other'));
    expect(find.text('撤销本次恢复'), findsNothing);
    expect(find.text('恢复到此快照'), findsOneWidget);
  });

  testWidgets('new file removal is explicit in confirmation', (t) async {
    final f = _Fixture()..rows = [_row('a', existed: false)];
    await _open(t, f);
    await _tap(t, _restore);
    expect(find.textContaining('备份并移除当前文件'), findsOneWidget);
    await _tap(t, find.text('确认恢复'));
    expect(f.restores, ['a']);
  });

  testWidgets('missing file will be recreated', (t) async {
    final f = _Fixture()
      ..showPreview = (row) async => _preview(row, exists: false);
    await _open(t, f);
    await _tap(t, _restore);
    expect(find.textContaining('重新创建此文件'), findsOneWidget);
    await _tap(t, find.text('取消'));
  });

  testWidgets('running task disables restore with a reason and keeps preview', (
    t,
  ) async {
    final f = _Fixture();
    await _open(t, f);
    f.session.generating.value = 't';
    await t.pumpAndSettle();
    expect(find.byTooltip('工作区有任务正在运行，请在任务结束后恢复'), findsOneWidget);
    expect(t.widget<FlintButton>(_restore).onPressed, isNull);
    expect(find.text('+saved'), findsOneWidget);
    f.session.generating.value = null;
    await t.pumpAndSettle();
    expect(t.widget<FlintButton>(_restore).onPressed, isNotNull);
  });

  testWidgets('busy sibling workspace disables restore through inspector', (
    t,
  ) async {
    final f = _Fixture();
    await f.mount(t, busy: true, inspector: true);
    await _tap(t, _entry('a'));
    expect(t.widget<FlintButton>(_restore).onPressed, isNull);
    expect(find.byTooltip('工作区有任务正在运行，请在任务结束后恢复'), findsOneWidget);
  });

  testWidgets('task starting in the confirmation interval cancels dispatch', (
    t,
  ) async {
    final f = _Fixture();
    await _open(t, f);
    await _tap(t, _restore);
    f.session.generating.value = 'busy';
    await _tap(t, find.text('确认恢复'));
    expect(f.restores, isEmpty);
  });

  testWidgets('matching contents disable redundant restoration', (t) async {
    final f = _Fixture()
      ..showPreview = (row) async => _preview(row, changed: false, text: '');
    await _open(t, f);
    expect(find.text('当前版本与快照一致'), findsOneWidget);
    expect(t.widget<FlintButton>(_restore).onPressed, isNull);
  });

  testWidgets('failed list can be retried with refresh', (t) async {
    final f = _Fixture()..failList = true;
    await f.mount(t);
    expect(find.text('无法获取记录'), findsOneWidget);
    f.failList = false;
    await _tap(t, find.byTooltip('刷新快照'));
    expect(_entry('a'), findsOneWidget);
  });

  testWidgets('rejects another session in a list response', (t) async {
    final f = _Fixture()..rows = [_row('foreign', session: 'chat-2')];
    await f.mount(t);
    expect(find.textContaining('无法读取快照'), findsOneWidget);
    expect(_entry('foreign'), findsNothing);
  });

  testWidgets('mismatched preview cannot enable recovery', (t) async {
    final f = _Fixture()..showPreview = (_) async => _preview(_row('other'));
    await _open(t, f);
    expect(find.textContaining('无法预览'), findsOneWidget);
    expect(t.widget<FlintButton>(_restore).onPressed, isNull);
  });

  testWidgets('slow preview cannot replace a later selection', (t) async {
    final delayed = Completer<DesktopReply>();
    final f = _Fixture()
      ..rows = [_row('a', ms: 2000), _row('b')]
      ..showPreview = (row) async =>
          row.snapshotId == 'a' ? delayed.future : _preview(row);
    await _open(t, f);
    await _tap(t, _entry('b'));
    delayed.complete(_preview(_row('a'), text: 'wrong'));
    await t.pumpAndSettle();
    expect(find.text('wrong'), findsNothing);
    await _confirm(t);
    expect(f.restores, ['b']);
  });

  testWidgets('switching sessions discards pending preview', (t) async {
    final delayed = Completer<DesktopReply>();
    final first = _Fixture()..showPreview = (_) => delayed.future;
    await _open(t, first);
    final second = _Fixture(id: 'chat-2');
    await second.mount(t);
    delayed.complete(_preview(_row('a')));
    await t.pumpAndSettle();
    expect(find.byType(FlintDiffView), findsNothing);
    expect(_restore, findsNothing);
    expect(second.lists, ['chat-2']);
  });

  testWidgets('busy rejection is surfaced without a retry', (t) async {
    final f = _Fixture()
      ..onRestore = () async =>
          throw const BackendErrorRejected(reason: '任务仍在运行');
    await _open(t, f);
    await _confirm(t);
    expect(find.text('任务仍在运行'), findsOneWidget);
    expect(f.restores, ['a']);
  });

  testWidgets('no automatic retry on lost restore acknowledgement', (t) async {
    final f = _Fixture()
      ..onRestore = () async => throw const PipeDisconnected();
    await _open(t, f);
    await _confirm(t);
    expect(find.textContaining('不会自动重试'), findsOneWidget);
    expect(f.restores, ['a']);
  });

  testWidgets('hidden panel defers list reads until shown', (t) async {
    final f = _Fixture();
    await f.mount(t, visible: false);
    expect(f.lists, isEmpty);
    await f.mount(t);
    expect(f.lists, ['chat-1']);
  });

  testWidgets('long paths and lines fit a narrow short inspector and dialog', (
    t,
  ) async {
    final f = _Fixture()
      ..rows = [_row('a', path: "${'dir/' * 200}file.txt")]
      ..showPreview = (row) async =>
          _preview(row, text: "@@ -1 +1 @@\n-${'x' * 2000}\n+new\n");
    await f.mount(t, width: 260, height: 320, inspector: true);
    await _tap(t, _entry('a'));
    expect(t.takeException(), isNull);
    await _tap(t, _restore);
    expect(find.text('确认恢复'), findsOneWidget);
    expect(t.takeException(), isNull);
    await _tap(t, find.text('取消'));
  });

  for (final width in [200.0, 720.0]) {
    testWidgets('inspector fits enlarged text and backup at width $width', (
      t,
    ) async {
      final f = _Fixture(id: 'chat-12')
        ..rows = [
          _row('rollback-saved', session: 'chat-12', path: '${"长目录/" * 20}x'),
        ];
      await f.mount(t, inspector: true, width: width, height: 340, scale: 1.8);
      await _tap(t, _entry('rollback-saved'));
      expect(t.takeException(), isNull);
      expect(f.previews, ['rollback-saved']);
      final right = t.getTopRight(find.byType(FlintInspector)).dx;
      final close = find.byTooltip('关闭检查器 (Ctrl+Alt+B)');
      expect(right - t.getTopRight(close).dx, closeTo(12, 1));
      final buttons = t.widgetList<FlintButton>(
        find.descendant(
          of: find.byType(FlintInspector),
          matching: find.byType(FlintButton),
        ),
      );
      expect(
        buttons.map((b) => b.height),
        everyElement(isIn([28, 32, 36, 38])),
      );
      expect(t.widget<FlintButton>(_restore).onPressed, isNotNull);
    });
  }

  for (final dark in [false, true]) {
    testWidgets('flat neutral controls and standard sizes dark=$dark', (
      t,
    ) async {
      final f = _Fixture();
      await f.mount(t, dark: dark, width: 260);
      await _tap(t, _entry('a'));
      final panel = find.byType(SnapshotPanel);
      for (final d in t.widgetList<DecoratedBox>(
        find.descendant(of: panel, matching: find.byType(DecoratedBox)),
      )) {
        if (d.decoration case final BoxDecoration box) {
          expect(box.boxShadow ?? [], isEmpty);
          expect(box.gradient, isNull);
          if (box.color case final c?) {
            expect(c.r, c.g);
            expect(c.g, c.b);
          }
        }
      }
      final buttons = t.widgetList<FlintButton>(
        find.descendant(of: panel, matching: find.byType(FlintButton)),
      );
      expect(buttons.map((b) => b.height), unorderedEquals([28, 32, 38]));
      expect(t.takeException(), isNull);
    });
  }
}
