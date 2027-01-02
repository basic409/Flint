import 'dart:async';
import 'dart:convert';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/context_menu.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/prompt_snippets.dart';
import 'package:flint/ui/search_palette.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/shortcuts_overlay.dart';
import 'package:flint/ui/sidebar.dart';
import 'package:flint/ui/status_bar.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

Finder _key(String name) => find.byKey(ValueKey(name));
Finder _within(Type parent, Finder child) =>
    find.descendant(of: find.byType(parent), matching: child);
FlintComposer _composer(WidgetTester tester) =>
    tester.widget<FlintComposer>(find.byType(FlintComposer));

Future<void> _tap(WidgetTester tester, Finder target) async {
  await tester.tap(target);
  await tester.pumpAndSettle();
  expect(tester.takeException(), isNull);
}

Future<void> _secondary(WidgetTester tester, Offset point) async {
  await tester.tapAt(
    point,
    buttons: kSecondaryMouseButton,
    kind: PointerDeviceKind.mouse,
  );
  await tester.pumpAndSettle();
}

Future<void> _keyPress(
  WidgetTester tester,
  LogicalKeyboardKey key, {
  bool ctrl = false,
}) async {
  if (ctrl) await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await tester.sendKeyEvent(key);
  if (ctrl) await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await tester.pumpAndSettle();
}

class _Snippets extends PromptSnippetStore {
  @override
  Future<PromptSnippets> load() async => PromptSnippets.defaults;
}

const _workspace = Workspace(
  workspaceId: 7,
  name: 'Flint',
  alias: '工作台',
  rootPath: 'project',
);
const _model = ModelRef(providerId: 'local', modelId: 'one');

class _Desktop {
  final commands = <DesktopCommand>[];
  String branch = 'feature/desktop';
  bool offline = false;
  bool ledgerUnavailable = false;
  Completer<DesktopReply>? pendingModel;

  Future<DesktopReply> command(DesktopCommand cmd) async {
    commands.add(cmd);
    if (offline) throw StateError('offline');
    if (cmd is DesktopCommandSessions) {
      return DesktopReplySessions(
        workspaces: const [_workspace],
        sessions: [
          for (final id in ['a', 'b'])
            ChatSession(
              sessionId: id,
              label: '会话 $id',
              workspaceId: 7,
              model: _model,
              after: WireU64('0'),
            ),
        ],
        settings: DesktopSettings(
          providers: const [
            ProviderConfig(
              id: 'local',
              name: '本地',
              enabled: true,
              format: ByokFormat.openAiCompatible,
              baseUrl: '',
            ),
          ],
          models: [
            for (final id in ['one', 'two'])
              ModelConfig(
                providerId: 'local',
                modelId: id,
                displayName: id,
                enabled: true,
                contextLimit: 64000,
                multiplier: '1',
              ),
          ],
          routing: const RoleRouting(executor: _model),
          leftWidth: 244,
          rightWidth: 344,
        ),
      );
    }
    if (cmd is DesktopCommandWorkspaceStatus) {
      return DesktopReplyWorkspaceStatus(branch: branch);
    }
    if (cmd is DesktopCommandSelectModel && pendingModel != null) {
      return pendingModel!.future;
    }
    if (cmd is DesktopCommandReadUsageTotals) {
      if (ledgerUnavailable) throw StateError('no ledger');
      final costs = UsageAmounts(
        unknownRequests: WireU64('0'),
        subtotals: [
          UsageAmount(
            currency: 'USD',
            amount: '0.037',
            confidence: Confidence.reported,
            requestCount: WireU64('2'),
          ),
        ],
      );
      return DesktopReplyUsageTotals(
        sessionId: cmd.sessionId,
        totals: SessionUsageTotals(
          requestCount: WireU64('2'),
          original: costs,
          display: costs,
        ),
      );
    }
    if (cmd is DesktopCommandExportSession) {
      return DesktopReplyExported(
        through: 1,
        content: jsonEncode({
          'session_id': cmd.sessionId,
          'title': '会话',
          'turns': [
            {'turn_no': 1, 'user': '问题', 'assistant': '回答'},
          ],
        }),
      );
    }
    return const DesktopReplyAccepted();
  }

  Future<void> mount(
    WidgetTester tester, {
    Brightness brightness = Brightness.light,
  }) async {
    await tester.binding.setSurfaceSize(const Size(1360, 820));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await tester.pumpWidget(
      MaterialApp(
        theme: buildFlintTheme(brightness),
        home: FlintShell(
          dark: brightness == Brightness.dark,
          onToggleTheme: () {},
          snippetStore: _Snippets(),
          command: command,
          feedFactory: (meta) {
            final feed = SessionFeed(
              '',
              SessionCursor(sessionId: meta.sessionId),
            );
            unawaited(feed.close());
            return feed;
          },
        ),
      ),
    );
    await tester.pumpAndSettle();
  }

  Future<void> select(WidgetTester tester, String id) =>
      _tap(tester, _within(FlintSidebar, find.text('会话 $id')));
}

void _checkSurface(WidgetTester tester, Finder surface) {
  for (final box in tester.widgetList<DecoratedBox>(
    find.descendant(of: surface, matching: find.byType(DecoratedBox)),
  )) {
    if (box.decoration case final BoxDecoration d) {
      expect(d.border, isNull);
      expect(d.boxShadow, isNull);
      expect(d.gradient, isNull);
    }
  }
  for (final region in tester.widgetList<MouseRegion>(
    find.descendant(of: surface, matching: find.byType(MouseRegion)),
  )) {
    expect(
      region.cursor,
      isIn([
        SystemMouseCursors.basic,
        SystemMouseCursors.click,
        SystemMouseCursors.resizeColumn,
        MouseCursor.defer,
      ]),
    );
  }
}

void main() {
  test('neutral planes, control metrics and bounded desktop timings', () {
    for (final p in [FlintPalette.light, FlintPalette.dark]) {
      final planes = [p.bg, p.sidebar, p.surface, p.elevated];
      for (final color in [
        ...planes,
        p.popover,
        p.hover,
        p.active,
        p.pressed,
        p.popoverHover,
        p.popoverActive,
        p.fg,
        p.muted,
        p.dangerFg,
      ]) {
        expect(color.r, color.g);
        expect(color.g, color.b);
        expect(color.a, 1);
      }
      final direction = (p.sidebar.r - p.bg.r).sign;
      for (final group in [
        planes,
        [p.elevated, p.hover, p.active, p.pressed],
      ]) {
        for (var i = 1; i < group.length; i++) {
          expect(
            direction * (group[i].r - group[i - 1].r) * 255,
            greaterThanOrEqualTo(11),
          );
        }
      }
      expect((p.popover.r - p.bg.r).abs() * 255, greaterThan(12));
    }
    expect(FlintText.body.fontSize, 14);
    expect(FlintText.body.height, 1.58);
    expect(FlintText.code.fontSize, inInclusiveRange(12.5, 13));
    expect(FlintButtonSize.values.map((s) => s.height), [36, 32, 28]);
    expect(FlintButtonSize.radius, lessThanOrEqualTo(6));
    for (final size in FlintButtonSize.values) {
      expect(size.fontSize, inInclusiveRange(12.5, 13));
    }
    for (final duration in [
      FlintMotion.fast,
      FlintMotion.normal,
      FlintMotion.menuOpen,
      FlintMotion.menuClose,
      FlintMotion.overlayOpen,
      FlintMotion.overlayClose,
      FlintMotion.checkDraw,
    ]) {
      expect(duration.inMilliseconds, inInclusiveRange(0, 55));
    }
  });

  for (final brightness in Brightness.values) {
    final theme = buildFlintTheme(brightness);
    final p = theme.extension<FlintPalette>()!;

    testWidgets(
      'press changes the fill in one frame without moving glyphs $brightness',
      (tester) async {
        var clicks = 0;
        await tester.pumpWidget(
          MaterialApp(
            theme: theme,
            home: Scaffold(
              body: Column(
                children: [
                  for (final size in FlintButtonSize.values)
                    FlintButton(
                      size: size,
                      icon: FlintGlyph.plus,
                      label: size.name,
                      onPressed: () => clicks++,
                    ),
                  const FlintButton(label: '停用', onPressed: null),
                ],
              ),
            ),
          ),
        );
        final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
        await mouse.addPointer();
        addTearDown(mouse.removePointer);
        for (final size in FlintButtonSize.values) {
          final button = find.widgetWithText(FlintButton, size.name);
          final fill = find.descendant(
            of: button,
            matching: find.byType(Material),
          );
          final text = find.text(size.name);
          final rect = tester.getRect(text);
          final bounds = tester.getRect(button);
          expect(bounds.height, size.height);
          final point = bounds.centerLeft + const Offset(2, 0);
          await mouse.moveTo(point);
          await tester.pump();
          expect(tester.widget<Material>(fill).color, p.hover);
          await mouse.down(point);
          await tester.pump();
          expect(tester.widget<Material>(fill).color, p.pressed);
          await tester.pump(const Duration(milliseconds: 24));
          expect(tester.getRect(button), bounds);
          expect(tester.getRect(text), rect);
          expect(
            find.descendant(of: button, matching: find.byType(Transform)),
            findsNothing,
          );
          await mouse.up();
          await tester.pump();
          expect(tester.widget<Material>(fill).color, p.hover);
          _checkSurface(tester, button);
        }
        await _tap(tester, find.text('停用'));
        expect(clicks, 3);
        _checkSurface(tester, find.widgetWithText(FlintButton, '停用'));
      },
    );

    testWidgets(
      'right click menu stays inside edges, skips disabled rows and restores focus $brightness',
      (tester) async {
        final selected = <String>[];
        final focus = FocusNode();
        addTearDown(focus.dispose);
        await tester.binding.setSurfaceSize(const Size(400, 260));
        addTearDown(() => tester.binding.setSurfaceSize(null));
        await tester.pumpWidget(
          MaterialApp(
            theme: theme,
            home: Scaffold(
              body: FlintContextMenu(
                items: [
                  FlintContextMenuItem(
                    label: '打开',
                    shortcut: 'Ctrl+O',
                    onSelected: () => selected.add('open'),
                  ),
                  const FlintContextMenuItem(label: '停用', onSelected: null),
                  FlintContextMenuItem(
                    label: '移除',
                    startsGroup: true,
                    danger: true,
                    shortcut: 'Del',
                    onSelected: () => selected.add('remove'),
                  ),
                ],
                child: SizedBox.expand(
                  child: Focus(
                    focusNode: focus,
                    autofocus: true,
                    child: const SizedBox.expand(),
                  ),
                ),
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
        final menu = _key('flint-context-menu');
        await _secondary(tester, const Offset(398, 258));
        final bounds = tester.getRect(menu);
        expect(bounds.right, lessThan(400));
        expect(bounds.bottom, lessThan(260));
        expect(tester.widget<Material>(menu).color, p.popover);
        expect(tester.widget<Material>(menu).elevation, 0);
        expect(tester.widget<Text>(find.text('移除')).style!.color, p.dangerFg);
        expect(
          tester.getTopRight(find.text('Ctrl+O')).dx,
          tester.getTopRight(find.text('Del')).dx,
        );
        _checkSurface(tester, menu);
        await _tap(tester, find.text('停用'));
        expect(menu, findsOneWidget);
        await _keyPress(tester, LogicalKeyboardKey.arrowDown);
        await _keyPress(tester, LogicalKeyboardKey.arrowDown);
        await _keyPress(tester, LogicalKeyboardKey.enter);
        expect(selected, ['remove']);
        expect(menu, findsNothing);
        expect(focus.hasFocus, isTrue);
        await _keyPress(tester, LogicalKeyboardKey.contextMenu);
        expect(menu, findsOneWidget);
        await _keyPress(tester, LogicalKeyboardKey.arrowUp);
        await _keyPress(tester, LogicalKeyboardKey.escape);
        expect(menu, findsNothing);
        expect(selected, ['remove']);
        await _secondary(tester, const Offset(2, 2));
        await _tap(tester, find.text('打开'));
        expect(selected, ['remove', 'open']);
      },
    );

    testWidgets(
      'status stays anchored and switches only unlocked modes $brightness',
      (tester) async {
        final desktop = _Desktop();
        await desktop.mount(tester, brightness: brightness);
        final bar = find.byType(FlintStatusBar);
        expect(tester.getRect(bar), const Rect.fromLTWH(0, 794, 1360, 26));
        expect(
          tester
              .widget<Material>(_within(FlintStatusBar, find.byType(Material)))
              .color,
          p.sidebar,
        );
        _checkSurface(tester, bar);
        for (final label in [
          'Daemon 在线',
          '工作台  /  feature/desktop',
          'Ctrl+K',
          'Ctrl+/',
          '执行 · 受控审批',
        ]) {
          expect(_within(FlintStatusBar, find.text(label)), findsOneWidget);
        }
        await _tap(tester, _key('status-mode'));
        expect(
          tester.getBottomLeft(_key('flint-context-menu')).dy,
          lessThanOrEqualTo(tester.getTopLeft(bar).dy),
        );
        await _tap(tester, find.textContaining('自主执行 ·'));
        expect(_composer(tester).approvalMode, AgentMode.fullAuto);
        expect(desktop.commands.whereType<DesktopCommandSelectMode>(), isEmpty);
        await desktop.select(tester, 'a');
        await _tap(tester, _key('status-mode'));
        await _tap(tester, find.textContaining('自主执行 ·'));
        final change = desktop.commands
            .whereType<DesktopCommandSelectMode>()
            .single;
        expect((change.sessionId, change.mode), ('a', AgentMode.fullAuto));
        expect(_composer(tester).approvalMode, AgentMode.fullAuto);
        await tester.binding.setSurfaceSize(const Size(960, 680));
        await tester.pumpAndSettle();
        expect(tester.getRect(bar), const Rect.fromLTWH(0, 654, 960, 26));
      },
    );
  }
  testWidgets(
    'keyboard navigation scrolls short menus and closes on outside clicks',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(230, 128));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      int? selected;
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.dark),
          home: Scaffold(
            body: FlintContextMenu(
              items: [
                for (var i = 0; i < 12; i++)
                  FlintContextMenuItem(
                    label: '选项 $i',
                    onSelected: () => selected = i,
                  ),
              ],
              child: const SizedBox.expand(),
            ),
          ),
        ),
      );
      await _secondary(tester, const Offset(228, 126));
      final menu = _key('flint-context-menu');
      expect(tester.getRect(menu).left, greaterThanOrEqualTo(0));
      expect(tester.getRect(menu).top, greaterThanOrEqualTo(0));
      await _keyPress(tester, LogicalKeyboardKey.arrowUp);
      expect(find.text('选项 11').hitTestable(), findsOneWidget);
      await _keyPress(tester, LogicalKeyboardKey.enter);
      expect(selected, 11);
      await _secondary(tester, const Offset(5, 5));
      await tester.tapAt(const Offset(1, 1));
      await tester.pumpAndSettle();
      expect(menu, findsNothing);
      expect(selected, 11);
    },
  );

  testWidgets(
    'menu and presence settle in 55 ms, reduced motion is immediate',
    (tester) async {
      for (final reduced in [false, true]) {
        var visible = false;
        await tester.pumpWidget(
          MaterialApp(
            key: ValueKey(reduced),
            theme: buildFlintTheme(Brightness.light),
            builder: (context, child) => MediaQuery(
              data: MediaQuery.of(context).copyWith(disableAnimations: reduced),
              child: child!,
            ),
            home: Scaffold(
              body: StatefulBuilder(
                builder: (context, update) => Column(
                  children: [
                    FlintPopoverMenu(
                      label: '选择',
                      options: const ['切换'],
                      onSelected: (_) => update(() => visible = true),
                    ),
                    FlintPresence(visible: visible, child: const Text('已切换')),
                  ],
                ),
              ),
            ),
          ),
        );
        Future<void> advance() async {
          await tester.pump();
          if (!reduced) await tester.pump(const Duration(milliseconds: 55));
          await tester.pump();
        }

        await tester.tap(find.text('选择'));
        await advance();
        expect(find.text('切换').hitTestable(), findsOneWidget);
        await tester.tap(find.text('切换'));
        await advance();
        expect(find.text('切换'), findsNothing);
        expect(find.text('已切换'), findsOneWidget);
        final fade = tester.widget<FadeTransition>(
          _within(FlintPresence, find.byType(FadeTransition)),
        );
        expect(fade.opacity.value, 1);
      }
    },
  );

  testWidgets(
    'session ledger and context follow the active session without leaking older samples',
    (tester) async {
      final desktop = _Desktop();
      await desktop.mount(tester);
      await desktop.select(tester, 'a');
      final session = _composer(tester).session!;
      session.synchronize(
        const HistoryPage(
          sessionId: 'a',
          turns: [
            HistoryTurn(
              number: 1,
              taskId: 'task',
              turnId: 'turn',
              userText: '问题',
              assistantText: '',
              askState: AskState.streaming,
              artifacts: [],
            ),
          ],
        ),
      );
      session.setCaughtUp(true);
      session.accept(
        EventDelta(
          eventId: '1',
          sessionId: 'a',
          taskId: 'task',
          turnId: 'turn',
          sequence: WireU64('1'),
          timestamp: WireU64('1'),
          payload: const PayloadUsageUpdated(
            usage: Usage(
              requestId: 'req',
              provider: 'local',
              model: 'one',
              role: ModelRole.executor,
              confidence: Confidence.reported,
              contextUsed: 16000,
              contextLimit: 64000,
            ),
          ),
        ),
      );
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 90));
      Finder reading(String text) =>
          _within(FlintStatusBar, find.textContaining(text));
      expect(reading('25%'), findsOneWidget);
      expect(reading('USD 0.037'), findsOneWidget);
      expect(tester.widget<InkWell>(_key('status-mode')).onTap, isNull);
      final reads = desktop.commands.whereType<DesktopCommandReadUsageTotals>();
      final before = reads.length;
      session.meterRevision.value++;
      await tester.pump();
      expect(reads.length, before);
      desktop.ledgerUnavailable = true;
      session.setCaughtUp(false);
      session.setCaughtUp(true);
      await tester.pump();
      await tester.pump();
      expect(reading('USD 0.037'), findsNothing);
      expect(tester.takeException(), isNull);
      await tester.tap(_within(FlintSidebar, find.text('会话 b')));
      await tester.pump();
      expect(reading('25%'), findsNothing);
      expect(reading('USD 0.037'), findsNothing);
      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  testWidgets('offline startup has an explicit neutral daemon state', (
    tester,
  ) async {
    await (_Desktop()..offline = true).mount(tester);
    expect(_within(FlintStatusBar, find.text('Daemon 离线')), findsOneWidget);
    expect(tester.widget<InkWell>(_key('status-mode')).onTap, isNull);
  });

  testWidgets(
    'header actions use the current workspace and preserve title editing',
    (tester) async {
      final desktop = _Desktop();
      await desktop.mount(tester);
      await desktop.select(tester, 'a');
      final header = _key('top-bar-menu');
      Future<void> menuOn(String label) => _secondary(
        tester,
        tester.getCenter(
          find.descendant(of: header, matching: find.text(label)),
        ),
      );
      desktop.branch = 'release';
      await menuOn('工作台');
      await _tap(tester, find.text('刷新工作区分支'));
      expect(
        _within(FlintStatusBar, find.textContaining('release')),
        findsOneWidget,
      );
      await menuOn('会话 a');
      await _tap(tester, find.text('重命名会话'));
      final editor = _key('top-title-editor');
      expect(tester.widget<TextField>(editor).focusNode!.hasFocus, isTrue);
      _composer(tester).onSelectModel(_model);
      await tester.pumpAndSettle();
      expect(tester.widget<TextField>(editor).focusNode!.hasFocus, isTrue);
      await _keyPress(tester, LogicalKeyboardKey.escape);
      await menuOn('会话 a');
      await _tap(tester, find.text('导出会话'));
      await _tap(tester, find.byTooltip('关闭导出窗口'));
      expect(_composer(tester).focusNode.hasFocus, isTrue);
    },
  );

  testWidgets(
    'switches, model menu and closing overlays return focus to the draft',
    (tester) async {
      final desktop = _Desktop();
      await desktop.mount(tester);
      void expectDraft() =>
          expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
      await desktop.select(tester, 'a');
      expectDraft();
      await _keyPress(tester, LogicalKeyboardKey.digit2, ctrl: true);
      expect(_composer(tester).session!.feed.cursor.sessionId, 'b');
      expectDraft();
      await _keyPress(tester, LogicalKeyboardKey.keyN, ctrl: true);
      expect(_composer(tester).session, isNull);
      expectDraft();
      await _tap(tester, _key('composer-model'));
      await _tap(tester, find.text('本地 · two'));
      expect(_composer(tester).selectedModel?.modelId, 'two');
      expectDraft();
      for (final (key, overlay) in [
        ('top-settings-toggle', FlintSettings),
        ('status-search', FlintSearchPalette),
        ('status-shortcuts', FlintShortcutsOverlay),
      ]) {
        await _tap(tester, _key(key));
        expect(find.byType(overlay), findsOneWidget);
        await _keyPress(tester, LogicalKeyboardKey.escape);
        expect(find.byType(overlay), findsNothing);
        expectDraft();
      }
    },
  );

  testWidgets('a mode selection cannot cross sessions while its menu is open', (
    tester,
  ) async {
    final desktop = _Desktop();
    await desktop.mount(tester);
    await desktop.select(tester, 'a');
    await _tap(tester, _key('status-mode'));
    final sidebar = tester.widget<FlintSidebar>(find.byType(FlintSidebar));
    sidebar.onSelectSession(sidebar.sessions.last);
    await tester.pumpAndSettle();
    await _tap(tester, find.textContaining('自主执行 ·'));
    expect(desktop.commands.whereType<DesktopCommandSelectMode>(), isEmpty);
    expect(_composer(tester).session!.feed.cursor.sessionId, 'b');
    expect(_composer(tester).approvalMode, AgentMode.sandboxAuto);
  });

  testWidgets('session shortcuts leave an active sidebar editor alone', (
    tester,
  ) async {
    final desktop = _Desktop();
    await desktop.mount(tester);
    final sidebar = tester.widget<FlintSidebar>(find.byType(FlintSidebar));
    sidebar.searchFocus.requestFocus();
    await tester.pumpAndSettle();
    expect(sidebar.searchFocus.hasPrimaryFocus, isTrue);
    await _keyPress(tester, LogicalKeyboardKey.digit1, ctrl: true);
    expect(_composer(tester).session!.feed.cursor.sessionId, 'a');
    expect(sidebar.searchFocus.hasPrimaryFocus, isTrue);
  });

  testWidgets('an explicitly focused field wins over a late model reply', (
    tester,
  ) async {
    final desktop = _Desktop();
    await desktop.mount(tester);
    await desktop.select(tester, 'a');
    desktop.pendingModel = Completer<DesktopReply>();
    _composer(tester)
        .onSelectModel(const ModelRef(providerId: 'local', modelId: 'two'));
    await tester.pump();
    expect(tester.widget<InkWell>(_key('status-mode')).onTap, isNull);
    final field = tester
        .widget<FlintSidebar>(find.byType(FlintSidebar))
        .searchFocus;
    field.requestFocus();
    await tester.pump();
    desktop.pendingModel!.complete(const DesktopReplyAccepted());
    await tester.pumpAndSettle();
    expect(field.hasPrimaryFocus, isTrue);
    expect(_composer(tester).selectedModel?.modelId, 'two');
  });

  testWidgets(
    'a compressed pane tracks deltas without losing the opposite preference',
    (tester) async {
      final desktop = _Desktop();
      await desktop.mount(tester);
      await _tap(tester, _key('inspector-toggle'));
      await tester.binding.setSurfaceSize(const Size(1024, 760));
      await tester.pumpAndSettle();
      final writes = desktop.commands.whereType<DesktopCommandSetWidths>();
      expect(writes, isEmpty);
      final handle = _key('resize-left');
      final before = tester.getCenter(handle);
      final composer = _composer(tester);
      final drag = await tester.startGesture(
        before,
        kind: PointerDeviceKind.mouse,
      );
      await drag.moveBy(const Offset(12, 0));
      await tester.pump();
      expect(tester.getCenter(handle).dx, before.dx + 12);
      expect(_composer(tester), same(composer));
      await drag.up();
      await tester.pump();
      expect(writes.single.rightWidth, 344);
      await tester.binding.setSurfaceSize(const Size(1360, 820));
      await tester.pumpAndSettle();
      expect(tester.getCenter(_key('resize-right')).dx, 1360 - 344 - 4);
      expect(writes, hasLength(1));
    },
  );

  testWidgets(
    'both gutters track the first pixel and persist drag and double click once',
    (tester) async {
      final desktop = _Desktop();
      await desktop.mount(tester);
      await _tap(tester, _key('inspector-toggle'));
      final writes = desktop.commands.whereType<DesktopCommandSetWidths>();
      for (final side in ['left', 'right']) {
        final handle = _key('resize-$side');
        final region = tester.widget<MouseRegion>(
          find.descendant(of: handle, matching: find.byType(MouseRegion)),
        );
        expect(region.cursor, SystemMouseCursors.resizeColumn);
        expect(tester.getSize(handle).width, greaterThanOrEqualTo(8));
        final before = tester.getCenter(handle);
        final count = writes.length;
        final mouse = await tester.startGesture(
          before,
          kind: PointerDeviceKind.mouse,
        );
        await mouse.moveBy(const Offset(1, 0));
        await tester.pump();
        expect(tester.getCenter(handle).dx, before.dx + 1);
        expect(writes.length, count);
        await mouse.moveBy(const Offset(10, 0));
        await mouse.up();
        await tester.pump();
        expect(writes.length, count + 1);
        expect((
          writes.last.leftWidth,
          writes.last.rightWidth,
        ), side == 'left' ? (255, 344) : (268, 333));
        await tester.tap(handle, kind: PointerDeviceKind.mouse);
        await tester.pump(const Duration(milliseconds: 90));
        await tester.tap(handle, kind: PointerDeviceKind.mouse);
        await tester.pumpAndSettle();
        expect(writes.length, count + 2);
        expect((
          writes.last.leftWidth,
          writes.last.rightWidth,
        ), side == 'left' ? (268, 344) : (268, 380));
        expect(tester.getCenter(handle).dx, side == 'left' ? 272 : 976);
      }
    },
  );
}
