import 'dart:async';
import 'dart:convert';
import 'dart:ui' as ui;

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/orchestration_handoff.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart' hide StepState;

const _primary = ModelRef(providerId: 'p', modelId: 'main');
const _deep = ModelRef(providerId: 'p', modelId: 'deepseek');
const _route = RoleRouting(
  plannerCli: 'codex',
  executor: _deep,
  summarizer: _primary,
);
const _profiles = [
  CliEngineProfile(
    id: 'codex',
    name: 'Codex',
    kind: CliEngineKind.codex,
    program: 'codex',
    enabled: true,
  ),
  CliEngineProfile(
    id: 'claude',
    name: 'Claude Code',
    kind: CliEngineKind.claudeCode,
    program: 'claude',
    enabled: true,
  ),
  CliEngineProfile(
    id: 'other',
    name: '未启用',
    kind: CliEngineKind.custom,
    program: 'other',
    enabled: false,
  ),
];
const _detected = DesktopReplyDetectedCliEngines(
  engines: [
    DetectedCliEngine(
      kind: CliEngineKind.codex,
      name: 'Codex',
      available: true,
    ),
    DetectedCliEngine(
      kind: CliEngineKind.claudeCode,
      name: 'Claude Code',
      available: true,
    ),
  ],
);

DesktopSettings _catalog(
  RoleRouting routing, {
  List<CliEngineProfile> profiles = _profiles,
}) => DesktopSettings(
  leftWidth: 248,
  rightWidth: 320,
  providers: const [
    ProviderConfig(
      id: 'p',
      name: 'API',
      baseUrl: '',
      enabled: true,
      format: ByokFormat.openAiCompatible,
    ),
  ],
  models: const [
    ModelConfig(
      providerId: 'p',
      modelId: 'main',
      displayName: 'GPT-5',
      multiplier: '1',
      enabled: true,
    ),
    ModelConfig(
      providerId: 'p',
      modelId: 'deepseek',
      displayName: 'DeepSeek',
      multiplier: '1',
      enabled: true,
    ),
    ModelConfig(
      providerId: 'p',
      modelId: 'flash',
      displayName: 'Gemini Flash',
      multiplier: '1',
      enabled: true,
    ),
    ModelConfig(
      providerId: 'p',
      modelId: 'inactive',
      displayName: '未启用',
      multiplier: '1',
      enabled: false,
    ),
  ],
  cliEngines: profiles,
  routing: routing,
);

const _boundary = ValueKey('preview');
Finder _key(String key) => find.byKey(ValueKey(key));
const _duration = Duration(milliseconds: 230);

Future<void> _frame(WidgetTester tester) async {
  await tester.pump();
  await tester.pump(_duration);
  await tester.pump(_duration);
}

Future<void> _tap(WidgetTester tester, Finder target) async {
  await tester.tap(target);
  await _frame(tester);
}

void _size(WidgetTester tester) {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = const Size(1440, 900);
  addTearDown(tester.view.reset);
}

void _checkTree(WidgetTester tester) {
  for (final box in tester.widgetList<DecoratedBox>(
    find.byType(DecoratedBox),
  )) {
    final shadows = switch (box.decoration) {
      BoxDecoration(:final boxShadow) => boxShadow,
      ShapeDecoration(:final shadows) => shadows,
      _ => null,
    };
    expect(shadows, anyOf(isNull, isEmpty));
  }
  for (final mouse in tester.widgetList<MouseRegion>(
    find.byType(MouseRegion),
  )) {
    expect(mouse.cursor, isNot(SystemMouseCursors.forbidden));
  }
  for (final root in [_key('route-panel'), find.byType(FlintHandoffCard)]) {
    void gray(Color? c) {
      if (c == null || c.a == 0) return;
      expect(c.r, c.g);
      expect(c.g, c.b);
    }

    final children = find.descendant(
      of: root,
      matching: find.byWidgetPredicate((w) => w is Text || w is DecoratedBox),
    );
    for (final child in tester.widgetList(children)) {
      if (child is Text) {
        gray(child.style?.color);
        expect(child.style?.fontFamilyFallback, isNotEmpty);
      }
      if (child is DecoratedBox && child.decoration is BoxDecoration) {
        gray((child.decoration as BoxDecoration).color);
      }
    }
  }
}

Future<void> _shell(
  WidgetTester tester,
  List<DesktopCommand> commands, {
  RoleRouting initial = const RoleRouting(
    executor: _primary,
    summarizerCli: 'claude',
  ),
  DesktopReplyDetectedCliEngines engines = _detected,
  bool reject = false,
  bool draft = false,
  Future<void>? saveReady,
}) async {
  _size(tester);
  var settings = _catalog(initial);
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(Brightness.light),
      home: Scaffold(
        body: FlintShell(
          dark: false,
          onToggleTheme: () {},
          command: (cmd) async {
            commands.add(cmd);
            if (cmd is DesktopCommandSessions) {
              return DesktopReplySessions(
                settings: settings,
                sessions: [
                  ChatSession(
                    sessionId: 'chat',
                    label: '测试会话',
                    after: WireU64('0'),
                    model: _primary,
                  ),
                ],
              );
            }
            if (cmd is DesktopCommandProbeCliEngines) return engines;
            if (cmd is DesktopCommandSetRouting) {
              if (saveReady != null) await saveReady;
              if (reject) throw StateError('拒绝更新');
              settings = _catalog(cmd.routing);
              return DesktopReplySettings(settings: settings);
            }
            return const DesktopReplyAccepted();
          },
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
  if (!draft) await _tap(tester, find.text('测试会话'));
  await _tap(tester, _key('composer-model'));
  await _tap(tester, find.text('跨引擎编排'));
}

const _titles = ['核对现有重试策略', '为并发请求添加随机退避', '验证重试次数和时间上限'];
PayloadPlanUpdated _step(int i, StepState state) =>
    PayloadPlanUpdated(stepId: 's$i', description: _titles[i], state: state);
PayloadToolCompleted _report(String id, {bool failed = false}) =>
    PayloadToolCompleted(
      callId: id,
      success: !failed,
      output: InlineText(
        jsonEncode({
          'summary': failed ? '缺少边界条件' : '重试仅适用于临时错误，最多三次。',
          'checks': {'build': 'passed', 'test': failed ? 'failed' : 'passed'},
          'workspace_verified': !failed,
          if (failed) 'repair': '补充时间上限检查',
        }),
      ),
    );

SessionController _session({bool beforeExecution = false}) {
  final session = SessionController(
    '并发请求',
    SessionFeed(HistoryPipe.desktop, SessionCursor(sessionId: 'chat')),
  );
  addTearDown(session.dispose);
  session.synchronize(
    const HistoryPage(
      sessionId: 'chat',
      turns: [
        HistoryTurn(
          number: 2,
          userText: '继续',
          assistantText: '',
          taskId: 't2',
          turnId: 'r2',
          askState: AskState.streaming,
          artifacts: [],
        ),
        HistoryTurn(
          number: 1,
          userText: '先检查网络重试逻辑，再处理高并发时的重试冲突。',
          assistantText: '',
          taskId: 't1',
          turnId: 'r1',
          askState: AskState.answered,
          artifacts: [],
        ),
      ],
    ),
  );
  session.setCaughtUp(true);
  var seq = 0;
  for (final turn in [1, 2]) {
    void emit(Payload payload) {
      seq++;
      session.accept(
        EventDelta(
          eventId: 'e$seq',
          taskId: 't$turn',
          turnId: 'r$turn',
          sessionId: 'chat',
          sequence: WireU64('$seq'),
          timestamp: WireU64('${seq * 1000}'),
          payload: payload,
        ),
      );
    }

    emit(const PayloadTaskStateChanged(state: TaskState.running));
    emit(
      const PayloadUsageUpdated(
        usage: Usage(
          requestId: 'p',
          provider: 'local-cli',
          model: 'codex',
          role: ModelRole.planner,
          confidence: Confidence.unknown,
        ),
      ),
    );
    emit(_step(0, StepState.pending));
    if (turn == 2 && beforeExecution) break;
    emit(const PayloadToolStarted(callId: 'first', tool: 'delegate_task'));
    emit(_step(0, StepState.running));
    emit(
      const PayloadUsageUpdated(
        usage: Usage(
          requestId: 'e',
          provider: 'p',
          model: 'deepseek',
          role: ModelRole.executor,
          confidence: Confidence.unknown,
        ),
      ),
    );
    if (turn == 2) {
      for (final i in [1, 2]) {
        emit(PayloadToolStarted(callId: 'verify-$i-test', tool: 'test'));
        emit(PayloadToolCompleted(callId: 'verify-$i-test', success: i == 2));
      }
    }
    emit(_report('first'));
    emit(_step(0, StepState.completed));
    if (turn == 1) {
      emit(const PayloadTaskStateChanged(state: TaskState.completed));
    } else {
      emit(const PayloadToolStarted(callId: 'second', tool: 'delegate_task'));
      emit(_step(1, StepState.running));
      emit(_step(2, StepState.pending));
      emit(const PayloadThinkingDelta(text: '检查请求间隔\n正在调整退避区间，避免多个客户端同时重试'));
    }
    session.activity(session[2 - turn])?.expandWorkflow = false;
  }
  return session;
}

Future<SessionController> _mount(WidgetTester tester, Brightness tone) async {
  _size(tester);
  final session = _session();
  final controller = TextEditingController();
  final focus = FocusNode();
  addTearDown(controller.dispose);
  addTearDown(focus.dispose);
  final settings = _catalog(_route);
  await tester.pumpWidget(
    RepaintBoundary(
      key: _boundary,
      child: MaterialApp(
        debugShowCheckedModeBanner: false,
        theme: buildFlintTheme(tone),
        home: Scaffold(
          backgroundColor: tone == Brightness.dark
              ? const Color(0xff101010)
              : Colors.white,
          body: Column(
            children: [
              Expanded(
                child: FlintTranscript(
                  session: session,
                  settings: settings,
                  orchestrating: true,
                  bottomPadding: 0,
                ),
              ),
              // An idle draft can be configured while the sample transcript streams.
              FlintComposer(
                controller: controller,
                focusNode: focus,
                settings: settings,
                workspaces: const [],
                selectedWorkspace: null,
                branch: null,
                selectedModel: _deep,
                useCli: false,
                orchestrating: true,
                syncing: false,
                onResync: null,
                canUseCli: false,
                busy: false,
                sending: false,
                session: null,
                onSend: () {},
                onStop: null,
                onSelectModel: (_) {},
                onSelectCli: () {},
                onSelectEngine: (_) {},
                onToggleOrchestration: (_) {},
                onOpenSettings: () {},
                command: (cmd) async => _detected,
              ),
            ],
          ),
        ),
      ),
    ),
  );
  await _frame(tester);
  return session;
}

void main() {
  testWidgets('首次配置立即启用，互换后发送使用规划角色且保留摘要引擎', (tester) async {
    final commands = <DesktopCommand>[];
    await _shell(tester, commands);
    expect(find.text('未启用'), findsNothing);
    expect(_key('route-preset-3'), findsOneWidget);
    expect(_key('route-preset-4'), findsNothing);
    _checkTree(tester);
    await _tap(tester, _key('route-preset-0'));
    await tester.pumpAndSettle();
    final saved = commands.whereType<DesktopCommandSetRouting>().single.routing;
    expect(saved.plannerCli, 'codex');
    expect(saved.executor?.modelId, 'deepseek');
    expect(saved.summarizerCli, 'claude');
    FlintComposer composer() => tester.widget(find.byType(FlintComposer));
    expect(composer().settings.routing.plannerCli, 'codex');
    expect(composer().orchestrating, isTrue);
    expect(composer().selectedModel?.modelId, 'deepseek');
    await _tap(tester, _key('composer-model'));
    composer().controller.text = '检查当前任务';
    await _tap(tester, _key('swap-route'));
    await tester.pumpAndSettle();
    final swapped = commands.whereType<DesktopCommandSetRouting>().last.routing;
    expect(swapped.planner?.modelId, 'deepseek');
    expect(swapped.executorCli, 'codex');
    expect(swapped.executor, isNull);
    expect(swapped.plannerCli, isNull);
    expect(swapped.summarizerCli, 'claude');
    expect(composer().settings.routing.executorCli, 'codex');
    expect(composer().orchestrating, isTrue);
    expect(composer().controller.text, '检查当前任务');
    await _frame(tester);
    await _tap(tester, _key('composer-send'));
    expect(
      commands.whereType<DesktopCommandSend>().single.role,
      ModelRole.planner,
    );
  });

  testWidgets('新草稿只提交一次路由，确认期间锁定发送且不打开设置', (tester) async {
    final commands = <DesktopCommand>[];
    final saved = Completer<void>();
    await _shell(tester, commands, draft: true, saveReady: saved.future);
    FlintComposer composer() => tester.widget(find.byType(FlintComposer));
    composer().controller.text = '保留草稿';
    expect(composer().orchestrating, isFalse);
    expect(_key('orchestrator-executor-badge'), findsNothing);
    await tester.tap(_key('route-preset-0'));
    await tester.pump();
    expect(composer().syncing, isTrue);
    expect(find.text('正在确认引擎…'), findsOneWidget);
    expect(find.text('返回应用'), findsNothing);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    saved.complete();
    await tester.pump();
    await tester.pump();
    expect(find.text('返回应用'), findsNothing);
    expect(composer().orchestrating, isTrue);
    expect(composer().settings.routing.plannerCli, 'codex');
    expect(composer().selectedModel?.modelId, 'deepseek');
    expect(composer().controller.text, '保留草稿');
    expect(commands.whereType<DesktopCommandSetRouting>(), hasLength(1));
    expect(commands.whereType<DesktopCommandSelectModel>(), isEmpty);
    expect(commands.whereType<DesktopCommandSelectPlanner>(), isEmpty);
    expect(commands.whereType<DesktopCommandSend>(), isEmpty);
    await tester.pumpAndSettle();
  });

  testWidgets('未就绪 CLI 不推荐，禁用互换并引导打开设置', (tester) async {
    final commands = <DesktopCommand>[];
    await _shell(
      tester,
      commands,
      initial: _route,
      engines: const DesktopReplyDetectedCliEngines(engines: []),
    );
    expect(find.text('CLI'), findsNothing);
    await _tap(tester, _key('swap-route'));
    expect(commands.whereType<DesktopCommandSetRouting>(), isEmpty);
    await _tap(tester, find.textContaining('本地 CLI 尚未就绪'));
    expect(_key('route-panel'), findsNothing);
    expect(find.text('返回应用'), findsOneWidget);
  });

  testWidgets('键盘可切换分段并应用推荐组合，回车不会发送草稿', (tester) async {
    final commands = <DesktopCommand>[];
    await _shell(tester, commands);
    final composer = tester.widget<FlintComposer>(find.byType(FlintComposer));
    composer.controller.text = '保留输入';
    for (final key in [
      LogicalKeyboardKey.arrowLeft,
      LogicalKeyboardKey.arrowRight,
      LogicalKeyboardKey.arrowDown,
      LogicalKeyboardKey.enter,
    ]) {
      await tester.sendKeyEvent(key);
      await _frame(tester);
    }
    await tester.pumpAndSettle();
    expect(
      commands.whereType<DesktopCommandSetRouting>().single.routing.plannerCli,
      'codex',
    );
    expect(commands.whereType<DesktopCommandSend>(), isEmpty);
    expect(composer.controller.text, '保留输入');
  });

  testWidgets('相同引擎不能互换，路由保存失败保留原选择', (tester) async {
    final commands = <DesktopCommand>[];
    await _shell(
      tester,
      commands,
      initial: const RoleRouting(planner: _primary, executor: _primary),
      reject: true,
    );
    await _tap(tester, _key('swap-route'));
    expect(commands.whereType<DesktopCommandSetRouting>(), isEmpty);
    await _tap(tester, _key('route-preset-0'));
    expect(find.textContaining('未能应用组合'), findsOneWidget);
    expect(commands.whereType<DesktopCommandSelectPlanner>(), isEmpty);
    expect(commands.whereType<DesktopCommandSelectModel>(), isEmpty);
  });

  testWidgets('本地不可用时优先给出主模型与轻量模型组合', (tester) async {
    final commands = <DesktopCommand>[];
    await _shell(
      tester,
      commands,
      engines: const DesktopReplyDetectedCliEngines(engines: []),
    );
    await _tap(tester, _key('route-preset-0'));
    await tester.pumpAndSettle();
    final saved = commands.whereType<DesktopCommandSetRouting>().single.routing;
    expect(saved.planner?.modelId, 'main');
    expect(saved.executor?.modelId, 'flash');
    expect(saved.plannerCli, isNull);
    expect(saved.executorCli, isNull);
  });

  test('未配置检查与无效报告不能标为已验收', () {
    final activity = TurnActivity();
    addTearDown(activity.dispose);
    for (final output in [
      '{"workspace_verified":true,"checks":{"build":"not_configured","test":"not_configured"}}',
      '{"workspace_verified":true,"checks":{"test":"failed"}}',
      '{"workspace_verified":true}',
      '{"workspace_verified":true,"checks":{"build":"passed","test":"timeout"}}',
      '{"workspace_verified":',
      '{"summary":"完成"}',
    ]) {
      activity.apply(
        PayloadToolCompleted(
          callId: 'call',
          success: true,
          output: InlineText(output),
        ),
      );
      expect(HandoffReport(activity, 'call').verified, isFalse);
    }
  });

  testWidgets('首个执行事件前显示会话的执行模型，历史交接保持原样', (tester) async {
    _size(tester);
    final session = _session(beforeExecution: true);
    await tester.pumpWidget(
      MaterialApp(
        theme: buildFlintTheme(Brightness.light),
        home: Scaffold(
          body: FlintTranscript(
            session: session,
            settings: _catalog(_route),
            selectedModel: _primary,
            orchestrating: true,
          ),
        ),
      ),
    );
    await _frame(tester);
    final cards = tester.widgetList<FlintHandoffCard>(
      find.byType(FlintHandoffCard),
    );
    expect(cards.first.engines.executor.name, 'DeepSeek');
    expect(cards.last.engines.executor.name, 'GPT-5');
  });

  testWidgets('反向交接使用本轮实际引擎，CLI 工具和文本进展不撑高时间线', (tester) async {
    final session = await _mount(tester, Brightness.dark);
    final live = session.head!;
    live.apply(
      const PayloadUsageUpdated(
        usage: Usage(
          requestId: 'p2',
          provider: 'p',
          model: 'main',
          role: ModelRole.planner,
          confidence: Confidence.unknown,
        ),
      ),
    );
    live.apply(
      const PayloadUsageUpdated(
        usage: Usage(
          requestId: 'e2',
          provider: 'local-cli',
          model: 'claude',
          role: ModelRole.executor,
          confidence: Confidence.unknown,
        ),
      ),
    );
    live.apply(
      const PayloadToolStarted(
        callId: 'cli-step-7',
        tool: '读取',
        detail: 'retry.dart',
      ),
    );
    await _frame(tester);
    final card = find.byType(FlintHandoffCard).last;
    final engines = tester.widget<FlintHandoffCard>(card).engines;
    expect(engines.planner.name, 'GPT-5');
    expect(engines.executor.name, 'Claude Code');
    expect(engines.executor.cli, 'claude');
    final height = tester.getSize(card).height;
    String progress() => tester.widget<Text>(_key('progress-s1')).data!;
    expect(progress(), '读取 · retry.dart');
    live.apply(const PayloadTextDelta(text: '处理中\n模拟并发重试'));
    await _frame(tester);
    expect(progress(), '模拟并发重试');
    expect(tester.getSize(card).height, height);
    live.apply(const PayloadTaskStateChanged(state: TaskState.verifying));
    await _frame(tester);
    expect(progress(), contains('验收'));
    expect(
      tester
          .widget<Text>(find.descendant(of: card, matching: find.text('验收')))
          .style
          ?.fontWeight,
      FontWeight.w600,
    );
  });

  testWidgets('流式进度单行更新，验收和修复可展开，完成自动折叠', (tester) async {
    final session = await _mount(tester, Brightness.light);
    final card = find.byType(FlintHandoffCard).last;
    final progress = _key('progress-s1');
    expect(find.byType(FlintHandoffCard), findsNWidgets(2));
    expect(find.text('已验收'), findsOneWidget);
    expect(find.text('已自动修复'), findsOneWidget);
    expect(tester.widget<Text>(progress).maxLines, 1);
    final height = tester.getSize(card).height;
    final before = tester.widget(card);
    final live = session.head!;
    live.apply(PayloadThinkingDelta(text: '\n最新进展${'更多进展' * 120}'));
    await _frame(tester);
    expect(tester.widget<Text>(progress).data, startsWith('最新进展'));
    expect(tester.widget(card), same(before));
    expect(tester.getSize(card).height, height);
    await _tap(tester, find.text('已自动修复'));
    expect(find.text('测试失败 → 测试通过'), findsOneWidget);
    expect(find.text('构建通过 · 测试通过'), findsOneWidget);
    await _tap(tester, find.text('已验收'));
    expect(find.text('测试失败 → 测试通过'), findsNothing);
    live.apply(const PayloadToolStarted(callId: 'verify-3-test', tool: 'test'));
    live.apply(
      const PayloadToolCompleted(callId: 'verify-3-test', success: false),
    );
    await _frame(tester);
    live.apply(_report('second', failed: true));
    await _frame(tester);
    expect(find.text('验收未通过'), findsOneWidget);
    live.apply(_step(1, StepState.failed));
    await _frame(tester);
    expect(find.text('验收未通过'), findsOneWidget);
    live.apply(
      const PayloadToolStarted(callId: 'retry', tool: 'delegate_task'),
    );
    live.apply(_step(1, StepState.running));
    await _frame(tester);
    expect(find.text('重试中'), findsOneWidget);
    live.apply(_report('retry'));
    live.apply(_step(1, StepState.completed));
    live.apply(_step(2, StepState.completed));
    await _frame(tester);
    expect(tester.getSize(card).height, lessThan(50));
    expect(find.text(_titles.first), findsNothing);
    await _tap(tester, find.text('3/3'));
    expect(find.text('已自动修复'), findsNWidgets(2));
  });

  testWidgets('交接内容在 160ms 内连续收放，关闭动画后立即切换', (tester) async {
    await _mount(tester, Brightness.light);
    final card = find.byType(FlintHandoffCard).last;
    final header = _key('handoff-header').last;
    double height() => tester.getSize(card).height;
    final expanded = height();
    await tester.tap(header);
    await tester.pump();
    expect(height(), expanded);
    await tester.pump(const Duration(milliseconds: 80));
    final midpoint = height();
    expect(midpoint, lessThan(expanded));
    expect(find.text(_titles.first), findsOneWidget);
    await tester.pump(const Duration(milliseconds: 80));
    final collapsed = height();
    expect(collapsed, lessThan(midpoint));
    expect(find.text(_titles.first), findsNothing);
    await tester.tap(header);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 80));
    expect(height(), inExclusiveRange(collapsed, expanded));
    await tester.pump(const Duration(milliseconds: 80));
    expect(height(), expanded);

    tester.platformDispatcher.accessibilityFeaturesTestValue =
        const FakeAccessibilityFeatures(disableAnimations: true);
    addTearDown(tester.platformDispatcher.clearAccessibilityFeaturesTestValue);
    await tester.pump();
    await tester.tap(header);
    await tester.pump();
    expect(height(), collapsed);
    await tester.tap(header);
    await tester.pump();
    expect(height(), expanded);
  });

  testWidgets('编排草稿单行文字垂直居中', (tester) async {
    await _mount(tester, Brightness.dark);
    final field = find.descendant(
      of: find.byType(FlintComposer),
      matching: find.byType(TextField),
    );
    final text = find.descendant(
      of: field,
      matching: find.byType(EditableText),
    );
    const value = '继续';
    await tester.enterText(field, value);
    await _frame(tester);
    final render = tester.state<EditableTextState>(text).renderEditable;
    final boxes = render.getBoxesForSelection(
      const TextSelection(baseOffset: 0, extentOffset: value.length),
    );
    expect(boxes, isNotEmpty);
    final center = tester.getCenter(field).dy;
    for (final box in boxes) {
      expect(
        render.localToGlobal(box.toRect().center).dy,
        closeTo(center, 1.5),
      );
    }
    final caret = render.getLocalRectForCaret(
      const TextPosition(offset: value.length),
    );
    expect(render.localToGlobal(caret.center).dy, closeTo(center, 1.5));
  });

  for (final tone in Brightness.values) {
    testWidgets('编排弹窗悬停、无阴影、消息宽度与居中 ${tone.name}', (tester) async {
      await _mount(tester, tone);
      final composer = _key('composer-card');
      final original = tester.getRect(composer);
      await _tap(tester, _key('composer-model'));
      await _tap(tester, find.text('跨引擎编排'));
      final preset = _key('route-preset-1');
      final mouse = await tester.createGesture(
        kind: ui.PointerDeviceKind.mouse,
      );
      await mouse.addPointer(location: Offset.zero);
      addTearDown(mouse.removePointer);
      Color? fill() =>
          (tester
                      .widget<AnimatedContainer>(
                        find
                            .descendant(
                              of: preset,
                              matching: find.byType(AnimatedContainer),
                            )
                            .first,
                      )
                      .decoration
                  as BoxDecoration)
              .color;
      final idle = fill();
      await mouse.moveTo(tester.getCenter(preset));
      await _frame(tester);
      expect(fill(), isNot(idle));
      expect(tester.getRect(composer), original);
      expect(original.center.dx, closeTo(720, 0.5));
      for (final card in [
        find.byType(FlintHandoffCard).first,
        find.byType(FlintHandoffCard).last,
      ]) {
        expect(tester.getCenter(card).dx, closeTo(720, 0.5));
        expect(
          tester.getBottomLeft(card).dy,
          lessThan(tester.getTopLeft(_key('route-panel')).dy),
        );
      }
      final bubble = tester.getRect(_key('user-bubble-2'));
      expect(
        bubble.width,
        closeTo(tester.getSize(find.text('继续')).width + 28, 0.5),
      );
      expect(bubble.width, lessThan(85));
      _checkTree(tester);
      final effort = find.text('中');
      expect(effort, findsOneWidget);
      expect(
        tester.widget<Text>(effort).style?.fontFamilyFallback,
        FlintText.fallback,
      );
      final swap = find.text('互换规划 / 执行');
      expect(swap, findsOneWidget);
      expect(
        tester.getCenter(swap).dy,
        closeTo(tester.getCenter(find.text('规划 → 执行')).dy, 1.5),
      );
      expect(
        find.descendant(
          of: _key('swap-route'),
          matching: find.byType(CustomPaint),
        ),
        findsOneWidget,
      );
    });
  }
}
