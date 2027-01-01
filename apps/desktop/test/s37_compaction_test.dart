import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

DesktopSettings _settings([
  CompressionConfig compression = const CompressionConfig(),
]) => DesktopSettings(
  providers: const [],
  models: const [],
  routing: const RoleRouting(),
  leftWidth: 248,
  rightWidth: 320,
  compression: compression,
);

Widget _host(Widget child) => MaterialApp(
  theme: buildFlintTheme(Brightness.light),
  home: Scaffold(
    body: Align(alignment: Alignment.bottomCenter, child: child),
  ),
);

SessionController _session(
  Future<DesktopReply> Function(DesktopCommand) command, {
  String id = 'chat-1',
}) {
  final session = SessionController(
    '会话',
    SessionFeed(HistoryPipe.desktop, SessionCursor(sessionId: id)),
    command: command,
  );
  addTearDown(session.dispose);
  return session;
}

Widget _chat(SessionController session, Widget controls) => _host(
  Column(
    children: [
      Expanded(child: FlintTranscript(session: session, bottomPadding: 0)),
      controls,
    ],
  ),
);

FlintComposer _composer(SessionController session, VoidCallback send) {
  final text = TextEditingController();
  final focus = FocusNode();
  addTearDown(text.dispose);
  addTearDown(focus.dispose);
  return FlintComposer(
    controller: text,
    focusNode: focus,
    settings: _settings(),
    workspaces: const [],
    selectedWorkspace: null,
    branch: null,
    selectedModel: null,
    useCli: false,
    orchestrating: false,
    syncing: false,
    onResync: null,
    canUseCli: false,
    busy: false,
    sending: false,
    session: session,
    onSend: send,
    onStop: null,
    onSelectModel: (_) {},
    onSelectCli: () {},
    onToggleOrchestration: (_) {},
    onOpenSettings: () {},
    promptTemplates: const [
      PromptTemplate(name: 'first', content: '检查变更'),
      PromptTemplate(name: 'second', content: '总结内容'),
    ],
  );
}

void main() {
  testWidgets(
    'settings persist presets, manual thresholds and the off switch',
    (tester) async {
      var saved = _settings();
      var updates = 0;
      await tester.binding.setSurfaceSize(const Size(1000, 800));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      await tester.pumpWidget(
        _host(
          StatefulBuilder(
            builder: (context, update) => FlintSettings(
              settings: saved,
              dark: false,
              onToggleTheme: () {},
              onClose: () {},
              onCommand: (cmd) async {
                final request = cmd as DesktopCommandSetCompression;
                return DesktopReplySettings(
                  settings: _settings(request.compression),
                );
              },
              onSettingsUpdated: (value) => update(() {
                saved = value;
                updates++;
              }),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('编排与路由'));
      await tester.pumpAndSettle();
      expect(find.text('上下文压缩'), findsOneWidget);
      for (final k in [64, 100, 200]) {
        await tester.tap(find.text('${k}K'));
        await tester.pumpAndSettle();
        expect(saved.compression.thresholdTokens, k * 1000);
        expect(saved.compression.thresholdPercent, isNull);
      }
      await tester.tap(find.text('75%'));
      await tester.pumpAndSettle();
      expect(saved.compression.thresholdPercent, 75);
      expect(saved.compression.thresholdTokens, isNull);
      final field = find.descendant(
        of: find.byKey(const ValueKey('compression-threshold')),
        matching: find.byType(TextField),
      );
      expect(field, findsNothing);
      await tester.tap(find.text('自定义'));
      await tester.pumpAndSettle();
      String threshold() => tester.widget<TextField>(field).controller!.text;
      expect(threshold(), '75%');
      for (final input in ['0', '101%', '9999999999', '96k', '81%']) {
        await tester.enterText(field, input);
        await tester.tap(find.text('保存阈值'));
        await tester.pumpAndSettle();
        if (input == '96k') {
          expect(saved.compression.thresholdTokens, 96000);
          expect(threshold(), '96K');
        } else if (input == '81%') {
          expect(threshold(), '81%');
        } else {
          expect(find.textContaining('请输入正整数'), findsOneWidget);
        }
      }
      expect(updates, 6);
      await tester.tap(find.byType(FlintSwitch));
      await tester.pumpAndSettle();
      expect(saved.compression.autoEnabled, isFalse);
      expect(find.text('自定义'), findsNothing);
      expect(field, findsNothing);
      expect(find.textContaining('关闭后不会自动压缩'), findsOneWidget);
      await tester.tap(find.byType(FlintSwitch));
      await tester.pumpAndSettle();
      expect(threshold(), '81%');
      expect(saved.compression.thresholdPercent, 81);
      expect(saved.compression.thresholdTokens, isNull);
    },
  );

  testWidgets('disposing a session releases the polling delay', (tester) async {
    var requests = 0;
    final session = SessionController(
      '会话',
      SessionFeed(HistoryPipe.desktop, const SessionCursor(sessionId: 'chat')),
      command: (_) async {
        requests++;
        return const DesktopReplyContextCompaction(
          state: CompactionState.running,
        );
      },
    );
    final job = session.compactContext();
    await tester.pump();
    session.dispose();
    await job;
    await tester.pump(const Duration(seconds: 1));
    expect(requests, 1);
  });

  testWidgets(
    'disabled compression still allows manual requests and displays a rejection',
    (tester) async {
      final session = _session(
        (_) async => throw const BackendErrorRejected(reason: '请稍后再试'),
      );
      await tester.pumpWidget(
        _chat(
          session,
          FlintUsageButton(
            session: session,
            compression: const CompressionConfig(autoEnabled: false),
          ),
        ),
      );
      await tester.tap(find.byType(FlintUsageButton));
      await tester.pumpAndSettle();
      expect(find.text('自动压缩：已关闭'), findsOneWidget);
      await tester.tap(find.text('立即压缩上下文'));
      await tester.pumpAndSettle();
      expect(find.text('请稍后再试'), findsOneWidget);
      expect(find.text('重试'), findsOneWidget);
    },
  );

  testWidgets('usage closes and the transcript follows a session-owned job', (
    tester,
  ) async {
    final calls = <DesktopCommand>[];
    final session = _session((command) async {
      calls.add(command);
      return DesktopReplyContextCompaction(
        state: command is DesktopCommandCompactContext
            ? CompactionState.running
            : CompactionState.completed,
      );
    });
    final other = _session(
      (_) async => const DesktopReplyAccepted(),
      id: 'chat-2',
    );
    Widget view(SessionController s) => _chat(
      s,
      FlintUsageButton(
        key: ObjectKey(s),
        session: s,
        compression: const CompressionConfig(thresholdTokens: 100000),
      ),
    );
    await tester.pumpWidget(view(session));
    await tester.tap(find.byType(FlintUsageButton));
    await tester.pumpAndSettle();
    expect(find.text('自动压缩：达到 100K Token'), findsOneWidget);
    await tester.tap(find.text('立即压缩上下文'));
    await tester.pump();
    await session.compactContext();
    await tester.pump(const Duration(milliseconds: 250));
    expect(find.text('立即压缩上下文'), findsNothing);
    expect(
      find.descendant(
        of: find.byType(FlintTranscript),
        matching: find.text('正在压缩上下文…'),
      ),
      findsOneWidget,
    );
    expect(find.text('正在整理上下文摘要，历史原文将完整保留'), findsOneWidget);
    await tester.pumpWidget(view(other));
    expect(find.text('正在压缩上下文…'), findsNothing);
    await tester.pump(const Duration(milliseconds: 450));
    await tester.pumpAndSettle();
    expect(other.compactionFeedback.value, isNull);
    expect(find.text('已压缩上下文，保留历史原文'), findsNothing);
    await tester.pumpWidget(view(session));
    await tester.pumpAndSettle();
    expect((calls.first as DesktopCommandCompactContext).sessionId, 'chat-1');
    expect((calls.last as DesktopCommandCompactionStatus).sessionId, 'chat-1');
    expect(calls.length, 2);
    expect(find.text('已压缩上下文，保留历史原文'), findsOneWidget);
    await tester.tap(find.byTooltip('关闭压缩提示'));
    await tester.pumpAndSettle();
    expect(session.compactionFeedback.value, isNull);
    expect(find.text('已压缩上下文，保留历史原文'), findsNothing);
  });

  testWidgets(
    '/compact clears the draft and reveals progress below a long transcript',
    (tester) async {
      final calls = <DesktopCommand>[];
      final session = _session((command) async {
        calls.add(command);
        return DesktopReplyContextCompaction(
          state: command is DesktopCommandCompactContext
              ? CompactionState.running
              : CompactionState.completed,
        );
      });
      session.synchronize(
        HistoryPage(
          sessionId: 'chat-1',
          turns: [
            for (var i = 20; i > 0; i--)
              HistoryTurn(
                artifacts: const [],
                number: i,
                userText: '问题 $i',
                assistantText: '回答 $i',
                askState: AskState.answered,
              ),
          ],
        ),
      );
      final composer = _composer(session, () => fail('不应发送聊天消息'));
      await tester.pumpWidget(_chat(session, composer));
      await tester.pumpAndSettle();
      final list = find.descendant(
        of: find.byType(FlintTranscript),
        matching: find.byType(ListView),
      );
      final scroll = tester.widget<ListView>(list).controller!;
      scroll.jumpTo(0);
      await tester.pump();
      await tester.enterText(find.byType(TextField), '/compact');
      await tester.pumpAndSettle();
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pump();
      expect(composer.controller.text, isEmpty);
      await tester.pump(const Duration(milliseconds: 320));
      await tester.pump();
      expect(
        scroll.position.extentAfter,
        0,
        reason:
            'offset=${scroll.offset}, max=${scroll.position.maxScrollExtent}',
      );
      expect(find.text('正在压缩上下文…'), findsOneWidget);
      expect(
        tester.getRect(list).contains(tester.getCenter(find.text('正在压缩上下文…'))),
        isTrue,
      );
      await tester.enterText(find.byType(TextField), '下一条消息');
      await tester.pump();
      final send = find.byKey(const ValueKey('composer-send'));
      expect(tester.widget<FlintButton>(send).onPressed, isNull);
      await tester.pump(const Duration(milliseconds: 450));
      await tester.pumpAndSettle();
      expect(tester.widget<FlintButton>(send).onPressed, isNotNull);
      expect(composer.controller.text, '下一条消息');
      expect(calls, hasLength(2));
      expect(find.text('已压缩上下文，保留历史原文'), findsOneWidget);
    },
  );

  testWidgets('slash navigation wraps, respects IME, dismisses and completes', (
    tester,
  ) async {
    var requests = 0;
    final session = _session((_) async {
      requests++;
      return const DesktopReplyContextCompaction(state: CompactionState.empty);
    });
    final composer = _composer(session, () => fail('不应发送聊天消息'));
    await tester.pumpWidget(_chat(session, composer));
    final field = find.byType(TextField);
    Future<void> press(LogicalKeyboardKey key) async {
      await tester.sendKeyEvent(key);
      await tester.pumpAndSettle();
    }

    bool selected(String key) =>
        tester.widget<FlintButton>(find.byKey(ValueKey(key))).selected;
    await tester.enterText(field, '/');
    await tester.pumpAndSettle();
    expect(selected('slash-compact'), isTrue);
    await press(LogicalKeyboardKey.arrowUp);
    expect(selected('slash-tpl-second'), isTrue);
    await press(LogicalKeyboardKey.arrowDown);
    expect(selected('slash-compact'), isTrue);
    await press(LogicalKeyboardKey.arrowDown);
    await press(LogicalKeyboardKey.enter);
    expect(composer.controller.text, '检查变更');
    await tester.enterText(field, '/s');
    await tester.pumpAndSettle();
    await press(LogicalKeyboardKey.escape);
    expect(find.text('/second'), findsNothing);
    expect(composer.controller.text, '/s');
    const preedit = TextEditingValue(
      text: '/c',
      selection: TextSelection.collapsed(offset: 2),
      composing: TextRange(start: 1, end: 2),
    );
    tester.testTextInput.updateEditingValue(preedit);
    await tester.pumpAndSettle();
    for (final key in [
      LogicalKeyboardKey.arrowDown,
      LogicalKeyboardKey.tab,
      LogicalKeyboardKey.enter,
      LogicalKeyboardKey.escape,
    ]) {
      await press(key);
      expect(composer.controller.value, preedit);
    }
    expect(requests, 0);
    await tester.enterText(field, '/co');
    await tester.pumpAndSettle();
    await press(LogicalKeyboardKey.tab);
    expect(composer.controller.text, '/compact');
    await tester.tap(find.byKey(const ValueKey('slash-compact')));
    await tester.pumpAndSettle();
    expect(composer.controller.text, isEmpty);
    expect(requests, 1);
    expect(find.text('当前暂无需要压缩的已完成对话'), findsOneWidget);
  });

  testWidgets('partial and failed jobs can be retried in place', (
    tester,
  ) async {
    final results = [
      CompactionState.partial,
      CompactionState.failed,
      CompactionState.completed,
    ];
    final session = _session(
      (_) async => DesktopReplyContextCompaction(state: results.removeAt(0)),
    );
    await tester.pumpWidget(_chat(session, const SizedBox.shrink()));
    await session.compactContext();
    await tester.pumpAndSettle();
    expect(find.text('已保存部分摘要，可再次压缩继续'), findsOneWidget);
    await tester.tap(find.text('重试'));
    await tester.pumpAndSettle();
    expect(find.textContaining('压缩未完成'), findsOneWidget);
    await tester.tap(find.text('重试'));
    await tester.pumpAndSettle();
    expect(find.text('已压缩上下文，保留历史原文'), findsOneWidget);
  });
}
