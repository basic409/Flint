import 'package:flint/generated/protocol.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/budget_banner.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/git_panel.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/sidebar.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _executor = ModelRef(providerId: 'p', modelId: 'worker');
const _planner = ModelRef(providerId: 'p', modelId: 'plan');
const _settings = DesktopSettings(
  providers: [
    ProviderConfig(
      id: 'p',
      name: '本地',
      enabled: true,
      format: ByokFormat.openAiCompatible,
      baseUrl: '',
    ),
  ],
  models: [
    ModelConfig(
      providerId: 'p',
      modelId: 'worker',
      displayName: '执行模型',
      enabled: true,
      supportsReasoning: true,
      contextLimit: 100,
      multiplier: '1',
    ),
    ModelConfig(
      providerId: 'p',
      modelId: 'plan',
      displayName: '规划模型',
      enabled: true,
      contextLimit: 200,
      multiplier: '1',
    ),
  ],
  routing: RoleRouting(executor: _executor, planner: _planner),
  leftWidth: 240,
  rightWidth: 320,
);

Finder _key(String name) => find.byKey(ValueKey(name));
Finder _inside(Type type, Finder finder) =>
    find.descendant(of: find.byType(type), matching: finder);

Future<void> _frame(WidgetTester tester) async {
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 300));
  await tester.pump();
}

Future<SessionController> _open(
  WidgetTester tester,
  List<DesktopCommand> commands,
) async {
  await tester.binding.setSurfaceSize(const Size(1360, 900));
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(Brightness.light),
      home: FlintShell(
        dark: false,
        onToggleTheme: () {},
        command: (command) async {
          commands.add(command);
          return switch (command) {
            DesktopCommandSessions() => DesktopReplySessions(
              settings: _settings,
              workspaces: const [
                Workspace(workspaceId: 1, name: '本地项目', rootPath: 'project'),
              ],
              sessions: [
                ChatSession(
                  sessionId: 'a',
                  label: '当前会话',
                  after: WireU64('0'),
                  workspaceId: 1,
                  model: _executor,
                  planner: true,
                ),
                ChatSession(
                  sessionId: 'b',
                  label: '项目会话',
                  after: WireU64('0'),
                  workspaceId: 1,
                ),
              ],
            ),
            DesktopCommandGitBranches() => const DesktopReplyGitBranches(
              branches: [
                GitBranch(name: 'main', remote: false, current: true),
                GitBranch(name: 'topic', remote: false, current: false),
              ],
            ),
            _ => const DesktopReplyAccepted(),
          };
        },
      ),
    ),
  );
  await tester.pumpAndSettle();
  await tester.tap(find.text('当前会话'));
  await tester.pumpAndSettle();
  return tester.widget<FlintComposer>(find.byType(FlintComposer)).session!;
}

void _running(SessionController session) {
  session.synchronize(
    const HistoryPage(
      sessionId: 'a',
      turns: [
        HistoryTurn(
          number: 1,
          taskId: 'task',
          turnId: 'turn',
          userText: '整理项目',
          assistantText: '',
          artifacts: [],
          askState: AskState.streaming,
        ),
      ],
    ),
  );
}

void _emit(SessionController session, int sequence, Payload payload) {
  session.accept(
    EventDelta(
      eventId: 'e$sequence',
      sessionId: 'a',
      taskId: 'task',
      turnId: 'turn',
      sequence: WireU64('$sequence'),
      timestamp: WireU64('1000'),
      payload: payload,
    ),
  );
}

Future<void> _checkLock(
  WidgetTester tester,
  TestGesture mouse,
  Finder root,
  String action,
) async {
  final button = tester.widget<TextButton>(
    find.descendant(of: root, matching: find.byType(TextButton)),
  );
  expect(button.onPressed, isNull, reason: action);
  const disabled = {WidgetState.disabled};
  expect(
    button.style!.mouseCursor!.resolve(disabled),
    SystemMouseCursors.basic,
  );
  final color = button.style!.foregroundColor!.resolve(disabled)!;
  expect(color.a, lessThan(1));
  expect(
    color,
    FlintPalette.of(tester.element(root)).muted.withValues(alpha: 0.78),
  );
  final hint = runningHint(action);
  final tooltip = tester.widget<Tooltip>(
    find.descendant(of: root, matching: find.byType(Tooltip)),
  );
  expect(tooltip.message, hint);
  expect(tooltip.waitDuration, Duration.zero);
  await mouse.moveTo(tester.getCenter(root));
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 180));
  expect(find.text(hint, findRichText: true), findsOneWidget);
  await mouse.moveTo(Offset.zero);
  await _frame(tester);
}

void _flat(WidgetTester tester, Finder root) {
  final boxes = tester.widgetList<DecoratedBox>(
    find.descendant(of: root, matching: find.byType(DecoratedBox)),
  );
  expect(boxes, isNotEmpty);
  for (final box in boxes) {
    if (box.decoration case final BoxDecoration decoration) {
      expect(decoration.boxShadow, isNull);
      expect(decoration.gradient, isNull);
    }
  }
}

void main() {
  testWidgets(
    '/model uses the same planner and executor choices as the toolbar',
    (tester) async {
      final commands = <DesktopCommand>[];
      await _open(tester, commands);
      final input = _inside(FlintComposer, find.byType(TextField));
      await tester.enterText(input, '/model');
      await tester.pumpAndSettle();
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pumpAndSettle();
      expect(_key('model-0'), findsOneWidget);
      expect(find.text('本地 · 规划模型'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(tester.widget<TextField>(input).controller!.text, isEmpty);
      expect(
        commands.whereType<DesktopCommandSelectModel>().single.model?.modelId,
        'plan',
      );
      expect(commands.whereType<DesktopCommandSend>(), isEmpty);
    },
  );

  testWidgets('运行时关闭已打开的模型菜单，悬停说明原因，停止后恢复所有入口', (tester) async {
    final commands = <DesktopCommand>[];
    final session = await _open(tester, commands);
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: Offset.zero);
    addTearDown(mouse.removePointer);
    final menu = _key('composer-model');
    await tester.tap(menu);
    await tester.pumpAndSettle();
    expect(find.text('单独模型'), findsOneWidget);
    final before = tester.widget<FlintComposer>(find.byType(FlintComposer));
    _running(session);
    await _frame(tester);
    expect(find.text('单独模型'), findsNothing);
    expect(find.textContaining('点击右侧停止'), findsOneWidget);
    expect(
      tester.widget<FlintButton>(_key('composer-send')).onPressed,
      isNotNull,
    );
    expect(find.byTooltip('停止任务'), findsOneWidget);
    expect(
      find.descendant(
        of: menu,
        matching: find.byWidgetPredicate(
          (widget) => widget is FlintIcon && widget.glyph == FlintGlyph.lock,
        ),
      ),
      findsOneWidget,
    );
    for (final (root, action) in [
      (menu, '切换模型'),
      (find.byType(EffortPicker), '调整思考强度'),
      (_key('orchestrator-executor-badge'), '调整模型路由'),
      (_key('approval-mode-picker'), '切换协作模式'),
      (_key('composer-add-image'), '添加图片'),
    ]) {
      await _checkLock(tester, mouse, root, action);
    }
    before.onSelectModel(_executor);
    before.onToggleOrchestration(false);
    before.onSelectApprovalMode!(AgentMode.fullAuto);
    await tester.enterText(
      _inside(FlintComposer, find.byType(TextField)),
      '/mode',
    );
    await _frame(tester);
    await _checkLock(tester, mouse, _key('slash-mode'), '切换协作模式');
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await _frame(tester);
    expect(_key('mode-planner'), findsNothing);
    expect(before.controller.text, '/mode');
    await tester.enterText(
      _inside(FlintComposer, find.byType(TextField)),
      '/model',
    );
    await _frame(tester);
    await _checkLock(tester, mouse, _key('slash-model'), '切换模型');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await _frame(tester);
    expect(_key('model-0'), findsNothing);
    expect(before.controller.text, '/model');
    await tester.enterText(
      _inside(FlintComposer, find.byType(TextField)),
      '/compact',
    );
    await _frame(tester);
    await _checkLock(tester, mouse, _key('slash-compact'), '压缩上下文');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await _frame(tester);
    expect(before.controller.text, '/compact');
    await tester.tap(find.byType(FlintUsageButton));
    await _frame(tester);
    await _checkLock(tester, mouse, _key('compact-context'), '压缩上下文');
    await tester.tap(find.byType(FlintUsageButton));
    await _frame(tester);
    _emit(
      session,
      1,
      const PayloadUsageUpdated(
        usage: Usage(
          requestId: 'r',
          provider: 'p',
          model: 'worker',
          role: ModelRole.executor,
          contextUsed: 100,
          confidence: Confidence.reported,
        ),
      ),
    );
    await _frame(tester);
    expect(find.textContaining('执行模型 · '), findsOneWidget);
    await _checkLock(
      tester,
      mouse,
      _inside(
        FlintBudgetBanner,
        find.byWidgetPredicate(
          (widget) => widget is FlintButton && widget.label == '立即压缩',
        ),
      ),
      '压缩上下文',
    );
    _flat(tester, find.byType(FlintComposer));
    _flat(tester, find.byType(FlintBudgetBanner));
    expect(commands.whereType<DesktopCommandCompactContext>(), isEmpty);
    expect(commands.whereType<DesktopCommandSelectPlanner>(), isEmpty);
    expect(commands.whereType<DesktopCommandSelectModel>(), isEmpty);
    expect(commands.whereType<DesktopCommandSelectMode>(), isEmpty);
    _emit(
      session,
      2,
      const PayloadUsageUpdated(
        usage: Usage(
          requestId: 'plan',
          provider: 'p',
          model: 'plan',
          role: ModelRole.planner,
          contextUsed: 200,
          confidence: Confidence.reported,
        ),
      ),
    );
    await _frame(tester);
    expect(find.textContaining('规划模型 · '), findsOneWidget);
    _emit(
      session,
      3,
      const PayloadTaskStateChanged(state: TaskState.completed),
    );
    await tester.pumpAndSettle();
    for (final root in [
      menu,
      find.byType(EffortPicker),
      _key('approval-mode-picker'),
      _key('composer-add-image'),
      _key('slash-compact'),
    ]) {
      expect(
        tester
            .widget<TextButton>(
              find.descendant(of: root, matching: find.byType(TextButton)),
            )
            .onPressed,
        isNotNull,
      );
    }
    expect(find.byTooltip('停止任务'), findsNothing);
    await tester.tap(menu);
    await tester.pumpAndSettle();
    await tester.tap(find.text('本地 · 执行模型'));
    await tester.pumpAndSettle();
    expect(find.textContaining('规划模型 · '), findsNothing);
    expect(find.textContaining('上下文已用 100%'), findsOneWidget);
    expect(find.text('100 / 100'), findsOneWidget);
  });

  testWidgets('会话菜单和 Git 操作跟随同一项目中任务的开始与结束', (tester) async {
    final commands = <DesktopCommand>[];
    final session = await _open(tester, commands);
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: Offset.zero);
    addTearDown(mouse.removePointer);
    await tester.tap(_key('inspector-toggle'));
    await tester.pumpAndSettle();
    await tester.tap(_key('inspector-panel-picker'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Git · 分支与远端推送'));
    await tester.pumpAndSettle();
    final branch = _inside(FlintGitPanel, find.byType(FlintPopoverMenu));
    _running(session);
    await _frame(tester);
    await _checkLock(tester, mouse, branch, '切换分支');
    _flat(tester, find.byType(FlintGitPanel));
    await tester.tap(_inside(FlintSidebar, find.text('项目会话')));
    await _frame(tester);
    expect(tester.widget<FlintPopoverMenu>(branch).onSelected, isNull);
    expect(find.byTooltip('此项目有任务正在执行，停止或等待任务完成后可操作 Git'), findsWidgets);
    await tester.tap(
      _inside(FlintSidebar, find.text('当前会话')),
      buttons: kSecondaryMouseButton,
    );
    await _frame(tester);
    Finder row(String label) =>
        find.byWidgetPredicate((w) => w is FlintButton && w.label == label);
    await _checkLock(tester, mouse, row('删除会话'), '删除会话');
    _flat(tester, find.byType(FlintSidebar));
    await _checkLock(tester, mouse, row('导出会话'), '导出会话');
    await tester.tap(find.text('导出会话'));
    await _frame(tester);
    expect(commands.whereType<DesktopCommandExportSession>(), isEmpty);
    await tester.tap(find.text('删除会话'));
    await _frame(tester);
    expect(find.text('确认删除'), findsNothing);
    _emit(
      session,
      1,
      const PayloadTaskStateChanged(state: TaskState.completed),
    );
    await tester.pumpAndSettle();
    expect(tester.widget<FlintPopoverMenu>(branch).onSelected, isNotNull);
    await tester.tap(find.text('删除会话'));
    await tester.pumpAndSettle();
    expect(find.text('确认删除'), findsOneWidget);
    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
    expect(commands.whereType<DesktopCommandDeleteSession>(), isEmpty);
    expect(commands.whereType<DesktopCommandGitSwitchBranch>(), isEmpty);
  });
}
