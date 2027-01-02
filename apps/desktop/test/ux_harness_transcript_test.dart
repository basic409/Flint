import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/inspector.dart';
import 'package:flint/ui/markdown.dart';
import 'package:flint/ui/syntax.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart' hide StepState;

const _diff =
    '--- a/lib/main.dart\n+++ b/lib/main.dart\n'
    '@@ -98,2 +102,3 @@\n keep\n-old\n+new\n+extra\n';

HistoryTurn _turn(
  int number, {
  String? reply,
  List<HistoryArtifact> artifacts = const [],
}) => HistoryTurn(
  number: number,
  userText: '检查改动 $number',
  assistantText: reply ?? '',
  askState: reply == null ? AskState.streaming : AskState.answered,
  taskId: 'task-$number',
  turnId: 'turn-$number',
  artifacts: artifacts,
);

SessionController _session(
  List<HistoryTurn> turns, {
  Future<DesktopReply> Function(DesktopCommand)? command,
}) {
  final session = SessionController(
    '工作区',
    SessionFeed(HistoryPipe.desktop, SessionCursor(sessionId: 'local')),
    command: command,
  );
  addTearDown(session.dispose);
  session.synchronize(HistoryPage(sessionId: 'local', turns: turns));
  session.setCaughtUp(true);
  return session;
}

void _emit(SessionController session, int seq, Payload payload) {
  final head = session[0];
  session.accept(
    EventDelta(
      eventId: 'event-$seq',
      sessionId: 'local',
      taskId: head.taskId!,
      turnId: head.turnId!,
      sequence: WireU64('$seq'),
      timestamp: WireU64('${seq * 50}'),
      payload: payload,
    ),
  );
}

void _append(SessionController session, int seq, String text) =>
    _emit(session, seq, PayloadTextDelta(text: text));

Finder _key(String name) => find.byKey(ValueKey(name));

Future<void> _view(
  WidgetTester tester,
  Widget child, {
  Size size = const Size(1100, 680),
  Brightness brightness = Brightness.light,
  bool reduced = true,
}) async {
  await tester.binding.setSurfaceSize(size);
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(brightness),
      home: MediaQuery(
        data: MediaQueryData(size: size, disableAnimations: reduced),
        child: Scaffold(body: child),
      ),
    ),
  );
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 300));
}

Future<void> _wheel(WidgetTester tester, double delta) async {
  await tester.sendEventToBinding(
    PointerScrollEvent(
      kind: PointerDeviceKind.mouse,
      position: tester.getCenter(find.byType(FlintTranscript)),
      scrollDelta: Offset(0, delta),
    ),
  );
  await tester.pump();
}

ScrollPosition _position(WidgetTester tester) =>
    tester.widget<ListView>(find.byType(ListView).first).controller!.position;

SessionController _longSession() {
  final session = _session([_turn(1)]);
  _append(session, 1, '原始内容\n' * 70);
  return session;
}

void _clipboard(WidgetTester tester, ValueChanged<String> onCopy) {
  final messenger = tester.binding.defaultBinaryMessenger;
  messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
    if (call.method == 'Clipboard.setData') {
      onCopy((call.arguments as Map)['text'] as String);
    }
    return null;
  });
  addTearDown(
    () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
  );
}

void main() {
  for (final brightness in Brightness.values) {
    testWidgets('提问、回复共用居中阅读列，标尺位于列外 $brightness', (tester) async {
      final session = _session([
        _turn(2, reply: '回答二'),
        _turn(1, reply: '回答一'),
      ]);
      await _view(
        tester,
        FlintTranscript(session: session),
        brightness: brightness,
      );
      final prompt = _key('prompt-2');
      final column = tester.getRect(prompt);
      expect(column.width, inInclusiveRange(760, 820));
      expect(column.center.dx, 550);
      expect(
        tester.getRect(_key('user-turn-ruler')).right,
        lessThan(column.left),
      );
      expect(tester.getRect(_key('prompt-1')).left, column.left);
      expect(
        tester.getTopLeft(find.text('检查改动 2')).dx,
        tester.getTopLeft(find.text('回答二')).dx,
      );
      final surface =
          tester.widget<Container>(prompt).decoration! as BoxDecoration;
      expect(surface.border, isNull);
      expect(surface.boxShadow, isNull);
      expect(surface.color, FlintPalette.of(tester.element(prompt)).surface);
      expect(find.text('你 · 第 2 轮'), findsOneWidget);
    });

    testWidgets('一像素滚轮上移立即停跟，未读保持到主动返回 $brightness', (tester) async {
      final session = _longSession();
      await _view(
        tester,
        FlintTranscript(session: session, bottomPadding: 24),
        brightness: brightness,
      );
      final position = _position(tester);
      expect(position.pixels, position.maxScrollExtent);
      await _wheel(tester, -1);
      expect(position.extentAfter, closeTo(1, .01));
      final held = position.pixels;
      _append(session, 2, '增量\n' * 6);
      await tester.pumpAndSettle();
      expect(position.pixels, held);
      final pill = _key('transcript-jump');
      final decoration =
          tester.widget<DecoratedBox>(pill).decoration as BoxDecoration;
      expect(decoration.border, isNull);
      expect(decoration.boxShadow, isNull);
      expect(decoration.color, FlintPalette.of(tester.element(pill)).elevated);
      expect(
        tester.getSize(pill).width,
        greaterThan(tester.getSize(pill).height),
      );
      expect(find.bySemanticsLabel('有新消息'), findsOneWidget);
      await _wheel(tester, position.extentAfter - 0.5);
      expect(find.bySemanticsLabel('有新消息'), findsNothing);
      _append(session, 3, '贴底\n');
      await tester.pumpAndSettle();
      expect(position.extentAfter, 0);
    });
  }

  testWidgets('悬停操作和右键菜单使用未截断的原始提问', (tester) async {
    final source = '重复内容。' * 100;
    final session = _session([
      HistoryTurn(
        number: 1,
        userText: source,
        assistantText: '回答',
        artifacts: const [],
      ),
    ]);
    String? quoted, retried, copied;
    _clipboard(tester, (s) => copied = s);
    await _view(
      tester,
      FlintTranscript(
        session: session,
        onQuoteSelection: (s) => quoted = s,
        onRetry: (s) => retried = s,
      ),
      size: const Size(390, 660),
    );
    final prompt = _key('prompt-1');
    expect(find.byTooltip('复制'), findsNothing);
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    addTearDown(mouse.removePointer);
    await mouse.addPointer(location: Offset.zero);
    await mouse.moveTo(tester.getCenter(prompt));
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('引用'));
    expect(quoted, source);
    await tester.tap(find.byTooltip('复制'));
    await tester.pump(const Duration(seconds: 2));
    expect(copied, source);
    await tester.tap(prompt, buttons: kSecondaryMouseButton);
    await tester.pumpAndSettle();
    expect(find.text('引用'), findsOneWidget);
    await tester.tap(find.text('重试'));
    await tester.pumpAndSettle();
    expect(retried, source);
    expect(tester.takeException(), isNull);
  });

  testWidgets('流式跨段保留历史节点和当前轮次已冻结的段落', (tester) async {
    final session = _session([_turn(2), _turn(1, reply: '历史内容')]);
    _append(session, 1, '已冻结段落\n\n正在');
    // Match the shell, which also listens to the same session.
    await _view(
      tester,
      ListenableBuilder(
        listenable: session,
        builder: (_, _) => FlintTranscript(
          session: session,
          onOpenFilePreview: (_) {},
          onQuoteSelection: (_) {},
        ),
      ),
    );
    final historic = tester.widget<Text>(find.text('历史内容'));
    final closed = tester.widget<Text>(find.text('已冻结段落'));
    final prompt = tester.widget<Container>(_key('prompt-1'));
    _append(session, 2, '输出');
    await tester.pump();
    _append(session, 3, '\n\n下一段');
    await tester.pump();
    expect(tester.widget<Text>(find.text('历史内容')), same(historic));
    expect(tester.widget<Container>(_key('prompt-1')), same(prompt));
    expect(tester.widget<Text>(find.text('已冻结段落')), same(closed));
    expect(find.text('正在输出'), findsOneWidget);
    expect(find.text('下一段'), findsOneWidget);
  });

  testWidgets('拖动滚动条后窗口变大触底不重启贴底，点击胶囊才恢复', (tester) async {
    final session = _longSession();
    await _view(tester, FlintTranscript(session: session, bottomPadding: 0));
    final position = _position(tester);
    // The scrollbar thumb delegates its gesture to ScrollPosition.drag.
    final drag = position.drag(DragStartDetails(), () {});
    drag.update(
      DragUpdateDetails(
        globalPosition: const Offset(0, 60),
        delta: const Offset(0, 60),
        primaryDelta: 60,
      ),
    );
    drag.end(DragEndDetails(primaryVelocity: 0));
    await tester.pumpAndSettle();
    expect(position.extentAfter, closeTo(60, 1));
    await tester.binding.setSurfaceSize(const Size(1100, 800));
    await tester.pumpAndSettle();
    expect(position.extentAfter, 0);
    _append(session, 2, '窗口变化\n' * 15);
    await tester.pumpAndSettle();
    expect(position.extentAfter, greaterThan(100));
    await tester.tap(find.byTooltip('回到底部'));
    await tester.pumpAndSettle();
    expect(position.extentAfter, 0);
    _append(session, 3, '结束\n');
    await tester.pumpAndSettle();
    expect(position.extentAfter, 0);
  });

  testWidgets('触控板滑动释放后仍保持阅读位置', (tester) async {
    final session = _longSession();
    await _view(tester, FlintTranscript(session: session));
    final center = tester.getCenter(find.byType(FlintTranscript));
    final gesture = await tester.createGesture(
      kind: PointerDeviceKind.trackpad,
    );
    addTearDown(gesture.removePointer);
    await gesture.panZoomStart(center);
    await gesture.panZoomUpdate(center, pan: const Offset(0, 40));
    await tester.pump();
    await gesture.panZoomUpdate(center, pan: const Offset(0, 76));
    await tester.pump();
    await gesture.panZoomEnd();
    await tester.pumpAndSettle();
    final pos = _position(tester);
    expect(pos.extentAfter, greaterThan(0));
    final held = pos.pixels;
    _append(session, 2, '继续输出\n' * 3);
    await tester.pumpAndSettle();
    expect(pos.pixels, held);
    expect(find.text('有新内容'), findsOneWidget);
  });

  testWidgets('长历史保持按需挂载，滚动后新轮次只标记未读', (tester) async {
    final turns = [for (var i = 150; i >= 1; i--) _turn(i, reply: '回复 $i')];
    final session = _session(turns);
    await _view(tester, FlintTranscript(session: session));
    await tester.pumpAndSettle();
    expect(find.byType(FlintMarkdown).evaluate().length, lessThan(15));
    expect(_key('prompt-150'), findsOneWidget);
    expect(_key('prompt-1'), findsNothing);
    await _wheel(tester, -240);
    final held = _position(tester).pixels;
    session.synchronize(
      HistoryPage(sessionId: 'local', turns: [_turn(151), ...turns]),
    );
    _append(session, 1, '新回复');
    await tester.pumpAndSettle();
    expect(_position(tester).pixels, closeTo(held, 1));
    expect(find.bySemanticsLabel('有新消息'), findsOneWidget);
    await tester.tap(find.byTooltip('回到底部'));
    await tester.pumpAndSettle();
    expect(_position(tester).extentAfter, 0);
    expect(find.text('新回复'), findsOneWidget);
    final caption = find.descendant(
      of: _key('prompt-151'),
      matching: find.textContaining('你 · '),
    );
    expect(tester.widget<Text>(caption).data, contains(':'));
  });

  testWidgets('滚轮可以立即打断回底动画', (tester) async {
    final session = _longSession();
    await _view(tester, FlintTranscript(session: session), reduced: false);
    final pos = _position(tester);
    await _wheel(tester, -420);
    await tester.pump(const Duration(milliseconds: 200));
    await tester.tap(find.byTooltip('回到底部'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 45));
    final moving = pos.pixels;
    await _wheel(tester, -1);
    expect(pos.pixels, lessThan(moving));
    final held = pos.pixels;
    _append(session, 2, '动画中断\n' * 8);
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
    expect(pos.pixels, closeTo(held, .01));
    expect(find.bySemanticsLabel('有新消息'), findsOneWidget);
  });

  testWidgets('长围栏只显示一条工具栏，保留完整路径、语言和代码', (tester) async {
    final code = List.generate(128, (i) => 'final value$i = $i;').join('\n');
    final session = _session([
      _turn(1, reply: '```dart filename="lib/my file.dart"\n$code\n```'),
    ]);
    InspectorFilePreview? preview;
    String? copied;
    _clipboard(tester, (text) => copied = text);
    await _view(
      tester,
      FlintTranscript(session: session, onOpenFilePreview: (p) => preview = p),
    );
    _position(tester).jumpTo(0);
    await tester.pumpAndSettle();
    expect(find.text('dart'), findsOneWidget);
    expect(find.text('lib/my file.dart'), findsOneWidget);
    expect(find.text('128 行'), findsOneWidget);
    expect(
      tester.widget<ColoredBox>(_key('code-toolbar')).color,
      isNot(tester.widget<ColoredBox>(_key('code-body')).color),
    );
    await tester.tap(find.text('复制'));
    await tester.pump();
    await tester.pump(const Duration(seconds: 2));
    expect(copied, code);
    await tester.tap(find.byTooltip('在检查器中打开'));
    expect(preview!.path, 'lib/my file.dart');
    expect(preview!.languageHint, 'dart');
    expect(preview!.text, code);
  });

  testWidgets('划选代码的右键引用不夹带工具栏或行号', (tester) async {
    final session = _session([_turn(1, reply: '```dart\nprint(123);\n```')]);
    String? quoted;
    await _view(
      tester,
      FlintTranscript(session: session, onQuoteSelection: (s) => quoted = s),
    );
    final line = tester.getRect(find.text('print(123);'));
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    addTearDown(mouse.removePointer);
    await mouse.down(line.centerLeft + const Offset(1, 0));
    await tester.pump();
    await mouse.moveTo(line.center);
    await tester.pump();
    await mouse.moveTo(line.centerRight - const Offset(1, 0));
    await mouse.up();
    await tester.pumpAndSettle();
    await tester.tapAt(line.center, buttons: kSecondaryMouseButton);
    await tester.pumpAndSettle();
    await tester.tap(_key('selection-quote-btn'));
    await tester.pump();
    expect(quoted, 'print(123);');
  });

  test('路径、围栏属性和高密度语法高亮不会改写源码', () {
    expect(parseFenceInfo('lib/code.dart'), (
      language: 'dart',
      path: 'lib/code.dart',
    ));
    expect(parseFenceInfo('ts src/file.ts'), (
      language: 'ts',
      path: 'src/file.ts',
    ));
    expect(parseFenceInfo('bash'), (language: 'bash', path: null));
    final text = 'final n = 42; ' * 2600;
    final span = buildHighlightedCodeSpan(
      text,
      language: 'dart',
      dark: false,
      palette: FlintPalette.light,
    );
    expect(span.toPlainText(), text);
    expect(span.children, isNull);
    expect(diffStats('--- a/a\n+++ b/a\n@@ -1 +1 @@\n--- x\n+++ x\n'), (
      added: 1,
      removed: 1,
    ));
  });

  for (final (tool, detail, output) in [
    ('read_file', 'lib/read.dart', 'void main() {}'),
    ('apply_patch', 'lib/main.dart', _diff),
    (
      'run_workspace_command',
      'dart test',
      'exit_code=0 elapsed_ms=12\nstdout:\nok\nstderr:\n',
    ),
  ]) {
    testWidgets('单击折叠的 $tool 直接打开对应的检查器预览', (tester) async {
      final session = _session([_turn(1)]);
      _emit(
        session,
        1,
        const PayloadTaskStateChanged(state: TaskState.running),
      );
      _emit(
        session,
        2,
        PayloadToolStarted(callId: 'work', tool: tool, detail: detail),
      );
      _emit(
        session,
        3,
        PayloadToolCompleted(
          callId: 'work',
          success: true,
          output: InlineText(output),
        ),
      );
      _emit(
        session,
        4,
        const PayloadTaskStateChanged(state: TaskState.completed),
      );
      InspectorFilePreview? preview;
      await _view(
        tester,
        FlintTranscript(
          session: session,
          onOpenFilePreview: (p) => preview = p,
        ),
      );
      final row = _key('summary-work');
      expect(tester.getSize(row).height, lessThanOrEqualTo(38));
      expect(find.byType(FlintDiffView), findsNothing);
      if (tool == 'apply_patch') {
        expect(
          find.descendant(of: row, matching: find.text('+2')),
          findsOneWidget,
        );
        expect(
          find.descendant(of: row, matching: find.text('-1')),
          findsOneWidget,
        );
      }
      await tester.tap(
        find.descendant(of: row, matching: find.text(detail.split('/').last)),
      );
      expect(preview!.text, output);
      expect(preview!.isCommand, tool == 'run_workspace_command');
      expect(preview!.isDiff, tool == 'apply_patch');
      expect(preview!.path, preview!.isCommand ? isNull : detail);
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: Scaffold(
            body: FlintInspector(
              session: session,
              tab: 5,
              visible: true,
              openedFiles: [preview!],
              onTabChanged: (_) {},
              onClose: () {},
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      if (preview!.isCommand) {
        expect(_key('inspector-command-output'), findsOneWidget);
        expect(find.text('ok'), findsOneWidget);
        expect(find.text('退出码 0 · 耗时 12 毫秒'), findsOneWidget);
      } else if (preview!.isDiff) {
        expect(find.byType(FlintDiffView), findsOneWidget);
      } else {
        expect(find.text(output), findsOneWidget);
      }
    });
  }

  testWidgets('变更栏聚焦远端行、单行路径和统计，行号与新旧内容对齐', (tester) async {
    final files = List.generate(
      32,
      (i) => FileChange(
        turnId: 'turn-1',
        number: 1,
        path: 'lib/src/test_$i.dart',
        undone: false,
        diff: HistoryArtifact(
          callId: 'edit-$i',
          kind: ArtifactKind.diff,
          body: HistoryBodyInline(text: InlineText(_diff)),
        ),
      ),
    );
    final session = _session([
      _turn(1, reply: '完成'),
    ], command: (_) async => DesktopReplyChanges(files: files));
    int? selected;
    await _view(
      tester,
      FlintInspector(
        session: session,
        tab: 1,
        visible: true,
        focusChangePath: files.last.path,
        onTabChanged: (i) => selected = i,
        onClose: () {},
      ),
      size: const Size(360, 650),
    );
    await tester.pumpAndSettle();
    final row = _key('change-row-turn-1-edit-31');
    final path = find.text(files.last.path);
    expect(path.hitTestable(), findsOneWidget);
    expect(
      tester.getCenter(path).dy,
      tester.getCenter(find.descendant(of: row, matching: find.text('+2'))).dy,
    );
    expect(find.text(files[25].path), findsNothing);
    for (final (line, content) in [
      ('99', '-old'),
      ('103', '+new'),
      ('104', '+extra'),
    ]) {
      expect(
        tester.getCenter(find.text(line)).dy,
        tester.getCenter(find.text(content)).dy,
      );
    }
    await tester.tap(_key('inspector-tab-3'));
    expect(selected, 3);
    final active =
        tester.widget<DecoratedBox>(_key('inspector-tab-1')).decoration
            as BoxDecoration;
    expect(active.border, isNull);
    expect(active.boxShadow, isNull);
    expect(active.color, FlintPalette.of(tester.element(row)).elevated);
  });

  testWidgets('大差异异步建索引，只创建视口附近的行，可直达末尾', (tester) async {
    final diff =
        '@@ -1,0 +1,15000 @@\n${List.generate(15000, (i) => '+line $i').join('\n')}';
    await _view(tester, FlintDiffView(text: diff, maxHeight: 320));
    for (
      var attempt = 0;
      attempt < 100 && find.byType(ListView).evaluate().isEmpty;
      attempt++
    ) {
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 20)),
      );
      await tester.pump();
    }
    expect(find.text('+line 0'), findsOneWidget);
    expect(find.text('+line 14999'), findsNothing);
    expect(find.byType(Text).evaluate().length, lessThan(200));
    final position = Scrollable.of(tester.element(find.text('+line 0')))
        .position;
    position.jumpTo(position.maxScrollExtent);
    await tester.pump();
    expect(find.text('+line 14999'), findsOneWidget);
    expect(find.text('15000'), findsOneWidget);
    expect(find.byType(Text).evaluate().length, lessThan(200));
    expect(tester.takeException(), isNull);
  });
}
