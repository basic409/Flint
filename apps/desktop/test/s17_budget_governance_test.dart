import 'dart:async';

import 'package:flint/budget_monitor.dart';
import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/budget_banner.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'visual_matchers.dart';

class _Ledger {
  BudgetConfig budget = const BudgetConfig();
  String daily = '1250001';
  String session = '0';
  bool unknown = true;
  Completer<void>? saving;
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
        await saving?.future;
        budget = BudgetConfig.fromJson(cmd.budget.toJson());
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
      case DesktopCommandPromptTemplates():
        return const DesktopReplyPromptTemplates(templates: []);
      case DesktopCommandReadUsage():
        return DesktopReplyUsagePage(
          sessionId: cmd.sessionId,
          records: const [],
        );
      case DesktopCommandSend():
        return const DesktopReplyAccepted();
      default:
        throw UnsupportedError(cmd.runtimeType.toString());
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

const _history = HistoryPage(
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
        expect(color, isCoolNeutral);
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
      'abc',
      'NaN',
      '1,000',
      '0.0000001',
      '1e3',
      '18446744073709.551616',
    ]) {
      expect(() => parseBudgetUsd(text), throwsFormatException);
    }
  });

  test('大额预算相差一微美元时仍能选出达到上限的范围', () {
    final cap = WireU64('18446744073709551615');
    final alert = evaluateBudgetAlert(
      budget: BudgetConfig(
        sessionBudgetUsdMicros: cap,
        dailyBudgetUsdMicros: cap,
      ),
      summary: BudgetSummary(
        sessionUsdMicros: WireU64('18446744073709551614'),
        dailyUsdMicros: cap,
        sessionHasUnknownCost: false,
        dailyHasUnknownCost: false,
      ),
    );
    expect(alert.severity, FlintBudgetSeverity.costExceeded);
    expect(alert.title, '今日费用已达到上限');
  });

  testWidgets('未定价与免费分开显示，未知费用不触发发送确认', (tester) async {
    final ledger = _Ledger()
      ..daily = '0'
      ..budget = BudgetConfig(dailyBudgetUsdMicros: WireU64('1'));
    await _pump(tester, ledger);
    await _tap(tester, '设置');
    expect(find.text('预算与上下文'), findsNothing);
    expect(find.text('费用未知'), findsNothing);
    expect(find.text('0 美元'), findsNothing);
    expect(find.byTooltip('刷新今日费用'), findsNothing);
    final unknown = (await ledger.command(
      const DesktopCommandGetBudgetSummary(),
    ) as DesktopReplyBudgetSummary).summary;
    expect(unknown.dailyHasUnknownCost, isTrue);
    ledger.unknown = false;
    final free = (await ledger.command(
      const DesktopCommandGetBudgetSummary(),
    ) as DesktopReplyBudgetSummary).summary;
    expect(free.dailyHasUnknownCost, isFalse);
    expect(free.dailyUsdMicros.value, '0');
    tester.widget<FlintSettings>(find.byType(FlintSettings)).onClose();
    await tester.pumpAndSettle();
    ledger.unknown = true;
    await _tap(tester, '测试会话');
    await tester.enterText(_composer, '继续');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(find.byType(FlintBudgetBanner), findsNothing);
    expect(find.byType(FlintNextTurnBudgetDialog), findsNothing);
    expect(ledger.commands.whereType<DesktopCommandSend>().single.prompt, '继续');
  });

  testWidgets('设置不写软上限，旧配置仍精确保存、回显与清空', (tester) async {
    final ledger = _Ledger();
    await _pump(tester, ledger);
    await _tap(tester, '设置');
    await _tap(tester, '通用');
    expect(find.byKey(const ValueKey('budget-card')), findsNothing);
    expect(find.byKey(const ValueKey('budget-session')), findsNothing);
    expect(find.byKey(const ValueKey('budget-daily')), findsNothing);
    expect(find.text('保存预算'), findsNothing);
    expect(ledger.commands.whereType<DesktopCommandSetBudgetConfig>(), isEmpty);
    _flat(tester, find.byType(FlintSettings));
    final next = BudgetConfig(
      contextWarnPercent: 70,
      confirmBeforeOverBudget: false,
      sessionBudgetUsdMicros: WireU64('2500000'),
      dailyBudgetUsdMicros: WireU64('4000001'),
    );
    final write = DesktopCommandSetBudgetConfig(budget: next);
    final wire = DesktopCommand.fromJson(
      write.toJson(),
    ) as DesktopCommandSetBudgetConfig;
    final reply = await ledger.command(wire) as DesktopReplySettings;
    expect(reply.settings.budget.toJson(), next.toJson());
    expect(formatBudgetUsd(ledger.budget.sessionBudgetUsdMicros!), '2.5');
    expect(formatBudgetUsd(ledger.budget.dailyBudgetUsdMicros!), '4.000001');
    await ledger.command(
      const DesktopCommandSetBudgetConfig(budget: BudgetConfig()),
    );
    expect(ledger.budget.sessionBudgetUsdMicros, isNull);
    expect(ledger.budget.dailyBudgetUsdMicros, isNull);
  });

  testWidgets('旧配置写入期间关闭设置，回复到达仍保留上限', (tester) async {
    final ledger = _Ledger()..saving = Completer<void>();
    await _pump(tester, ledger);
    await _tap(tester, '设置');
    final write = ledger.command(
      DesktopCommandSetBudgetConfig(
        budget: BudgetConfig(dailyBudgetUsdMicros: WireU64('1000000')),
      ),
    );
    await _tap(tester, '返回应用');
    expect(find.byType(FlintSettings), findsNothing);
    ledger.saving!.complete();
    final reply = await write as DesktopReplySettings;
    expect(reply.settings.budget.dailyBudgetUsdMicros!.value, '1000000');
    expect(
      ledger.commands.whereType<DesktopCommandSetBudgetConfig>(),
      hasLength(1),
    );
  });

  testWidgets('水位和费用随用量更新，关闭确认时不打断对话', (tester) async {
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
    session.synchronize(_history);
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
    expect(find.textContaining('上下文已用 70%'), findsNothing);
    ledger.session = '1000000';
    await usage(71);
    expect(find.text('本次会话费用已达到上限'), findsNothing);
    expect(tester.getSize(find.byType(FlintBudgetBanner)).height, 0);
    await tester.enterText(_composer, '继续');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(find.byType(FlintNextTurnBudgetDialog), findsNothing);
    expect(ledger.commands.whereType<DesktopCommandSend>().single.prompt, '继续');
  });

  testWidgets('已设上限超出后才执行发送前确认，确认后只发送一次', (tester) async {
    final ledger = _Ledger()
      ..session = '850000'
      ..budget = BudgetConfig(sessionBudgetUsdMicros: WireU64('1000000'));
    await _pump(tester, ledger);
    await _tap(tester, '测试会话');
    tester
        .widget<FlintComposer>(find.byType(FlintComposer))
        .session!
        .synchronize(_history);
    await tester.pumpAndSettle();
    expect(find.text('本次会话费用接近上限'), findsNothing);
    expect(tester.getSize(find.byType(FlintBudgetBanner)).height, 0);
    ledger.session = '1000001';
    tester
        .widget<FlintTranscript>(find.byType(FlintTranscript))
        .onQuoteSelection!('引用原文');
    await tester.pumpAndSettle();
    await tester.enterText(_composer, '  提交消息\n中文🚀  ');
    final controller = tester.widget<TextField>(_composer).controller!;
    controller.selection = const TextSelection(baseOffset: 2, extentOffset: 6);
    final draft = controller.value;
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('composer-send')));
    await tester.pumpAndSettle();
    expect(find.text('本次会话费用已超过上限'), findsOneWidget);
    await _tap(tester, '取消');
    expect(controller.value, draft);
    expect(
      tester
          .widget<FlintComposer>(find.byType(FlintComposer))
          .attachedQuotes
          .single
          .text,
      '引用原文',
    );
    expect(ledger.commands.whereType<DesktopCommandSend>(), isEmpty);
    await tester.tap(find.byKey(const ValueKey('composer-send')));
    await tester.pumpAndSettle();
    expect(ledger.commands.whereType<DesktopCommandSend>(), isEmpty);
    await _tap(tester, '继续发送');
    expect(
      ledger.commands.whereType<DesktopCommandSend>().single.prompt,
      '[引用]\n引用原文\n\n提交消息\n中文🚀',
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
    expect(ledger.commands.whereType<DesktopCommandSend>(), isEmpty);
    expect(ledger.commands.whereType<DesktopCommandUploadImage>(), isEmpty);
    expect(tester.widget<TextField>(_composer).controller!.text, '保留草稿');
    expect(find.text('今日费用已超过上限'), findsNothing);
  });
}
