import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/tokens.dart';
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
  Future<DesktopReply> Function(DesktopCommand) command,
) {
  final session = SessionController(
    '会话',
    SessionFeed(HistoryPipe.desktop, const SessionCursor(sessionId: 'chat-1')),
    command: command,
  );
  addTearDown(session.dispose);
  return session;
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
      for (final input in ['0', '101%', '9999999999', '96k', '81%']) {
        await tester.enterText(field, input);
        await tester.tap(find.text('保存阈值'));
        await tester.pumpAndSettle();
        if (input == '96k') expect(saved.compression.thresholdTokens, 96000);
      }
      expect(updates, 6);
      await tester.tap(find.byType(FlintSwitch));
      await tester.pumpAndSettle();
      expect(saved.compression.autoEnabled, isFalse);
      expect(saved.compression.thresholdPercent, 81);
      expect(saved.compression.thresholdTokens, isNull);
    },
  );

  testWidgets('usage popover reports progress and prevents double dispatch', (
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
    await tester.pumpWidget(_host(FlintUsageButton(session: session)));
    await tester.tap(find.byType(FlintUsageButton));
    await tester.pumpAndSettle();
    await tester.tap(find.text('立即压缩上下文'));
    await tester.pump();
    expect(find.text('正在整理交接摘要…'), findsOneWidget);
    expect(
      tester
          .widget<FlintButton>(find.byKey(const ValueKey('compact-context')))
          .onPressed,
      isNull,
    );
    await tester.pump(const Duration(milliseconds: 450));
    await tester.pumpAndSettle();
    expect((calls.first as DesktopCommandCompactContext).sessionId, 'chat-1');
    expect((calls.last as DesktopCommandCompactionStatus).sessionId, 'chat-1');
    expect(calls.length, 2);
    expect(find.text('已压缩上下文，历史原文已保留。'), findsOneWidget);
  });

  testWidgets('/compact is a local command and never sends chat text', (
    tester,
  ) async {
    final text = TextEditingController();
    final focus = FocusNode();
    addTearDown(text.dispose);
    addTearDown(focus.dispose);
    var requests = 0;
    var messages = 0;
    final session = _session((command) async {
      expect(command, isA<DesktopCommandCompactContext>());
      requests++;
      return const DesktopReplyContextCompaction(state: CompactionState.empty);
    });
    await tester.pumpWidget(
      _host(
        FlintComposer(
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
          onSend: () => messages++,
          onStop: null,
          onSelectModel: (_) {},
          onSelectCli: () {},
          onToggleOrchestration: (_) {},
          onOpenSettings: () {},
        ),
      ),
    );
    await tester.enterText(find.byType(TextField), '/compact');
    await tester.pumpAndSettle();
    expect(find.textContaining('/compact'), findsWidgets);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(text.text, isEmpty);
    expect(messages, 0);
    expect(requests, 1);
    expect(find.text('暂无需要压缩的已完成对话。'), findsOneWidget);
  });
}
