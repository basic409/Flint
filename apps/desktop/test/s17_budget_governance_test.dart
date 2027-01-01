import 'package:flint/budget_monitor.dart';
import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/budget_banner.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

class _Ledger {
  BudgetConfig budget = const BudgetConfig();
  String daily = '1250001';
  String session = '0';
  bool unknown = true;
  final commands = <DesktopCommand>[];

  DesktopSettings get settings => DesktopSettings(
    budget: budget,
    providers: const [
      ProviderConfig(
        id: 'p',
        name: '本地',
        enabled: true,
        format: ByokFormat.openAiCompatible,
        baseUrl: '',
      ),
    ],
    models: const [
      ModelConfig(
        providerId: 'p',
        modelId: 'model',
        displayName: '执行模型',
        enabled: true,
        contextLimit: 100,
        multiplier: '1',
      ),
    ],
    routing: const RoleRouting(
      executor: ModelRef(providerId: 'p', modelId: 'model'),
    ),
    leftWidth: 248,
    rightWidth: 320,
  );

  Future<DesktopReply> command(DesktopCommand cmd) async {
    commands.add(cmd);
    switch (cmd) {
      case DesktopCommandSessions():
        return DesktopReplySessions(
          settings: settings,
          sessions: [
            ChatSession(sessionId: 'a', label: '测试会话', after: WireU64('0')),
          ],
        );
      case DesktopCommandSetBudgetConfig():
        budget = cmd.budget;
        return DesktopReplySettings(settings: settings);
      case DesktopCommandGetBudgetSummary():
        return DesktopReplyBudgetSummary(
          sessionId: cmd.sessionId,
          summary: BudgetSummary(
            dailyUsdMicros: WireU64(daily),
            sessionUsdMicros: WireU64(cmd.sessionId == null ? '0' : session),
            dailyHasUnknownCost: unknown,
            sessionHasUnknownCost: false,
          ),
        );
      default:
        return const DesktopReplyAccepted();
    }
  }
}

Future<void> _pump(WidgetTester tester, _Ledger ledger) async {
  await tester.binding.setSurfaceSize(const Size(1280, 900));
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(Brightness.light),
      home: FlintShell(
        dark: false,
        onToggleTheme: () {},
        command: ledger.command,
      ),
    ),
  );
  await tester.pumpAndSettle();
}

Future<void> _tap(WidgetTester tester, String text) async {
  await tester.tap(find.text(text));
  await tester.pumpAndSettle();
}

Finder _field(String key) => find.descendant(
  of: find.byKey(ValueKey(key)),
  matching: find.byType(TextField),
);

final _composer = find.descendant(
  of: find.byType(FlintComposer),
  matching: find.byType(TextField),
);

void _flat(WidgetTester tester, Finder root) {
  final boxes = tester.widgetList<DecoratedBox>(
    find.descendant(of: root, matching: find.byType(DecoratedBox)),
  );
  expect(boxes, isNotEmpty);
  for (final box in boxes) {
    if (box.decoration case final BoxDecoration decoration) {
      expect(decoration.boxShadow, isNull);
      expect(decoration.gradient, isNull);
      if (decoration.color case final color?) {
        expect(color.r, color.g);
        expect(color.g, color.b);
      }
    }
  }
}

void main() {
  test('美元和微美元精确往返，空值、负数、过多小数和溢出单独处理', () {
    expect(parseBudgetUsd('  '), isNull);
    for (final text in ['0.000001', '1.25', '18446744073709.551615']) {
      expect(formatBudgetUsd(parseBudgetUsd(text)!), text);
    }
    for (final text in [
      '0',
      '-1',
      '0.0000001',
      '1e3',
      '18446744073709.551616',
    ]) {
      expect(() => parseBudgetUsd(text), throwsFormatException);
    }
  });

  testWidgets('预算卡片精确显示今日已知费用，保存回显与清空上限', (tester) async {
    final ledger = _Ledger();
    await _pump(tester, ledger);
    Future<void> open() async {
      await _tap(tester, '设置');
      await _tap(tester, '预算与上下文');
    }

    await open();
    expect(find.text('预算与上下文治理'), findsOneWidget);
    final today = tester.widget<Text>(find.text('1.250001 美元'));
    expect(
      today.style!.fontFeatures,
      contains(const FontFeature.tabularFigures()),
    );
    expect(find.textContaining('含未定价请求'), findsOneWidget);
    _flat(tester, find.byKey(const ValueKey('budget-card')));
    await _tap(tester, '70%');
    await tester.enterText(_field('budget-session'), '0');
    await _tap(tester, '保存预算');
    expect(ledger.commands.whereType<DesktopCommandSetBudgetConfig>(), isEmpty);
    await tester.enterText(_field('budget-session'), '2.500000');
    await tester.enterText(_field('budget-daily'), '4.000001');
    await tester.tap(find.byType(FlintSwitch));
    await tester.pumpAndSettle();
    await _tap(tester, '保存预算');
    expect(ledger.budget.contextWarnPercent, 70);
    expect(ledger.budget.sessionBudgetUsdMicros!.value, '2500000');
    expect(ledger.budget.dailyBudgetUsdMicros!.value, '4000001');
    expect(ledger.budget.confirmBeforeOverBudget, isFalse);
    tester.widget<FlintSettings>(find.byType(FlintSettings)).onClose();
    await tester.pumpAndSettle();
    await open();
    expect(
      tester.widget<TextField>(_field('budget-session')).controller!.text,
      '2.5',
    );
    expect(
      tester.widget<TextField>(_field('budget-daily')).controller!.text,
      '4.000001',
    );
    expect(tester.widget<FlintSwitch>(find.byType(FlintSwitch)).value, isFalse);
    await tester.enterText(_field('budget-session'), '');
    await tester.enterText(_field('budget-daily'), '');
    await _tap(tester, '保存预算');
    expect(ledger.budget.sessionBudgetUsdMicros, isNull);
    expect(ledger.budget.dailyBudgetUsdMicros, isNull);
  });

  testWidgets('水位和费用随用量更新，关闭确认时仍显示提醒', (tester) async {
    final ledger = _Ledger()
      ..budget = BudgetConfig(
        contextWarnPercent: 70,
        sessionBudgetUsdMicros: WireU64('1000000'),
        confirmBeforeOverBudget: false,
      );
    await _pump(tester, ledger);
    await _tap(tester, '测试会话');
    final session = tester
        .widget<FlintComposer>(find.byType(FlintComposer))
        .session!;
    session.synchronize(
      const HistoryPage(
        sessionId: 'a',
        turns: [
          HistoryTurn(
            number: 1,
            taskId: 't',
            turnId: 'u',
            userText: '问题',
            assistantText: '回答',
            askState: AskState.answered,
            artifacts: [],
          ),
        ],
      ),
    );
    session.setCaughtUp(true);
    Future<void> usage(int count) async {
      session.accept(
        EventDelta(
          eventId: 'e$count',
          sessionId: 'a',
          taskId: 't',
          turnId: 'u',
          sequence: WireU64('$count'),
          timestamp: WireU64('$count'),
          payload: PayloadUsageUpdated(
            usage: Usage(
              requestId: 'r',
              provider: 'p',
              model: 'model',
              confidence: Confidence.reported,
              role: ModelRole.executor,
              contextUsed: count,
              contextLimit: 100,
            ),
          ),
        ),
      );
      await tester.pump(const Duration(milliseconds: 150));
      await tester.pumpAndSettle();
    }

    await usage(69);
    expect(find.byType(FlintBudgetBanner), findsNothing);
    await usage(70);
    expect(find.textContaining('上下文已用 70%'), findsOneWidget);
    ledger.session = '1000000';
    await usage(71);
    expect(find.text('本次会话费用已达到上限'), findsOneWidget);
    _flat(tester, find.byType(FlintBudgetBanner));
    await tester.enterText(_composer, '继续');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(find.byType(FlintNextTurnBudgetDialog), findsNothing);
    expect(ledger.commands.whereType<DesktopCommandSend>().single.prompt, '继续');
  });

  testWidgets('关闭横幅仍执行发送前确认，确认后只发送一次', (tester) async {
    final ledger = _Ledger()
      ..session = '850000'
      ..budget = BudgetConfig(sessionBudgetUsdMicros: WireU64('1000000'));
    await _pump(tester, ledger);
    await _tap(tester, '测试会话');
    expect(find.text('本次会话费用接近上限'), findsOneWidget);
    await tester.tap(find.byTooltip('本轮不再提醒'));
    await tester.pumpAndSettle();
    expect(find.byType(FlintBudgetBanner), findsNothing);
    ledger.session = '1000001';
    await tester.enterText(_composer, '提交消息');
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('composer-send')));
    await tester.pumpAndSettle();
    expect(find.text('本次会话费用已超过上限'), findsOneWidget);
    expect(ledger.commands.whereType<DesktopCommandSend>(), isEmpty);
    await _tap(tester, '继续发送');
    expect(
      ledger.commands.whereType<DesktopCommandSend>().single.prompt,
      '提交消息',
    );
  });

  testWidgets('新草稿发送前重查跨会话费用，取消时不创建会话', (tester) async {
    final ledger = _Ledger()
      ..budget = BudgetConfig(dailyBudgetUsdMicros: WireU64('2000000'));
    await _pump(tester, ledger);
    expect(find.byType(FlintBudgetBanner), findsNothing);
    ledger.daily = '2100000';
    await tester.enterText(_composer, '保留草稿');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(find.byType(FlintNextTurnBudgetDialog), findsOneWidget);
    expect(tester.widget<Dialog>(find.byType(Dialog)).elevation, 0);
    expect(find.textContaining('含未定价请求'), findsWidgets);
    await _tap(tester, '取消');
    expect(ledger.commands.whereType<DesktopCommandCreate>(), isEmpty);
    expect(tester.widget<TextField>(_composer).controller!.text, '保留草稿');
    expect(find.text('今日费用已超过上限'), findsOneWidget);
  });
}
