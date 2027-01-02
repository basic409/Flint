import 'dart:async';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/search_palette.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/sidebar.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _ws = Workspace(
  workspaceId: 1,
  name: 'Demo',
  alias: '示例',
  rootPath: 'demo',
);
const _worker = ModelRef(providerId: 'local', modelId: 'worker');
const _planner = ModelRef(providerId: 'local', modelId: 'planner');
const _settings = DesktopSettings(
  providers: [
    ProviderConfig(
      id: 'local',
      name: '本机',
      enabled: true,
      format: ByokFormat.openAiCompatible,
      baseUrl: '',
    ),
  ],
  models: [
    ModelConfig(
      providerId: 'local',
      modelId: 'worker',
      displayName: '模型甲',
      enabled: true,
      supportsReasoning: true,
      multiplier: '1',
    ),
    ModelConfig(
      providerId: 'local',
      modelId: 'planner',
      displayName: '规划器',
      enabled: true,
      multiplier: '1',
    ),
    ModelConfig(
      providerId: 'local',
      modelId: 'other',
      displayName: '模型乙',
      enabled: true,
      multiplier: '1',
    ),
  ],
  routing: RoleRouting(executor: _worker, planner: _planner),
  leftWidth: 240,
  rightWidth: 300,
);

ChatSession _session(
  String id, {
  bool pinned = false,
  bool planner = false,
  String after = '0',
}) => ChatSession(
  sessionId: id,
  label: '任务 $id',
  workspaceId: 1,
  pinned: pinned,
  model: _worker,
  planner: planner,
  after: WireU64(after),
);

Widget _host(Widget child, {Brightness brightness = Brightness.light}) =>
    MaterialApp(
      theme: buildFlintTheme(brightness),
      home: Scaffold(
        body: Align(alignment: Alignment.bottomLeft, child: child),
      ),
    );

Finder _key(String key) => find.byKey(ValueKey(key));
Finder _row(String id) => _key('session-row-$id');
Finder _inside(Finder root, Finder target) =>
    find.descendant(of: root, matching: target);
BoxDecoration _decoration(WidgetTester tester, Finder finder) =>
    tester.widget<Container>(finder).decoration! as BoxDecoration;

Future<void> _tap(
  WidgetTester tester,
  Finder finder, {
  bool right = false,
}) async {
  await tester.tap(
    finder,
    kind: PointerDeviceKind.mouse,
    buttons: right ? kSecondaryMouseButton : kPrimaryMouseButton,
  );
  await tester.pumpAndSettle();
}

void _flat(WidgetTester tester, Finder root) {
  for (final box in tester.widgetList<DecoratedBox>(
    _inside(root, find.byType(DecoratedBox)),
  )) {
    if (box.decoration case final BoxDecoration decoration) {
      if (decoration.border case final border?) {
        expect(box.position, DecorationPosition.foreground);
        final p = FlintPalette.of(tester.element(root));
        expect(border.top.color, isIn([p.hairline, p.hairlineFocused]));
        expect(border.top.width, 1);
      }
      expect(decoration.boxShadow, isNull);
      expect(decoration.gradient, isNull);
    }
  }
  for (final material in tester.widgetList<Material>(
    _inside(root, find.byType(Material)),
  )) {
    expect(material.elevation, 0);
  }
}

class _Rail {
  _Rail() {
    addTearDown(search.dispose);
    addTearDown(focus.dispose);
  }

  final search = TextEditingController();
  final focus = FocusNode();
  final key = GlobalKey<FlintSidebarState>();
  final actions = <String>[];
  String? selected;

  Widget view({
    Set<String> pending = const {},
    Set<String> running = const {},
    Set<String> processing = const {},
    String after = '0',
    String? idleTitle,
    int extra = 0,
    Brightness brightness = Brightness.light,
  }) => _host(
    SizedBox(
      width: 200,
      child: StatefulBuilder(
        builder: (context, update) => FlintSidebar(
          key: key,
          workspaces: const [_ws],
          sessions: [
            if (idleTitle == null)
              _session('idle')
            else
              ChatSession(
                sessionId: 'idle',
                label: idleTitle,
                workspaceId: 1,
                after: WireU64('0'),
              ),
            _session('pin', pinned: true),
            _session('wait', pinned: true),
            _session('work', after: after),
            _session('prep'),
            for (var i = 0; i < extra; i++) _session('extra-$i'),
          ],
          selectedSessionId: selected,
          pendingSessionIds: pending,
          runningSessionIds: running,
          processingSessionIds: processing,
          runningWorkspaceIds: running.isEmpty ? const {} : const {1},
          searchController: search,
          searchFocus: focus,
          hasMoreSessions: false,
          loadingMore: false,
          dark: brightness == Brightness.dark,
          onNewSession: () {},
          onSelectSession: (s) => update(() => selected = s.sessionId),
          onAddWorkspace: () {},
          onLoadMore: () {},
          onOpenSettings: () {},
          onToggleTheme: () {},
          onNewSessionForWorkspace: (w) => actions.add('new ${w.workspaceId}'),
          onRenameWorkspace: (w, alias) async => actions.add('alias $alias'),
          onRequestRemoveWorkspace: (w) =>
              actions.add('remove ${w.workspaceId}'),
          onPinSession: (s, value) => actions.add('pin ${s.sessionId} $value'),
          onRenameSession: (s, title) async =>
              actions.add('rename ${s.sessionId} $title'),
          onArchiveSession: (s, value) =>
              actions.add('archive ${s.sessionId} $value'),
          onExportSession: (s) => actions.add('export ${s.sessionId}'),
          onRequestDeleteSession: (s) => actions.add('delete ${s.sessionId}'),
        ),
      ),
    ),
    brightness: brightness,
  );
}

Widget _palette({
  int count = 3,
  required List<String> actions,
  Future<List<SearchHit>> Function(String, int?)? search,
}) => _host(
  FlintSearchPalette(
    activeWorkspace: _ws,
    commands: [
      for (var i = 0; i < count; i++)
        QuickPaletteCommand(
          id: '$i',
          label: '命令 $i',
          shortcut: i == 0 ? 'Ctrl+Shift+K' : 'F$i',
          icon: FlintGlyph.plan,
          keywords: 'run',
          onRun: () => actions.add('cmd $i'),
        ),
    ],
    onSearch: search ?? (_, _) async => [],
    onClose: () => actions.add('close'),
    onSelectHit: (hit) => actions.add('hit ${hit.sessionId}'),
  ),
);

SearchHit _hit(int i) => SearchHit(
  sessionId: '$i',
  turnNo: i,
  title: '历史 $i',
  snippet: '正文 \u0002命中\u0003',
);

void main() {
  for (final brightness in Brightness.values) {
    testWidgets('分诊去重，搜索与键盘按屏幕次序跨组切换 $brightness', (tester) async {
      final rail = _Rail();
      await tester.pumpWidget(
        rail.view(
          pending: {'wait'},
          running: {'wait', 'work'},
          processing: {'prep'},
          brightness: brightness,
        ),
      );
      await tester.pumpAndSettle();
      final p = brightness == Brightness.light
          ? FlintPalette.light
          : FlintPalette.dark;
      final attention = _key('sidebar-attention');
      expect(_inside(attention, find.text('任务 wait')), findsOneWidget);
      expect(_inside(_row('wait'), find.text('待审批')), findsOneWidget);
      expect(_inside(_row('work'), find.text('运行中')), findsOneWidget);
      expect(_inside(_row('prep'), find.text('处理中')), findsOneWidget);
      expect(_inside(_row('pin'), find.text('已置顶')), findsOneWidget);
      expect(_inside(_row('idle'), find.text('示例 · 单模型')), findsOneWidget);
      expect(_decoration(tester, _row('work')).color, p.elevated);
      _flat(tester, attention);
      var previous = 0.0;
      for (final id in ['wait', 'work', 'prep', 'pin', 'idle']) {
        expect(_row(id), findsOneWidget);
        final y = tester.getCenter(_row(id)).dy;
        expect(y, greaterThan(previous));
        previous = y;
        expect(rail.key.currentState!.selectAdjacent(forward: true), isTrue);
        await tester.pumpAndSettle();
        expect(rail.selected, id);
        final marker = _key('sidebar-active-pill');
        expect(tester.getRect(marker), tester.getRect(_row(id)));
        expect(
          _inside(
            marker,
            find.byWidgetPredicate(
              (w) =>
                  w is DecoratedBox &&
                  (w.decoration as BoxDecoration).color == p.active,
            ),
          ),
          findsOneWidget,
        );
      }
      rail.search.text = 'WORK';
      await tester.pumpAndSettle();
      expect(_row('idle'), findsNothing);
      expect(_row('wait'), findsNothing);
      rail.key.currentState!.selectAdjacent(forward: false);
      await tester.pumpAndSettle();
      expect(rail.selected, 'work');
      rail.search.text = '无结果';
      await tester.pumpAndSettle();
      expect(find.text('没有匹配的会话'), findsOneWidget);
      expect(rail.key.currentState!.selectAdjacent(forward: true), isFalse);
    });
  }

  testWidgets('跨区移动时折叠工作区不隐藏活跃行，完成后才显示本地活动时间', (tester) async {
    final rail = _Rail()..selected = 'work';
    await tester.pumpWidget(rail.view());
    await tester.pumpAndSettle();
    expect(find.text('刚刚'), findsNothing);
    await _tap(tester, find.text('示例'));
    expect(_row('work'), findsNothing);
    await tester.pumpWidget(rail.view(running: {'work'}));
    await tester.pumpAndSettle();
    final marker = _key('sidebar-active-pill');
    expect(tester.getRect(marker), tester.getRect(_row('work')));
    await tester.pumpWidget(rail.view(after: '123456789'));
    await tester.pumpAndSettle();
    expect(tester.widget<FadeTransition>(marker).opacity.value, 0);
    await _tap(tester, find.text('示例'));
    expect(_inside(_row('work'), find.text('刚刚')), findsOneWidget);
    expect(tester.getRect(marker), tester.getRect(_row('work')));
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('选中会话跨区时保持可见，浏览其他会话时不抢滚动位置', (tester) async {
    final rail = _Rail()..selected = 'extra-18';
    final target = _row('extra-18');
    await tester.pumpWidget(rail.view(extra: 20));
    await tester.pumpAndSettle();
    await tester.ensureVisible(target);
    await tester.pumpAndSettle();
    expect(target.hitTestable(), findsOneWidget);
    await tester.pumpWidget(rail.view(extra: 20, running: {'extra-18'}));
    await tester.pumpAndSettle();
    expect(target.hitTestable(), findsOneWidget);
    await tester.pumpWidget(rail.view(extra: 20));
    await tester.pumpAndSettle();
    expect(target.hitTestable(), findsOneWidget);
    await tester.ensureVisible(_row('extra-6'));
    await tester.pumpAndSettle();
    expect(target.hitTestable(), findsNothing);
    await tester.pumpWidget(rail.view(extra: 20, running: {'extra-18'}));
    await tester.pumpAndSettle();
    expect(target.hitTestable(), findsNothing);
    expect(_row('extra-7').hitTestable(), findsOneWidget);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('放大系统字体后选中面块跟随行高，筛选中改名不会留下错位高亮', (tester) async {
    final rail = _Rail()..selected = 'idle';
    rail.search.text = 'idle';
    await tester.pumpWidget(rail.view());
    await tester.pumpAndSettle();
    final height = tester.getSize(_row('idle')).height;
    final marker = _key('sidebar-active-pill');
    tester.platformDispatcher.textScaleFactorTestValue = 1.5;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    await tester.pumpAndSettle();
    expect(tester.getSize(_row('idle')).height, greaterThan(height));
    expect(tester.getRect(marker), tester.getRect(_row('idle')));
    await tester.pumpWidget(rail.view(idleTitle: '新标题'));
    await tester.pumpAndSettle();
    expect(_row('idle'), findsNothing);
    expect(find.text('没有匹配的会话'), findsOneWidget);
    await tester.pumpWidget(rail.view());
    await tester.pumpAndSettle();
    expect(tester.getRect(marker), tester.getRect(_row('idle')));
  });

  testWidgets('会话与工作区右键菜单复用回调和二次确认，不切换当前任务', (tester) async {
    final rail = _Rail()..selected = 'work';
    await tester.pumpWidget(rail.view());
    await tester.pumpAndSettle();
    Future<void> choose(Finder target, String label) async {
      await _tap(tester, target, right: true);
      await _tap(tester, find.text(label));
    }

    await choose(_row('pin'), '取消置顶');
    await choose(_row('idle'), '置顶会话');
    await choose(_row('idle'), '重命名');
    final input = find.byType(TextField).last;
    await tester.enterText(input, '  新标题  ');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    await choose(_row('idle'), '导出会话');
    await choose(_row('idle'), '归档会话');
    await choose(_row('idle'), '删除会话');
    expect(rail.actions, isNot(contains('delete idle')));
    await _tap(tester, find.text('确认删除'));
    await choose(find.text('示例'), '在此项目新建对话');
    await choose(find.text('示例'), '清空别名');
    await choose(find.text('示例'), '解绑工作区');
    await _tap(tester, find.text('取消'));
    expect(rail.selected, 'work');
    expect(rail.actions, [
      'pin pin false',
      'pin idle true',
      'rename idle 新标题',
      'export idle',
      'archive idle true',
      'delete idle',
      'new 1',
      'alias null',
    ]);
  });

  testWidgets('移动至分诊区时已打开菜单即时锁定导出与删除', (tester) async {
    final rail = _Rail();
    await tester.pumpWidget(rail.view());
    await tester.pumpAndSettle();
    await _tap(tester, _row('idle'), right: true);
    await tester.pumpWidget(rail.view(pending: {'idle'}));
    await tester.pumpAndSettle();
    for (final label in ['导出会话', '删除会话']) {
      final action = tester.widget<FlintButton>(
        find.widgetWithText(FlintButton, label),
      );
      expect(action.onPressed, isNull);
      expect(action.disabledTooltip, contains('待审批'));
    }
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(rail.actions, isEmpty);
    expect(find.text('导出会话'), findsNothing);
  });

  testWidgets('按会话就地调整执行模型、编排和审批，保留规划模型及用量入口', (tester) async {
    await tester.binding.setSurfaceSize(const Size(1250, 860));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final commands = <DesktopCommand>[];
    await tester.pumpWidget(
      MaterialApp(
        theme: buildFlintTheme(Brightness.dark),
        home: FlintShell(
          dark: true,
          onToggleTheme: () {},
          command: (command) async {
            commands.add(command);
            if (command is DesktopCommandSessions) {
              return DesktopReplySessions(
                settings: _settings,
                workspaces: const [_ws],
                sessions: [_session('task')],
              );
            }
            return const DesktopReplyAccepted();
          },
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
    await _tap(tester, _row('task'));
    FlintComposer composer() => tester.widget(find.byType(FlintComposer));
    expect(_key('composer-orchestration'), findsNothing);
    await _tap(tester, _key('composer-model'));
    await _tap(tester, find.text('双模型编排'));
    expect(composer().orchestrating, isTrue);
    await _tap(tester, _key('orchestrator-executor-badge'));
    expect(find.text('管理默认路由…'), findsOneWidget);
    await _tap(tester, find.text('本机 · 模型乙'));
    expect(composer().selectedModel?.modelId, 'other');
    expect(composer().orchestrating, isTrue);
    expect(
      commands.whereType<DesktopCommandSelectModel>().single.model?.modelId,
      'other',
    );
    expect(
      commands.whereType<DesktopCommandSelectPlanner>().single.enabled,
      isTrue,
    );
    final usage = tester.widget<FlintUsageButton>(
      find.byType(FlintUsageButton),
    );
    expect(usage.model?.modelId, 'planner');
    expect(usage.secondaryModel?.modelId, 'other');
    await _tap(tester, find.byType(FlintUsageButton));
    expect(_key('compact-context'), findsOneWidget);
    _flat(tester, _key('context-popover'));
    await _tap(tester, find.byType(FlintUsageButton));
    await _tap(tester, _key('approval-mode-picker'));
    await _tap(tester, find.text('自主执行 · 工作区内自动运行'));
    expect(
      commands.whereType<DesktopCommandSelectMode>().single.mode,
      AgentMode.fullAuto,
    );
    await _tap(tester, _key('composer-model'));
    await _tap(tester, find.text('本机 · 模型乙'));
    expect(composer().orchestrating, isFalse);
    expect(composer().selectedModel?.modelId, 'other');
    expect(_key('orchestrator-executor-badge'), findsNothing);
  });

  testWidgets('底部锚定、附件收纳、引用、组合输入、斜杠命令与停止', (tester) async {
    final text = TextEditingController();
    final focus = FocusNode();
    addTearDown(text.dispose);
    addTearDown(focus.dispose);
    final actions = <String>[];
    Widget view({bool busy = false}) => _host(
      SizedBox(
        width: 448,
        child: FlintComposer(
          controller: text,
          focusNode: focus,
          settings: _settings,
          workspaces: const [_ws],
          selectedWorkspace: _ws,
          selectedModel: _worker,
          useCli: false,
          orchestrating: false,
          syncing: false,
          onResync: null,
          canUseCli: false,
          busy: busy,
          sending: false,
          session: null,
          onSend: () => actions.add('send'),
          onStop: () => actions.add('stop'),
          onSelectModel: (_) {},
          onSelectCli: () {},
          onToggleOrchestration: (_) {},
          onOpenSettings: () {},
          onAddImage: () {},
          onSelectApprovalMode: (_) {},
          activeFile: 'lib/main.dart',
          attachedQuotes: const [
            PendingQuote(id: 'a', label: '引用片段', text: '片段'),
          ],
          attachedImages: [
            PendingImage(
              id: 'b',
              name: 'demo.png',
              mimeType: 'image/png',
              bytes: Uint8List(0),
            ),
          ],
          onRemoveImage: actions.add,
          onRemoveQuote: actions.add,
          promptTemplates: const [
            PromptTemplate(name: 'check', content: '请检查改动'),
          ],
        ),
      ),
    );
    await tester.pumpWidget(view());
    await tester.pumpAndSettle();
    final card = _key('composer-card');
    final send = _key('composer-send');
    final field = _inside(card, find.byType(TextField));
    final start = tester.getRect(card);
    final button = tester.getRect(send);
    expect(_decoration(tester, card).borderRadius, BorderRadius.circular(16));
    expect(tester.widget<FlintButton>(send).radius, 8);
    expect(start.right - button.right, 8);
    expect(start.bottom - button.bottom, 8);
    _flat(tester, card);
    expect(tester.widget<FlintButton>(send).onPressed, isNull);
    expect(find.byTooltip('输入任务后即可发送'), findsOneWidget);
    for (final id in ['img-thumb-b', 'quote-chip-a']) {
      expect(
        tester.getBottomLeft(_key(id)).dy,
        lessThan(tester.getTopLeft(field).dy),
      );
    }
    await _tap(tester, _key('composer-reference-file'));
    expect(text.text, '[针对文件 lib/main.dart]\n');
    expect(focus.hasFocus, isTrue);
    await tester.enterText(field, '第一行\n第二行\n第三行\n第四行\n第五行');
    await tester.pumpAndSettle();
    expect(tester.getRect(card).height, greaterThan(start.height));
    expect(tester.getRect(card).bottom, start.bottom);
    expect(tester.getRect(send), button);
    expect(tester.widget<FlintButton>(send).primary, isTrue);
    text.value = const TextEditingValue(
      text: 'wo',
      composing: TextRange(start: 0, end: 2),
    );
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(tester.widget<FlintButton>(send).onPressed, isNull);
    expect(actions, isEmpty);
    await tester.enterText(field, '/ch');
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(text.text, '请检查改动');
    await _tap(tester, send);
    await tester.pumpWidget(view(busy: true));
    await tester.pumpAndSettle();
    expect(tester.widget<FlintButton>(send).icon, FlintGlyph.stop);
    expect(
      tester.widget<FlintPopoverMenu>(_key('composer-model')).onSelected,
      isNull,
    );
    await _tap(tester, find.byTooltip('停止任务'));
    expect(actions, ['send', 'stop']);
  });

  testWidgets('命令面板自动聚焦，快捷键右对齐，鼠标与键盘交替只高亮一项', (tester) async {
    final actions = <String>[];
    await tester.pumpWidget(_palette(actions: actions));
    await tester.pumpAndSettle();
    final input = tester.widget<TextField>(_key('search-palette-input'));
    expect(input.focusNode!.hasPrimaryFocus, isTrue);
    _flat(tester, find.byType(FlintSearchPalette));
    expect(
      tester.getTopRight(_key('palette-shortcut-0')).dx,
      tester.getTopRight(_key('palette-shortcut-1')).dx,
    );
    void selected(int current) {
      for (var i = 0; i < 3; i++) {
        expect(
          _decoration(tester, _key('palette-row-$i')).color,
          i == current ? FlintPalette.light.popoverActive : null,
        );
      }
    }

    selected(0);
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: Offset.zero);
    addTearDown(mouse.removePointer);
    await mouse.moveTo(tester.getCenter(_key('palette-row-1')));
    await tester.pump();
    selected(1);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pump();
    selected(2);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pump();
    selected(0);
    await mouse.moveTo(
      tester.getCenter(_key('palette-row-1')) + const Offset(2, 0),
    );
    await tester.pump();
    selected(1);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(actions, ['close', 'cmd 1']);
  });

  testWidgets('命令面板长列表首尾循环，选中项随键盘滚入视口', (tester) async {
    final actions = <String>[];
    await tester.pumpWidget(
      _palette(
        actions: actions,
        search: (_, _) async => List.generate(25, _hit),
      ),
    );
    await tester.pumpAndSettle();
    final initialBounds = tester.getRect(_key('search-palette-input'));
    await tester.enterText(_key('search-palette-input'), 'run');
    await tester.pump(const Duration(milliseconds: 150));
    await tester.pumpAndSettle();
    expect(find.text('历史对话匹配（25）'), findsOneWidget);
    expect(tester.getRect(_key('search-palette-input')), initialBounds);
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: tester.getCenter(_key('palette-row-0')));
    addTearDown(mouse.removePointer);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
    await tester.pumpAndSettle();
    expect(_key('palette-row-27').hitTestable(), findsOneWidget);
    expect(
      _decoration(tester, _key('palette-row-27')).color,
      FlintPalette.light.popoverActive,
    );
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pumpAndSettle();
    expect(_key('palette-row-0').hitTestable(), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.sendKeyEvent(LogicalKeyboardKey.numpadEnter);
    expect(actions, ['close', 'hit 1']);
  });

  testWidgets('清空或修改查询、切换范围后，旧响应不能改变回车目标', (tester) async {
    final actions = <String>[];
    final requests = <(String, int?)>[];
    final replies = <Completer<List<SearchHit>>>[];
    await tester.pumpWidget(
      _palette(
        actions: actions,
        search: (q, ws) {
          requests.add((q, ws));
          final reply = Completer<List<SearchHit>>();
          replies.add(reply);
          return reply.future;
        },
      ),
    );
    await tester.pumpAndSettle();
    final input = _key('search-palette-input');
    await tester.enterText(input, 'old');
    await tester.pump(const Duration(milliseconds: 150));
    await tester.enterText(input, '');
    replies[0].complete([_hit(1)]);
    await tester.pumpAndSettle();
    expect(find.text('历史 1'), findsNothing);
    await tester.enterText(input, 'new');
    await tester.pump(const Duration(milliseconds: 150));
    await _tap(tester, find.text('全部'));
    expect(tester.widget<TextField>(input).focusNode!.hasPrimaryFocus, isTrue);
    expect(requests, [('old', null), ('new', null), ('new', 1)]);
    replies.last.complete([_hit(2)]);
    await tester.pumpAndSettle();
    replies[1].complete([_hit(3)]);
    await tester.pumpAndSettle();
    expect(find.text('历史 2'), findsOneWidget);
    expect(find.text('历史 3'), findsNothing);
    await tester.enterText(input, 'next');
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(actions, isEmpty);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    expect(actions, ['close']);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('等待历史结果时保留选中的命令，组合输入不触发快捷键', (tester) async {
    final actions = <String>[];
    final result = Completer<List<SearchHit>>();
    await tester.pumpWidget(
      _palette(actions: actions, search: (_, _) => result.future),
    );
    await tester.pumpAndSettle();
    final input = _key('search-palette-input');
    tester.widget<TextField>(input).controller!.value = const TextEditingValue(
      text: 'pin',
      composing: TextRange(start: 0, end: 3),
    );
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    expect(actions, isEmpty);
    await tester.enterText(input, 'run');
    await tester.pump(const Duration(milliseconds: 150));
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    result.complete([_hit(2)]);
    await tester.pumpAndSettle();
    expect(
      _decoration(tester, _key('palette-row-2')).color,
      FlintPalette.light.popoverActive,
    );
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(actions, ['close', 'cmd 1']);
  });
}
