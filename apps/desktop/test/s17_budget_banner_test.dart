import 'package:flint/budget_monitor.dart';
import 'package:flint/generated/protocol.dart' show Confidence;
import 'package:flint/ui/budget_banner.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/usage_summary.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _limits = FlintBudgetConfig(sessionCostCapUsd: 10, dailyCostCapUsd: 20);
const _high = ContextMeter(used: 80, limit: 100);

Widget _host(Widget child, {Brightness brightness = Brightness.light}) =>
    MaterialApp(
      theme: buildFlintTheme(brightness),
      home: Scaffold(body: Center(child: child)),
    );

void _expectFlat(WidgetTester tester, Finder root) {
  expect(root, findsOneWidget);
  final descendants = find.descendant(
    of: root,
    matching: find.byType(DecoratedBox),
  );
  for (final box in tester.widgetList<DecoratedBox>(descendants)) {
    final decoration = box.decoration;
    if (decoration is BoxDecoration) {
      expect(decoration.boxShadow, anyOf(isNull, isEmpty));
      expect(decoration.gradient, isNull);
    }
    if (decoration is ShapeDecoration) {
      expect(decoration.shadows, anyOf(isNull, isEmpty));
      expect(decoration.gradient, isNull);
    }
  }
  for (final material in tester.widgetList<Material>(
    find.descendant(of: root, matching: find.byType(Material)),
  )) {
    expect(material.elevation, 0);
  }
}

void main() {
  group('Context occupancy', () {
    test('uses the unrounded ratio and includes the 80% boundary', () {
      expect(const FlintBudgetConfig().contextWarnPercent, 80);
      for (final used in [7900, 7999]) {
        final alert = evaluateBudgetAlert(
          meter: ContextMeter(used: used, limit: 10000),
        );
        expect(alert.severity, FlintBudgetSeverity.none);
        expect(alert.suggestCompact, isFalse);
        expect(alert.shouldConfirmNextTurn, isFalse);
      }
      final alert = evaluateBudgetAlert(meter: _high);
      expect(alert.severity, FlintBudgetSeverity.contextHigh);
      expect(alert.ratio, 0.8);
      expect(alert.title, contains('80%'));
      expect(alert.suggestCompact, isTrue);
      expect(alert.shouldConfirmNextTurn, isFalse);
    });

    test('honors the configured threshold and labels previous estimates', () {
      const config = FlintBudgetConfig(contextWarnPercent: 90);
      expect(
        evaluateBudgetAlert(config: config, meter: _high).severity,
        FlintBudgetSeverity.none,
      );
      final alert = evaluateBudgetAlert(
        config: config,
        meter: const ContextMeter(
          used: 90,
          limit: 100,
          previous: true,
          confidence: Confidence.estimated,
        ),
      );
      expect(alert.title, contains('上次'));
      expect(alert.title, contains('约 90%'));
      expect(alert.suggestCompact, isTrue);
    });

    test('skips unavailable readings and bounds overshoot', () {
      for (final meter in const [
        ContextMeter(),
        ContextMeter(used: 90),
        ContextMeter(limit: 100),
        ContextMeter(used: 90, limit: 0),
        ContextMeter(used: 90, limit: -1),
      ]) {
        final alert = evaluateBudgetAlert(meter: meter);
        expect(alert.severity, FlintBudgetSeverity.none);
        expect(alert.ratio, 0);
      }
      final full = evaluateBudgetAlert(
        meter: const ContextMeter(used: 120, limit: 100),
      );
      expect(full.ratio, 1);
      expect(full.suggestCompact, isTrue);
    });
  });

  group('Soft cost caps', () {
    test('unknown costs leave only context, missing caps skip known costs', () {
      expect(
        evaluateBudgetAlert(config: _limits).severity,
        FlintBudgetSeverity.none,
      );
      final alert = evaluateBudgetAlert(config: _limits, meter: _high);
      expect(alert.severity, FlintBudgetSeverity.contextHigh);
      expect(alert.subtitle, isNot(contains('美元')));
      expect(alert.shouldConfirmNextTurn, isFalse);
      expect(
        evaluateBudgetAlert(sessionCostUsd: 200, dailyCostUsd: 500).severity,
        FlintBudgetSeverity.none,
      );
    });

    for (final daily in [false, true]) {
      test(
        '${daily ? 'daily' : 'session'} checks 85% and 100% independently',
        () {
          FlintBudgetAlert evaluate(double amount) => evaluateBudgetAlert(
            config: _limits,
            sessionCostUsd: daily ? null : amount,
            dailyCostUsd: daily ? 2 * amount : null,
          );

          final below = evaluate(8.4999);
          expect(below.severity, FlintBudgetSeverity.none);
          expect(below.shouldConfirmNextTurn, isFalse);
          final near = evaluate(8.5);
          expect(near.severity, FlintBudgetSeverity.costNearCap);
          expect(near.title, contains(daily ? '今日' : '本次会话'));
          expect(near.ratio, 0.85);
          expect(near.shouldConfirmNextTurn, isTrue);
          expect(near.suggestCompact, isFalse);
          expect(evaluate(9.9999).severity, FlintBudgetSeverity.costNearCap);
          for (final amount in [10.0, 11.0]) {
            final exceeded = evaluate(amount);
            expect(exceeded.severity, FlintBudgetSeverity.costExceeded);
            expect(exceeded.ratio, 1);
            expect(exceeded.shouldConfirmNextTurn, isTrue);
            expect(exceeded.suggestCompact, isFalse);
          }
        },
      );
    }

    test(
      'recognizes 85% for small decimal amounts without rounding to cents',
      () {
        final alert = evaluateBudgetAlert(
          config: const FlintBudgetConfig(sessionCostCapUsd: 0.07),
          sessionCostUsd: 0.0595,
        );
        expect(alert.severity, FlintBudgetSeverity.costNearCap);
        expect(alert.subtitle, contains('0.0595'));
      },
    );

    test('ignores invalid costs and non-positive or non-finite caps', () {
      for (final invalid in [-1.0, 0.0, double.nan, double.infinity]) {
        final alert = evaluateBudgetAlert(
          config: FlintBudgetConfig(
            sessionCostCapUsd: invalid,
            dailyCostCapUsd: 1,
          ),
          sessionCostUsd: 2,
          dailyCostUsd: invalid,
        );
        expect(alert.severity, FlintBudgetSeverity.none);
        expect(alert.shouldConfirmNextTurn, isFalse);
      }
    });

    test(
      'highest fraction wins before clamping and keeps compaction available',
      () {
        final alert = evaluateBudgetAlert(
          config: _limits,
          sessionCostUsd: 11,
          dailyCostUsd: 25,
          meter: _high,
        );
        expect(alert.severity, FlintBudgetSeverity.costExceeded);
        expect(alert.title, contains('今日'));
        expect(alert.subtitle, contains('80%'));
        expect(alert.ratio, 1);
        expect(alert.suggestCompact, isTrue);
        expect(alert.shouldConfirmNextTurn, isTrue);

        final tie = evaluateBudgetAlert(
          config: _limits,
          sessionCostUsd: 9,
          dailyCostUsd: 18,
          meter: _high,
        );
        expect(tie.severity, FlintBudgetSeverity.costNearCap);
        expect(tie.title, contains('本次会话'));
        expect(tie.ratio, 0.9);
        expect(tie.suggestCompact, isTrue);
        expect(tie.shouldConfirmNextTurn, isTrue);
      },
    );
  });

  testWidgets('no alert takes no space and context alone needs no dialog', (
    tester,
  ) async {
    await tester.pumpWidget(
      _host(FlintBudgetBanner(alert: evaluateBudgetAlert())),
    );
    expect(tester.getSize(find.byType(FlintBudgetBanner)), Size.zero);
    for (final meter in const [ContextMeter(), _high]) {
      final send = await FlintNextTurnBudgetDialog.show(
        context: tester.element(find.byType(Scaffold)),
        alert: evaluateBudgetAlert(meter: meter),
      );
      expect(send, isTrue);
      expect(find.byType(Dialog), findsNothing);
    }
  });

  testWidgets(
    'only offers available actions and never asks to compact for cost alone',
    (tester) async {
      await tester.pumpWidget(
        _host(FlintBudgetBanner(alert: evaluateBudgetAlert(meter: _high))),
      );
      await tester.pumpAndSettle();
      expect(find.byType(TextButton), findsNothing);
      final alert = evaluateBudgetAlert(config: _limits, dailyCostUsd: 17);
      await tester.pumpWidget(
        _host(
          FlintBudgetBanner(
            alert: alert,
            onCompact: () => fail('Unexpected compaction'),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text(alert.title), findsOneWidget);
      expect(find.byType(TextButton), findsNothing);
      expect(find.byType(Dialog), findsNothing);
    },
  );

  testWidgets('combined reminder keeps compaction independent of sending', (
    tester,
  ) async {
    final alert = evaluateBudgetAlert(
      meter: _high,
      config: _limits,
      dailyCostUsd: 18,
    );
    var compact = 0;
    await tester.pumpWidget(
      _host(FlintBudgetBanner(alert: alert, onCompact: () => compact++)),
    );
    await tester.pumpAndSettle();
    expect(find.text(alert.title), findsOneWidget);
    expect(find.textContaining('80%'), findsOneWidget);
    final gauge = tester.widget<CircularProgressIndicator>(
      find.byType(CircularProgressIndicator),
    );
    expect(gauge.value, 0.9);
    await tester.tap(find.text('立即压缩'));
    await tester.pumpAndSettle();
    expect(compact, 1);
    expect(find.byType(Dialog), findsNothing);
  });

  for (final brightness in Brightness.values) {
    testWidgets('flat banner renders and dispatches actions in $brightness', (
      tester,
    ) async {
      final alert = evaluateBudgetAlert(meter: _high);
      var compact = 0;
      var dismiss = 0;
      await tester.pumpWidget(
        _host(
          SizedBox(
            width: brightness == Brightness.light ? 680 : 260,
            child: FlintBudgetBanner(
              alert: alert,
              onCompact: () => compact++,
              onDismiss: () => dismiss++,
            ),
          ),
          brightness: brightness,
        ),
      );
      await tester.pumpAndSettle();
      final banner = find.byType(FlintBudgetBanner);
      expect(find.text(alert.title), findsOneWidget);
      expect(find.text(alert.subtitle), findsOneWidget);
      final gauge = tester.widget<CircularProgressIndicator>(
        find.byType(CircularProgressIndicator),
      );
      expect(gauge.value, 0.8);
      final boxes = find.descendant(
        of: banner,
        matching: find.byType(DecoratedBox),
      );
      final surface =
          tester.widget<DecoratedBox>(boxes.first).decoration as BoxDecoration;
      expect(surface.border, isNull);
      expect(surface.color, FlintPalette.of(tester.element(banner)).popover);
      _expectFlat(tester, banner);

      await tester.tap(find.text('立即压缩'));
      await tester.pumpAndSettle();
      expect((compact, dismiss), (1, 0));
      await tester.tap(find.byTooltip('本轮不再提醒'));
      await tester.pumpAndSettle();
      expect((compact, dismiss), (1, 1));
    });

    testWidgets('flat confirmation requires explicit consent in $brightness', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(const SizedBox.shrink(), brightness: brightness),
      );
      final alert = evaluateBudgetAlert(
        config: _limits,
        sessionCostUsd: brightness == Brightness.light ? 8.5 : 11,
      );
      for (final action in ['取消', 'Escape', '继续发送']) {
        final send = FlintNextTurnBudgetDialog.show(
          context: tester.element(find.byType(Scaffold)),
          alert: alert,
        );
        await tester.pumpAndSettle();
        expect(find.text(alert.title), findsOneWidget);
        expect(find.textContaining(alert.subtitle), findsOneWidget);
        final dialog = tester.widget<Dialog>(find.byType(Dialog));
        expect(dialog.elevation, 0);
        expect(
          (dialog.shape as RoundedRectangleBorder).side,
          BorderSide(
            color: FlintPalette.of(tester.element(find.byType(Dialog)))
                .hairline,
          ),
        );
        _expectFlat(tester, find.byType(FlintNextTurnBudgetDialog));
        if (action == 'Escape') {
          await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        } else {
          await tester.tap(find.text(action));
        }
        await tester.pumpAndSettle();
        expect(await send, action == '继续发送');
        expect(find.byType(Dialog), findsNothing);
      }
    });
  }
}
