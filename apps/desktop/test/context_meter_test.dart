import 'dart:async';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/usage_summary.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _model = ModelRef(providerId: 'one', modelId: 'small');
const _other = ModelRef(providerId: 'one', modelId: 'large');

SessionController _controller({
  String id = 'meter',
  Future<DesktopReply> Function(DesktopCommand)? command,
  int? after,
}) {
  final session = SessionController(
    id,
    SessionFeed(
      HistoryPipe.desktop,
      SessionCursor(
        sessionId: id,
        after: after == null ? null : WireU64('$after'),
      ),
    ),
    command: command,
  );
  addTearDown(session.dispose);
  return session;
}

HistoryTurn _turn(int number, {AskState state = AskState.streaming}) =>
    HistoryTurn(
      number: number,
      userText: '',
      assistantText: '',
      taskId: 't$number',
      turnId: 'u$number',
      askState: state,
      artifacts: const [],
    );

void _sync(SessionController session, List<HistoryTurn> turns) {
  session.synchronize(
    HistoryPage(sessionId: session.feed.cursor.sessionId, turns: turns),
  );
  session.setCaughtUp(true);
}

Usage _usage(
  String id,
  int? used, {
  int? limit,
  ModelRef model = _model,
  ModelRole role = ModelRole.executor,
  Confidence? confidence,
  int? input,
  int? read,
  String? cost,
}) => Usage(
  requestId: id,
  provider: model.providerId,
  model: model.modelId,
  role: role,
  confidence:
      confidence ?? (used == null ? Confidence.unknown : Confidence.reported),
  contextUsed: used,
  contextLimit: limit,
  inputTokens: input,
  cacheReadTokens: read,
  cost: cost == null
      ? null
      : CostSnapshot(
          confidence: Confidence.reported,
          source: 'desktop',
          priceVersion: '1',
          currency: 'USD',
          displayCurrency: 'USD',
          exchangeRate: '1',
          multiplier: '1',
          displayCost: cost,
        ),
);

void _send(
  SessionController session,
  int seq,
  Payload payload, {
  int turn = 1,
}) {
  session.accept(
    EventDelta(
      eventId: 'e$seq',
      sessionId: session.feed.cursor.sessionId,
      taskId: 't$turn',
      turnId: 'u$turn',
      sequence: WireU64('$seq'),
      timestamp: WireU64('$seq'),
      payload: payload,
    ),
  );
}

void _publish(
  SessionController session,
  int seq,
  Usage usage, {
  int turn = 1,
}) => _send(session, seq, PayloadUsageUpdated(usage: usage), turn: turn);

Widget _app(Widget child, {Brightness brightness = Brightness.light}) =>
    MaterialApp(
      theme: buildFlintTheme(brightness),
      home: Scaffold(
        body: Align(alignment: Alignment.bottomCenter, child: child),
      ),
    );

void main() {
  test('decimal suffixes round once, carry and drop trailing zeros', () {
    for (final entry in <int?, String>{
      null: '—',
      0: '0',
      999: '999',
      1000: '1K',
      1049: '1K',
      1050: '1.1K',
      9949: '9.9K',
      9950: '10K',
      99950: '100K',
      100000: '100K',
      250000: '250K',
      999949: '999.9K',
      999950: '1M',
      999999: '1M',
      1000000: '1M',
      1049999: '1M',
      1050000: '1.1M',
      999949999: '999.9M',
      999950000: '1B',
      4294967295: '4.3B',
    }.entries) {
      expect(compactTokens(entry.key), entry.value, reason: '${entry.key}');
    }
  });

  test('unknown, zero, over capacity and estimated readings stay distinct', () {
    final s = _controller();
    _sync(s, [_turn(1)]);
    ContextMeter meter() => s.contextMeter(model: _model);
    expect(meter().compact, '— / —');
    _publish(s, 1, _usage('a', null, input: 700000, limit: 0));
    expect(meter().waterline, '不可用');
    expect(meter().ratio, isNull);
    expect(meter().used, isNull);
    _publish(s, 2, _usage('b', 0, limit: 100));
    expect(meter().compact, '0 / 100');
    expect(meter().waterline, '0%');
    _publish(
      s,
      3,
      _usage('c', 107, limit: 100, confidence: Confidence.estimated),
    );
    expect(meter().ratio, 1);
    expect(meter().waterline, '107%');
    expect(meter().confidence, Confidence.estimated);
    _publish(s, 4, _usage('d', 240, confidence: Confidence.unknown));
    expect(meter().used, 107);
    expect(meter().previous, isTrue);
    _publish(s, 5, _usage('e', 2));
    expect(meter().exact, '2 / —');
    expect(meter().waterline, '不可用');
    expect(
      s.contextMeter(model: _model, configuredLimit: 1000000).waterline,
      '<0.1%',
    );
  });

  test(
    'readings follow the selected provider, model, role and session only',
    () {
      final s = _controller();
      _sync(s, [_turn(1)]);
      _publish(s, 1, _usage('a', 100000, limit: 1000000));
      _publish(s, 2, _usage('b', 20, role: ModelRole.summarizer));
      _publish(s, 3, _usage('c', 32, role: ModelRole.planner));
      _publish(s, 4, _usage('d', null, model: _other, limit: 250000));
      expect(s.contextMeter(model: _other).compact, '— / 250K');
      expect(s.contextMeter(model: _model).used, 100000);
      expect(s.contextMeter(model: _model).previous, isTrue);
      expect(s.contextMeter(model: _model, role: ModelRole.planner).used, 32);
      expect(
        s.contextMeter(model: _model, role: ModelRole.summarizer).used,
        20,
      );
      const elsewhere = ModelRef(providerId: 'two', modelId: 'small');
      expect(s.contextMeter(model: elsewhere).used, isNull);
      expect(
        s
            .contextMeter(model: _model, configuredLimit: 200, useCli: true)
            .compact,
        '— / —',
      );
      final other = _controller(id: 'second');
      _sync(other, [_turn(1)]);
      expect(other.contextMeter(model: _model).used, isNull);
      _publish(s, 5, _usage('a', 100001, limit: 1000000));
      expect(s.contextMeter(model: _model).used, 100001);
      expect(s.contextMeter(model: _model).previous, isFalse);
      expect(s.head!.usage.length, 4);
    },
  );

  test(
    'head changes, earlier deltas, disconnect, catch-up and empty history',
    () {
      final s = _controller();
      ContextMeter meter() => s.contextMeter(model: _model);
      _sync(s, [_turn(1)]);
      _publish(s, 1, _usage('first', 600, limit: 2000));
      _sync(s, [_turn(2), _turn(1, state: AskState.answered)]);
      expect(meter().used, 600);
      expect(meter().previous, isTrue);
      _publish(s, 2, _usage('second', null, limit: 3000), turn: 2);
      expect(meter().exact, '600 / 3000');
      _publish(s, 3, _usage('second', 120, limit: 3000), turn: 2);
      _publish(s, 4, _usage('old', 900), turn: 1);
      expect(meter().used, 120);
      expect(meter().previous, isFalse);
      s.disconnected();
      expect(meter().previous, isTrue);
      s.synchronize(HistoryPage(sessionId: 'meter', turns: [_turn(2)]));
      expect(meter().previous, isTrue);
      s.setCaughtUp(true);
      expect(meter().previous, isFalse);
      _publish(s, 5, _usage('third', null), turn: 2);
      expect(meter().used, 120);
      _sync(s, []);
      expect(meter().compact, '— / —');
      _sync(s, [_turn(3)]);
      expect(meter().used, isNull);
    },
  );

  test(
    'cold restore reads one bounded page, never charges prior turns',
    () async {
      var calls = 0;
      final s = _controller(
        after: 12,
        command: (cmd) async {
          calls++;
          expect((cmd as DesktopCommandReadUsage).limit, 12);
          return DesktopReplyUsagePage(
            sessionId: 'meter',
            records: [
              UsageEntry(
                sequence: WireU64('13'),
                turnNo: 4,
                usage: _usage('future', 99),
              ),
              UsageEntry(
                sequence: WireU64('12'),
                turnNo: 4,
                usage: _usage('start', null),
              ),
              UsageEntry(
                sequence: WireU64('11'),
                turnNo: 3,
                usage: _usage('recent', 85, limit: 100),
              ),
              UsageEntry(
                sequence: WireU64('9'),
                turnNo: 2,
                usage: _usage('old', 44),
              ),
            ],
          );
        },
      );
      _sync(s, [_turn(4)]);
      await Future<void>.delayed(Duration.zero);
      _sync(s, [_turn(4)]);
      final meter = s.contextMeter(model: _model);
      expect(calls, 1);
      expect(meter.exact, '85 / 100');
      expect(meter.previous, isTrue);
      expect(s.head!.summary, isNull);
    },
  );

  test('a replaced head invalidates a pending history read', () async {
    final pending = Completer<DesktopReply>();
    final s = _controller(after: 8, command: (_) => pending.future);
    _sync(s, [_turn(2)]);
    _sync(s, []);
    _sync(s, [_turn(3)]);
    pending.complete(
      DesktopReplyUsagePage(
        sessionId: 'meter',
        records: [
          UsageEntry(
            sequence: WireU64('8'),
            turnNo: 2,
            usage: _usage('old', 77),
          ),
        ],
      ),
    );
    await Future<void>.delayed(Duration.zero);
    expect(s.contextMeter(model: _model).used, isNull);
  });

  test('a replay gap retries interrupted recovery and retains a capacity-only record', () async {
    final stale = Completer<DesktopReply>();
    var calls = 0;
    final s = _controller(
      after: 8,
      command: (_) async {
        if (++calls == 1) return stale.future;
        return DesktopReplyUsagePage(
          sessionId: 'meter',
          records: [
            UsageEntry(
              sequence: WireU64('8'),
              turnNo: 2,
              usage: _usage('open', null, limit: 250000),
            ),
          ],
        );
      },
    );
    _sync(s, [_turn(2)]);
    s.setCaughtUp(false);
    s.setCaughtUp(true);
    stale.complete(
      const DesktopReplyUsagePage(sessionId: 'meter', records: []),
    );
    await Future<void>.delayed(Duration.zero);
    expect(calls, 2);
    expect(s.contextMeter(model: _model).compact, '— / 250K');
    expect(s.contextMeter(model: _model).waterline, '不可用');
  });

  test(
    'history replies cannot replace live readings or cross connections',
    () async {
      final pending = Completer<DesktopReply>();
      final s = _controller(after: 10, command: (_) => pending.future);
      _sync(s, [_turn(3)]);
      _publish(s, 11, _usage('now', 42), turn: 3);
      pending.complete(
        DesktopReplyUsagePage(
          sessionId: 'meter',
          records: [
            UsageEntry(
              sequence: WireU64('10'),
              turnNo: 3,
              usage: _usage('older', 20),
            ),
          ],
        ),
      );
      await Future<void>.delayed(Duration.zero);
      _publish(s, 12, _usage('next', null), turn: 3);
      expect(s.contextMeter(model: _model).used, 42);

      final stale = Completer<DesktopReply>();
      final other = _controller(after: 10, command: (_) => stale.future);
      _sync(other, [_turn(3)]);
      other.disconnected();
      stale.complete(
        DesktopReplyUsagePage(
          sessionId: 'meter',
          records: [
            UsageEntry(
              sequence: WireU64('9'),
              turnNo: 2,
              usage: _usage('old', 30),
            ),
          ],
        ),
      );
      await Future<void>.delayed(Duration.zero);
      expect(other.contextMeter(model: _model).used, isNull);
    },
  );

  test(
    'live planner readings avoid ledger reads at catch-up and reconnect',
    () async {
      var calls = 0;
      final s = _controller(
        command: (_) async {
          calls++;
          return const DesktopReplyUsagePage(sessionId: 'meter', records: []);
        },
      );
      s.synchronize(HistoryPage(sessionId: 'meter', turns: [_turn(2)]));
      _publish(
        s,
        1,
        _usage('a', 80, limit: 100, role: ModelRole.planner),
        turn: 2,
      );
      s.setCaughtUp(true);
      s.disconnected();
      _sync(s, [_turn(2)]);
      _publish(s, 2, _usage('b', null, role: ModelRole.planner), turn: 2);
      s.setCaughtUp(false);
      s.setCaughtUp(true);
      await Future<void>.delayed(Duration.zero);
      expect(calls, 0);
      expect(s.contextMeter(model: _model, role: ModelRole.planner).used, 80);
    },
  );

  test('out-of-order ledger rows cannot replace a live reading', () async {
    final history = Completer<DesktopReply>();
    final s = _controller(after: 9, command: (_) => history.future);
    _sync(s, [_turn(2)]);
    _publish(s, 10, _usage('current', 123), turn: 2);
    history.complete(
      DesktopReplyUsagePage(
        sessionId: 'meter',
        records: [
          UsageEntry(
            sequence: WireU64('8'),
            turnNo: 1,
            usage: _usage('old', 20),
          ),
          UsageEntry(
            sequence: WireU64('9'),
            turnNo: 1,
            usage: _usage('later', 30),
          ),
        ],
      ),
    );
    await Future<void>.delayed(Duration.zero);
    expect(s.contextHistoryUnavailable, isTrue);
    expect(s.contextMeter(model: _model).used, 123);
    expect(s.head!.usage.length, 1);
  });

  test(
    'a child cannot displace a reserved planner window during history recovery',
    () async {
      final history = Completer<DesktopReply>();
      final s = _controller(after: 8, command: (_) => history.future);
      _sync(s, [_turn(2)]);
      const planner = ModelRole.planner;
      _publish(
        s,
        9,
        _usage('plan', null, role: planner, limit: 250000),
        turn: 2,
      );
      _publish(s, 10, _usage('child', 120, limit: 8000), turn: 2);
      history.complete(
        DesktopReplyUsagePage(
          sessionId: 'meter',
          records: [
            UsageEntry(
              sequence: WireU64('8'),
              turnNo: 1,
              usage: _usage('prior', 100000, limit: 500000, role: planner),
            ),
          ],
        ),
      );
      await Future<void>.delayed(Duration.zero);
      final meter = s.contextMeter(
        model: _model,
        role: planner,
        configuredLimit: 1000000,
      );
      expect(meter.exact, '100000 / 250000');
      expect(meter.previous, isTrue);
      expect(meter.waterline, '40%');
    },
  );

  testWidgets(
    'open planner meter follows the new head despite replay and late history',
    (tester) async {
      final history = Completer<DesktopReply>();
      final s = _controller(after: 9, command: (_) => history.future);
      _sync(s, [_turn(2)]);
      const planner = ModelRole.planner;
      _publish(s, 10, _usage('a', 100000, role: planner), turn: 2);
      await tester.pumpWidget(
        _app(
          FlintUsageButton(
            session: s,
            model: _model,
            role: planner,
            configuredLimit: 1000000,
          ),
        ),
      );
      await tester.tap(find.byTooltip('本轮用量与费用'));
      await tester.pumpAndSettle();
      expect(find.text('100000 / 1000000'), findsOneWidget);
      _sync(s, [_turn(3), _turn(2, state: AskState.answered)]);
      await tester.pump();
      expect(find.text('上次实测 · 配置上限'), findsOneWidget);
      expect(find.text('100K / 1M'), findsOneWidget);
      _publish(s, 11, _usage('b', null, limit: 250000, role: planner), turn: 3);
      await tester.pump();
      expect(find.text('100000 / 250000'), findsOneWidget);
      expect(find.text('40%'), findsOneWidget);
      final measured = _usage(
        'b',
        125000,
        limit: 250000,
        role: planner,
        cost: '0.04',
      );
      _publish(s, 12, measured, turn: 3);
      await tester.pump();
      expect(find.text('125K / 250K'), findsOneWidget);
      expect(find.text('50%'), findsOneWidget);
      final revision = s.meterRevision.value;
      _publish(s, 12, measured, turn: 3);
      _publish(s, 11, _usage('b', null, role: planner), turn: 3);
      expect(s.meterRevision.value, revision);
      history.complete(
        DesktopReplyUsagePage(
          sessionId: 'meter',
          records: [
            UsageEntry(
              sequence: WireU64('9'),
              turnNo: 2,
              usage: _usage('prior', 7, role: planner),
            ),
          ],
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('125000 / 250000'), findsOneWidget);
      expect(find.text('实测 USD 0.04'), findsOneWidget);
      expect(find.text('上次'), findsNothing);
      _publish(s, 13, _usage('child', 9000, limit: 10000), turn: 3);
      await tester.pump();
      expect(find.text('上次'), findsOneWidget);
      expect(find.text('125000 / 250000'), findsOneWidget);
      expect(find.text('50%'), findsOneWidget);
      _publish(s, 14, _usage('c', 0, limit: 250000, role: planner), turn: 3);
      await tester.pump();
      expect(find.text('0 / 250K'), findsOneWidget);
      expect(find.text('0%'), findsOneWidget);
      expect(find.text('上次'), findsNothing);
    },
  );

  testWidgets('an empty draft without a model has no empty meter', (
    tester,
  ) async {
    await tester.pumpWidget(_app(const FlintUsageButton(session: null)));
    expect(find.text('— / —'), findsNothing);
    expect(find.byTooltip('本轮用量与费用'), findsNothing);
  });

  for (final brightness in Brightness.values) {
    testWidgets(
      'meter separates equal surfaces and shows an empty track in $brightness',
      (tester) async {
        final s = _controller();
        _sync(s, [_turn(1)]);
        final p = brightness == Brightness.dark
            ? FlintPalette.dark
            : FlintPalette.light;
        await tester.pumpWidget(
          _app(
            ColoredBox(
              color: p.popover,
              child: FlintUsageButton(session: s),
            ),
            brightness: brightness,
          ),
        );
        expect(find.text('上下文'), findsOneWidget);
        expect(find.text('— / —'), findsNothing);
        await tester.tap(find.byTooltip('本轮用量与费用'));
        await tester.pumpAndSettle();
        final popup = tester.widget<DecoratedBox>(
          find.byKey(const ValueKey('context-popover')),
        );
        final decoration = popup.decoration as BoxDecoration;
        expect(decoration.color, p.popover);
        expect(decoration.boxShadow, isNull);
        expect(decoration.border, p.hairline);
        expect(decoration.border!.top.width, 1);
        final ring = find.byKey(const ValueKey('context-ring'));
        final track = find.byKey(const ValueKey('context-track'));
        final fill = find.byKey(const ValueKey('context-progress'));
        final gray = tester.widget<Container>(track).color!;
        expect(gray, Color.lerp(p.active, p.muted, 0.16));
        final surface = p.popover.computeLuminance();
        final contrast = (gray.computeLuminance() - surface).abs();
        expect(contrast, greaterThan(0));
        expect(
          contrast,
          lessThan((p.muted.computeLuminance() - surface).abs()),
        );
        expect(ring, paints..circle(color: gray));
        expect(ring, isNot(paints..arc()));
        expect(fill, findsNothing);
        _publish(s, 1, _usage('unbounded', 12000));
        await tester.pump();
        expect(find.text('12K / —'), findsOneWidget);
        expect(fill, findsNothing);
        expect(ring, isNot(paints..arc()));
        _publish(s, 2, _usage('bounded', null, limit: 1000000));
        await tester.pump();
        expect(find.text('上次'), findsOneWidget);
        expect(find.text('12K / 1M'), findsOneWidget);
        _publish(s, 3, _usage('bounded', 250000, limit: 1000000));
        await tester.pump();
        final primary = Theme.of(tester.element(track)).colorScheme.primary;
        expect(
          ring,
          paints
            ..circle(color: gray)
            ..arc(color: primary),
        );
        expect(tester.widget<ColoredBox>(fill).color, primary);
        expect(
          tester.getSize(fill).width,
          closeTo(tester.getSize(track).width / 4, 0.01),
        );
        expect(find.text('250000 / 1000000'), findsOneWidget);
      },
    );
  }

  testWidgets('ring and progress use the theme through 80% and warn above it', (
    tester,
  ) async {
    final s = _controller();
    _sync(s, [_turn(1)]);
    const palette = FlintPalette.dark;
    final theme = buildFlintTheme(Brightness.dark);
    final primary = palette.elevated;
    await tester.pumpWidget(
      _app(
        Theme(
          data: theme.copyWith(
            colorScheme: theme.colorScheme.copyWith(primary: primary),
          ),
          child: FlintUsageButton(session: s, model: _model),
        ),
        brightness: Brightness.dark,
      ),
    );
    await tester.tap(find.byTooltip('本轮用量与费用'));
    await tester.pumpAndSettle();
    for (final (used, color) in [(80, primary), (81, palette.fg)]) {
      _publish(s, used, _usage('reading', used, limit: 100));
      await tester.pump();
      expect(find.text('$used%'), findsOneWidget);
      expect(
        find.textContaining('接近上下文上限'),
        used > 80 ? findsOneWidget : findsNothing,
      );
      expect(
        find.byKey(const ValueKey('context-ring')),
        paints
          ..circle(color: palette.muted)
          ..arc(color: color),
      );
      expect(
        tester
            .widget<ColoredBox>(find.byKey(const ValueKey('context-progress')))
            .color,
        color,
      );
    }
  });

  testWidgets(
    'open meter follows initialization, measured steps and completion',
    (tester) async {
      final s = _controller(
        command: (cmd) async {
          expect(cmd, isA<DesktopCommandTrimTools>());
          return const DesktopReplyTrimmed(count: 1);
        },
      );
      _sync(s, [_turn(1)]);
      await tester.pumpWidget(
        _app(
          FlintUsageButton(session: s, model: _model, configuredLimit: 250000),
        ),
      );
      expect(find.text('— / 250K'), findsOneWidget);
      await tester.tap(find.byTooltip('本轮用量与费用'));
      await tester.pumpAndSettle();
      expect(find.text('— / 250000'), findsOneWidget);
      expect(find.text('暂无记录 · 配置上限'), findsOneWidget);
      expect(find.text('供应商尚未报告上下文用量'), findsOneWidget);
      expect(find.text('0%'), findsNothing);
      _send(s, 1, const PayloadTaskStateChanged(state: TaskState.running));
      _publish(s, 2, _usage('first', null, limit: 1000000));
      await tester.pump();
      expect(find.text('— / 1M'), findsOneWidget);
      expect(find.text('— / 1000000'), findsOneWidget);
      expect(find.text('供应商尚未报告上下文用量'), findsOneWidget);
      _publish(
        s,
        3,
        _usage(
          'first',
          100001,
          limit: 1000000,
          input: 500,
          read: 100,
          cost: '0.1',
        ),
      );
      await tester.pump();
      expect(find.text('100K / 1M'), findsOneWidget);
      expect(find.text('100001 / 1000000'), findsOneWidget);
      expect(find.text('供应商尚未报告上下文用量'), findsNothing);
      expect(find.text('10%'), findsOneWidget);
      expect(find.text('20%'), findsOneWidget);
      expect(find.text('实测 USD 0.1'), findsOneWidget);
      _publish(s, 4, _usage('second', null, limit: 1000000));
      await tester.pump();
      expect(find.text('上次'), findsOneWidget);
      expect(find.text('上次实测'), findsOneWidget);
      expect(find.text('100K / 1M'), findsOneWidget);
      expect(find.text('部分费用未知'), findsOneWidget);
      _publish(
        s,
        5,
        _usage(
          'second',
          250000,
          limit: 1000000,
          input: 300,
          read: 180,
          cost: '0.02',
        ),
      );
      await tester.pump();
      expect(find.text('上次'), findsNothing);
      expect(find.text('250K / 1M'), findsOneWidget);
      expect(find.text('250000 / 1000000'), findsOneWidget);
      expect(find.text('25%'), findsOneWidget);
      expect(find.text('35%'), findsOneWidget);
      expect(find.text('实测 USD 0.12'), findsOneWidget);
      _send(
        s,
        6,
        PayloadBlobRef(
          callId: 'tool',
          blob: BlobRef(
            hash: 'blob',
            bytes: WireU64('1'),
            mediaType: 'text/plain',
            preview: InlineText(''),
          ),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('裁剪工具输出释放上下文'));
      await tester.pumpAndSettle();
      expect(find.text('已标记 1 项，后续请求将使用摘要'), findsOneWidget);
      _send(s, 7, const PayloadTaskStateChanged(state: TaskState.completed));
      await tester.pumpAndSettle();
      expect(find.text('裁剪工具输出释放上下文'), findsNothing);
      expect(find.text('250K / 1M'), findsOneWidget);
      expect(find.text('实测 USD 0.12'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(find.text('上下文水位'), findsNothing);
      expect(find.text('250K / 1M'), findsOneWidget);
    },
  );

  testWidgets(
    'narrow dark meter updates estimates, selection and CLI in place',
    (tester) async {
      final s = _controller();
      _sync(s, [_turn(1)]);
      _publish(
        s,
        1,
        _usage(
          'a',
          999949,
          limit: 4294967295,
          confidence: Confidence.estimated,
        ),
      );
      _publish(s, 2, _usage('b', null, limit: 4294967295));
      Widget view({ModelRef model = _model, bool cli = false}) => _app(
        SizedBox(
          width: 116,
          child: FlintUsageButton(
            session: s,
            model: model,
            useCli: cli,
            configuredLimit: 250000,
          ),
        ),
        brightness: Brightness.dark,
      );
      await tester.pumpWidget(view());
      expect(find.text('≈999.9K / 4.3B'), findsOneWidget);
      expect(find.text('上次'), findsOneWidget);
      await tester.tap(find.byTooltip('本轮用量与费用'));
      await tester.pumpAndSettle();
      expect(find.text('上次预估'), findsOneWidget);
      expect(find.text('999949 / 4294967295'), findsOneWidget);
      await tester.pumpWidget(view(model: _other));
      await tester.pumpAndSettle();
      expect(find.text('— / 250K'), findsOneWidget);
      expect(find.text('— / 250000'), findsOneWidget);
      expect(find.text('上次'), findsNothing);
      await tester.pumpWidget(view(cli: true));
      await tester.pumpAndSettle();
      expect(find.text('— / —'), findsNWidgets(2));
      expect(find.text('外部 CLI 未报告上下文'), findsOneWidget);
      expect(find.text('外部 CLI 未知'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'composer exposes draft capacity and keeps the selected role while running',
    (tester) async {
      const settings = DesktopSettings(
        providers: [
          ProviderConfig(
            id: 'one',
            name: 'One',
            format: ByokFormat.openAiCompatible,
            baseUrl: '',
            enabled: true,
          ),
        ],
        models: [
          ModelConfig(
            providerId: 'one',
            modelId: 'small',
            displayName: 'Small',
            multiplier: '1',
            enabled: true,
            contextLimit: 250000,
          ),
          ModelConfig(
            providerId: 'one',
            modelId: 'large',
            displayName: 'Long planner model name with a detailed description',
            multiplier: '1',
            enabled: true,
            contextLimit: 1000000,
          ),
        ],
        routing: RoleRouting(executor: _model, planner: _other),
        leftWidth: 240,
        rightWidth: 280,
      );
      final text = TextEditingController();
      final focus = FocusNode();
      addTearDown(text.dispose);
      addTearDown(focus.dispose);
      Widget view({SessionController? session, bool planner = false}) => _app(
        FlintComposer(
          controller: text,
          focusNode: focus,
          settings: settings,
          workspaces: const [],
          selectedWorkspace: null,
          branch: null,
          selectedModel: _model,
          useCli: false,
          orchestrating: planner,
          syncing: false,
          onResync: null,
          canUseCli: false,
          busy: session != null,
          sending: false,
          session: session,
          onSend: () {},
          onStop: () {},
          onSelectModel: (_) {},
          onSelectCli: () {},
          onToggleOrchestration: (_) {},
          onOpenSettings: () {},
        ),
      );
      await tester.pumpWidget(view());
      expect(find.text('— / 250K'), findsOneWidget);
      final s = _controller();
      _sync(s, [_turn(1)]);
      await tester.pumpWidget(view(session: s, planner: true));
      expect(find.text('— / 1M'), findsOneWidget);
      _publish(
        s,
        1,
        _usage('plan', 100000, model: _other, role: ModelRole.planner),
      );
      await tester.pump();
      expect(find.text('100K / 1M'), findsOneWidget);
      _publish(s, 2, _usage('child', 4000));
      await tester.pump();
      expect(find.text('上次'), findsOneWidget);
      expect(find.text('100K / 1M'), findsOneWidget);
      await tester.pumpWidget(view(session: s));
      expect(find.text('4K / 250K'), findsOneWidget);
      expect(find.text('上次'), findsNothing);
      await tester.binding.setSurfaceSize(const Size(320, 640));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      _publish(
        s,
        3,
        _usage('next', 999949, model: _other, role: ModelRole.planner),
      );
      _publish(
        s,
        4,
        _usage('waiting', null, model: _other, role: ModelRole.planner),
      );
      await tester.pumpWidget(view(session: s, planner: true));
      await tester.pumpAndSettle();
      expect(find.text('999.9K / 1M'), findsOneWidget);
      expect(find.text('上次'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await tester.tap(find.byTooltip('本轮用量与费用'));
      await tester.pumpAndSettle();
      expect(find.text('999949 / 1000000'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );
}
