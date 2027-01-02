import 'dart:async';

import 'package:flint/budget_monitor.dart';
import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/budget_banner.dart';
import 'package:flint/ui/choice_prompt.dart';
import 'package:flint/ui/git_panel.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/runtime_env_panel.dart';
import 'package:flint/ui/session_export.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _workspace = Workspace(workspaceId: 1, name: '本地项目', rootPath: 'project');
const _config = DesktopSettings(
  providers: [
    ProviderConfig(
      id: 'p',
      name: '本地推理服务',
      enabled: true,
      format: ByokFormat.openAiCompatible,
      baseUrl: 'local',
    ),
  ],
  models: [
    ModelConfig(
      providerId: 'p',
      modelId: 'model',
      displayName: '执行模型',
      enabled: true,
      multiplier: '1',
    ),
  ],
  routing: RoleRouting(
    executor: ModelRef(providerId: 'p', modelId: 'model'),
  ),
  leftWidth: 248,
  rightWidth: 320,
);

Widget _settings({
  required Future<DesktopReply> Function(DesktopCommand) command,
  VoidCallback? close,
  bool dark = false,
}) => FlintSettings(
  settings: _config,
  dark: dark,
  workspaces: const [_workspace],
  activeWorkspaceId: 1,
  onToggleTheme: () {},
  onClose: close ?? () {},
  onSettingsUpdated: (_) {},
  onCommand: command,
  reviewCommand: command,
);

Future<void> _show(
  WidgetTester tester,
  Widget child, {
  Size size = const Size(560, 640),
  Brightness brightness = Brightness.light,
}) async {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = size;
  addTearDown(tester.view.resetDevicePixelRatio);
  addTearDown(tester.view.resetPhysicalSize);
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(brightness),
      home: Scaffold(body: child),
    ),
  );
  await tester.pumpAndSettle();
}

Finder _button(String label) => find.widgetWithText(FlintButton, label);
Finder _key(String key) => find.byKey(ValueKey(key));
Finder _field(String hint) => find.byWidgetPredicate(
  (w) => w is TextField && (w.decoration?.hintText?.contains(hint) ?? false),
);

Future<void> _tap(WidgetTester tester, Finder target) async {
  await tester.ensureVisible(target);
  await tester.pumpAndSettle();
  await tester.tap(target);
  await tester.pumpAndSettle();
  expect(tester.takeException(), isNull);
}

void _flat(WidgetTester tester, Finder root) {
  final strokes = find.descendant(
    of: root,
    matching: find.byWidgetPredicate((w) {
      if (w is! ColoredBox || w.child is! SizedBox) return false;
      final child = w.child! as SizedBox;
      return child.height == 1 || child.width == 1;
    }),
  );
  expect(strokes, findsNothing);
  final boxes = tester.widgetList<DecoratedBox>(
    find.descendant(of: root, matching: find.byType(DecoratedBox)),
  );
  expect(boxes, isNotEmpty);
  for (final box in boxes) {
    if (box.decoration case final BoxDecoration decoration) {
      if (box.position == DecorationPosition.background) {
        expect(decoration.border, isNull);
      }
      expect(decoration.boxShadow ?? [], isEmpty);
      expect(decoration.gradient, isNull);
      if (decoration.color case final color?) {
        expect(color.r, color.g);
        expect(color.g, color.b);
      }
    }
  }
  expect(tester.takeException(), isNull);
}

void _action(
  WidgetTester tester,
  String label,
  double height, {
  bool primary = false,
}) {
  final button = _button(label);
  expect(tester.getSize(button).height, height);
  expect(tester.widget<FlintButton>(button).primary, primary);
  expect(
    find.descendant(of: button, matching: find.byType(FlintFocusRing)),
    findsOneWidget,
  );
  expect(
    tester.renderObject<RenderParagraph>(find.text(label)).didExceedMaxLines,
    isFalse,
  );
}

void _mono(WidgetTester tester, String value) {
  final data = tester.widget<Text>(find.text(value).last);
  expect(data.style?.fontFamily, FlintText.mono);
  expect(data.maxLines, isNull);
}

const _options = [
  AiChoiceOption(key: 'A', title: '保留草稿', description: '仅保存到本机'),
  AiChoiceOption(key: 'B', title: '显示摘要'),
];

void main() {
  for (final brightness in Brightness.values) {
    testWidgets('设置表单在紧凑窗口保留字段与操作，切换宽度不丢草稿 $brightness', (tester) async {
      await _show(
        tester,
        _settings(
          dark: brightness == Brightness.dark,
          command: (_) async => const DesktopReplyAccepted(),
        ),
        brightness: brightness,
        size: const Size(320, 560),
      );
      _action(tester, '添加厂商', 32, primary: true);
      await _tap(tester, _button('添加厂商'));
      final name = _field('DeepSeek');
      await tester.enterText(name, '本地草稿');
      await tester.pumpAndSettle();
      expect(
        tester.getRect(name).top,
        greaterThan(tester.getRect(find.text('名称')).bottom),
      );
      _action(tester, '保存厂商', 36, primary: true);
      _action(tester, '取消', 36);
      expect(tester.widget<FlintButton>(_button('取消')).tonal, isTrue);
      _flat(tester, find.byType(FlintSettings));
      tester.view.physicalSize = const Size(960, 720);
      await tester.pumpAndSettle();
      expect(find.text('本地草稿'), findsOneWidget);
      expect(
        tester.getRect(name).left,
        greaterThan(tester.getRect(find.text('名称')).right),
      );
      await _tap(tester, _button('取消'));
      final trash = find.ancestor(
        of: find.byTooltip('删除厂商'),
        matching: find.byType(FlintButton),
      );
      expect(tester.widget<FlintButton>(trash).danger, isTrue);
      await _tap(tester, find.text('模型与费率'));
      await _tap(tester, _button('添加模型'));
      final toggle = find
          .ancestor(of: find.text('自定义单价与倍率'), matching: find.byType(Row))
          .first;
      await _tap(
        tester,
        find.descendant(of: toggle, matching: find.byType(FlintSwitch)),
      );
      tester.view.physicalSize = const Size(560, 620);
      await tester.pumpAndSettle();
      final read = _field('缓存读');
      final write = _field('缓存写');
      expect(tester.getSize(read).width, greaterThanOrEqualTo(160));
      expect(
        tester.getRect(write).top,
        greaterThan(tester.getRect(read).bottom),
      );
      _action(tester, '保存模型', 36, primary: true);
      _flat(tester, find.byType(FlintSettings));
      await _tap(tester, find.text('常规与快捷键'));
      _flat(tester, find.byType(FlintSettings));
      _action(tester, '保存快捷键', 36, primary: true);
    });

    testWidgets('窄窗运行环境切换保留完整标签和标准操作 $brightness', (tester) async {
      await _show(
        tester,
        SingleChildScrollView(
          child: RuntimeEnvPanel(
            workspace: _workspace,
            onCommand: (_) async => const DesktopReplyWorkspaceRuntimeEnv(
              workspaceId: 1,
              env: WorkspaceRuntimeEnvNative(),
            ),
          ),
        ),
        brightness: brightness,
        size: const Size(288, 480),
      );
      expect(
        tester.widget<FlintPillTabs>(find.byType(FlintPillTabs)).vertical,
        isTrue,
      );
      await _tap(tester, find.text('Docker 容器'));
      expect(find.byType(FlintSwitch), findsNWidgets(2));
      expect(tester.getSize(_field('ubuntu')).height, 36);
      _action(tester, '保存运行环境', 36, primary: true);
      _flat(tester, find.byType(RuntimeEnvPanel));
    });

    testWidgets('费用横幅与确认保留未定价提示，无装饰边框 $brightness', (tester) async {
      final alert = evaluateBudgetAlert(
        budget: BudgetConfig(sessionBudgetUsdMicros: WireU64('1000000')),
        summary: BudgetSummary(
          sessionUsdMicros: WireU64('900000'),
          dailyUsdMicros: WireU64('900000'),
          sessionHasUnknownCost: true,
          dailyHasUnknownCost: true,
        ),
      );
      await _show(
        tester,
        FlintBudgetBanner(alert: alert, onDismiss: () {}),
        size: const Size(264, 360),
        brightness: brightness,
      );
      expect(find.textContaining('已知费用 0.9 美元'), findsOneWidget);
      expect(find.textContaining('含未定价请求'), findsOneWidget);
      _mono(tester, alert.subtitle);
      _flat(tester, find.byType(FlintBudgetBanner));
      final answer = FlintNextTurnBudgetDialog.show(
        context: tester.element(find.byType(Scaffold)),
        alert: alert,
      );
      await tester.pumpAndSettle();
      final dialog = tester.widget<Dialog>(find.byType(Dialog));
      expect(
        (dialog.shape! as RoundedRectangleBorder).side.style,
        BorderStyle.none,
      );
      expect(dialog.elevation, 0);
      _mono(tester, alert.subtitle);
      _action(tester, '继续发送', 36, primary: true);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(await answer, isFalse);
      for (final action in ['取消', '继续发送']) {
        final decision = FlintNextTurnBudgetDialog.show(
          context: tester.element(find.byType(Scaffold)),
          alert: alert,
        );
        await tester.pumpAndSettle();
        await _tap(tester, _button(action));
        expect(await decision, action == '继续发送');
      }
    });
  }

  testWidgets('单选可键盘发送、独立填入和收起，长参数保持完整', (tester) async {
    final sent = <String>[];
    final filled = <String>[];
    var dismissed = 0;
    final detail = '本地项目/子目录/' * 14;
    await _show(
      tester,
      Center(
        child: FlintChoicePopupCard(
          choice: AiChoicePrompt(
            prompt: '选择下一步',
            options: [
              ..._options,
              AiChoiceOption(key: 'C', title: '核对路径', description: detail),
            ],
          ),
          onSelect: sent.add,
          onFill: filled.add,
          onDismiss: () => dismissed++,
        ),
      ),
      size: const Size(320, 460),
    );
    final popup = _key('ai-choice-popup');
    expect(tester.getSize(popup).height, lessThan(240));
    _mono(tester, detail);
    _flat(tester, popup);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(sent, [_options.first.replyText]);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pumpAndSettle();
    final focusRing = find.descendant(
      of: _button('填入').first,
      matching: find.byWidgetPredicate(
        (w) =>
            w is DecoratedBox &&
            w.position == DecorationPosition.foreground &&
            w.decoration is BoxDecoration &&
            (w.decoration as BoxDecoration).border != null,
      ),
    );
    expect(focusRing, findsOneWidget);
    await _tap(tester, _button('填入').first);
    expect(focusRing, findsNothing);
    expect(filled, sent);
    expect(sent, hasLength(1));
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(dismissed, 1);
  });

  testWidgets('多选保留原顺序，未选时禁用，切换问题清空选择', (tester) async {
    final sent = <String>[];
    Widget card(String text) => FlintChoicePopupCard(
      choice: AiChoicePrompt(
        prompt: text,
        options: _options,
        allowMultiple: true,
      ),
      onSelect: sent.add,
      onFill: (_) {},
      onDismiss: () {},
    );
    await _show(tester, Center(child: card('选择操作')));
    final send = _key('ai-choice-send-multi');
    expect(tester.widget<FlintButton>(send).onPressed, isNull);
    await _tap(tester, _key('ai-choice-opt-B'));
    await _tap(tester, _key('ai-choice-opt-A'));
    expect(tester.widget<FlintButton>(send).primary, isTrue);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(sent, [_options.map((option) => option.replyText).join('\n')]);
    await _show(tester, Center(child: card('重新选择')));
    expect(tester.widget<FlintButton>(send).onPressed, isNull);
    await tester.sendKeyEvent(LogicalKeyboardKey.space);
    await tester.pumpAndSettle();
    expect(tester.widget<FlintButton>(send).onPressed, isNotNull);
    await _tap(tester, _button('清空'));
    expect(tester.widget<FlintButton>(send).onPressed, isNull);
  });

  testWidgets('审批卡不抢占编辑焦点，切换到拒绝按钮时回车只拒绝', (tester) async {
    var accepted = 0;
    var rejected = 0;
    final visible = ValueNotifier(false);
    addTearDown(visible.dispose);
    await _show(
      tester,
      Column(
        children: [
          const TextField(autofocus: true),
          ValueListenableBuilder(
            valueListenable: visible,
            builder: (context, show, _) => show
                ? FlintDecisionCard(
                    title: '待审批',
                    details: const [('目标', '本地项目')],
                    risk: '替换本地文件',
                    confirmLabel: '批准执行',
                    onConfirm: () => accepted++,
                    onReject: () => rejected++,
                  )
                : const SizedBox.shrink(),
          ),
        ],
      ),
    );
    visible.value = true;
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect((accepted, rejected), (0, 0));
    final reject = find.descendant(
      of: _button('拒绝'),
      matching: find.byType(TextButton),
    );
    Focus.of(tester.element(find.text('拒绝'))).requestFocus();
    await tester.pumpAndSettle();
    expect(reject, findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect((accepted, rejected), (0, 1));
  });

  for (final blocked in [true, false]) {
    testWidgets('Git 审批展示真实参数，拦截重复提交及忙碌期间确认 blocked=$blocked', (tester) async {
      final replies = <DesktopCommandResolveGit>[];
      final resolving = Completer<DesktopReply>();
      final running = ValueNotifier(false);
      addTearDown(running.dispose);
      final target = 'work/${'long-branch-' * 4}';
      Future<DesktopReply> command(DesktopCommand cmd) async {
        switch (cmd) {
          case DesktopCommandGitBranches():
            return const DesktopReplyGitBranches(
              branches: [
                GitBranch(
                  name: 'main',
                  remote: false,
                  current: true,
                  ahead: 23,
                  behind: 2,
                ),
              ],
            );
          case DesktopCommandGitRemotes():
            return const DesktopReplyGitRemotes(
              remotes: [GitRemote(name: 'origin', url: 'local')],
            );
          case DesktopCommandGitPush():
            return DesktopReplyGitApproval(
              requestId: 'git-review',
              operation: 'git_push',
              target: target,
              arguments: const ['origin', 'main'],
              impact: '更新目标分支',
              risk: '将发布本地提交',
              expiresAtMs: WireU64('9999999999999'),
              commits: const [GitCommit(hash: 'abcd12345678', subject: '本地改动')],
            );
          case DesktopCommandResolveGit():
            replies.add(cmd);
            return resolving.future;
          default:
            throw StateError('Unexpected command');
        }
      }

      await _show(
        tester,
        ValueListenableBuilder(
          valueListenable: running,
          builder: (_, busy, _) => FlintGitPanel(
            workspace: _workspace,
            session: null,
            command: command,
            workspaceRunning: busy,
          ),
        ),
        size: const Size(304, 520),
      );
      _mono(tester, '↑23 ↓2');
      await _tap(tester, _button('推送分支'));
      await _tap(tester, _button('发起推送审批'));
      _flat(tester, find.byType(FlintDecisionCard));
      _mono(tester, target);
      _mono(tester, 'origin · main');
      _mono(tester, '更新目标分支');
      _mono(tester, 'abcd1234  本地改动');
      expect(tester.widget<FlintButton>(_button('新建分支')).onPressed, isNull);
      running.value = blocked;
      await tester.pumpAndSettle();
      _action(tester, '批准执行', 36, primary: true);
      await tester.sendKeyDownEvent(LogicalKeyboardKey.enter);
      await tester.sendKeyRepeatEvent(LogicalKeyboardKey.enter);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      if (blocked) {
        expect(replies, isEmpty);
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
      }
      expect(replies.single.requestId, 'git-review');
      expect(replies.single.approved, !blocked);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      expect(replies, hasLength(1));
      resolving.complete(const DesktopReplyAccepted());
      await tester.pumpAndSettle();
      expect(find.byType(FlintDecisionCard), findsNothing);
    });
  }

  testWidgets('MCP 延迟等宽，审批使用服务端快照，Esc 拒绝且保留设置', (tester) async {
    final answers = <DesktopCommandResolveMcp>[];
    var closed = false;
    Future<DesktopReply> command(DesktopCommand cmd) async {
      switch (cmd) {
        case DesktopCommandMcpServers():
          return const DesktopReplyMcpServers(
            servers: [
              McpServer(
                id: 'docs',
                program: 'local',
                arguments: [],
                readOnly: true,
              ),
            ],
          );
        case DesktopCommandInspectMcpServer():
          return const DesktopReplyMcpServerHealth(
            health: McpServerHealth(
              id: 'docs',
              status: McpServerStatus.online,
              latencyMs: 123,
              tools: [
                McpToolInfo(enabled: true, name: 'read', description: '本地查询'),
              ],
            ),
          );
        case DesktopCommandRegisterMcp():
          return DesktopReplyMcpApproval(
            requestId: 'mcp-review',
            server: const McpServer(
              id: 'preview',
              program: 'resolved',
              workspaceId: 1,
              arguments: ['--stdio'],
              readOnly: true,
            ),
            digest: 'abc123',
            risk: '将在本机运行',
            expiresAtMs: WireU64('9999999999999'),
          );
        case DesktopCommandResolveMcp():
          answers.add(cmd);
          return const DesktopReplyAccepted();
        default:
          throw StateError('Unexpected command');
      }
    }

    await _show(
      tester,
      _settings(command: command, close: () => closed = true),
      size: const Size(560, 720),
    );
    await _tap(tester, find.text('MCP 服务'));
    await _tap(tester, _button('测试连接'));
    _mono(tester, '123 毫秒');
    await _tap(tester, _button('工具列表'));
    expect(find.text('本地查询'), findsOneWidget);
    _flat(tester, find.byType(FlintSettings));
    await _tap(tester, _button('添加服务'));
    await tester.enterText(_field('docs-helper'), 'draft');
    await tester.enterText(_field('本地绝对路径'), 'draft-program');
    await _tap(tester, _button('发起审批登记'));
    _mono(tester, 'resolved');
    _mono(tester, '--stdio');
    _mono(tester, 'abc123');
    _mono(tester, '本地项目');
    _action(tester, '批准登记', 36, primary: true);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(closed, isFalse);
    expect(answers.single.approved, isFalse);
    expect(answers.single.requestId, 'mcp-review');
    expect(find.text('draft-program'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(closed, isTrue);
  });

  testWidgets('导出弹窗窄屏保留预览与两项操作，取消选择不产生文件', (tester) async {
    await _show(tester, const SizedBox.shrink(), size: const Size(304, 420));
    var attempts = 0;
    final done = showSessionExportDialog(
      context: tester.element(find.byType(Scaffold)),
      sessionId: 'test',
      command: (_) async => const DesktopReplyExported(
        through: 1,
        content: '{"session_id":"test","title":"会话","turns":[{"turn_no":1,"user":"问题","assistant":"回答","tools":[]}]}',
      ),
      pickDirectory: () async {
        attempts++;
        return null;
      },
    );
    await tester.pumpAndSettle();
    final preview = _key('session-export-preview');
    final modal = find
        .ancestor(of: preview, matching: find.byType(Material))
        .first;
    final surface = tester.widget<Material>(modal);
    expect(surface.elevation, 0);
    expect(
      (surface.shape! as RoundedRectangleBorder).side.style,
      BorderStyle.none,
    );
    _flat(tester, modal);
    expect(tester.widget<Text>(preview).style?.fontFamily, FlintText.mono);
    _action(tester, '保存到文件夹', 36);
    _action(tester, '复制到剪贴板', 36, primary: true);
    await _tap(tester, _button('保存到文件夹'));
    expect(attempts, 1);
    expect(find.textContaining('已保存为'), findsNothing);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    await done;
    expect(preview, findsNothing);
  });

  testWidgets('切换项目后不再显示旧项目的迟到审批或草稿', (tester) async {
    final pending = Completer<DesktopReply>();
    final active = ValueNotifier(_workspace);
    addTearDown(active.dispose);
    var proposals = 0;
    Future<DesktopReply> command(DesktopCommand command) async {
      switch (command) {
        case DesktopCommandGitBranches():
          return const DesktopReplyGitBranches(branches: []);
        case DesktopCommandGitRemotes():
          return const DesktopReplyGitRemotes(remotes: []);
        case DesktopCommandGitSwitchBranch():
          proposals++;
          return pending.future;
        default:
          throw StateError('Unexpected command');
      }
    }

    await _show(
      tester,
      ValueListenableBuilder(
        valueListenable: active,
        builder: (_, workspace, _) => FlintGitPanel(
          workspace: workspace,
          session: null,
          command: command,
        ),
      ),
    );
    await _tap(tester, _button('新建分支'));
    await tester.enterText(_field('新分支名称'), 'draft-branch');
    await _tap(tester, _button('创建并切换'));
    expect(proposals, 1);
    active.value = const Workspace(
      workspaceId: 2,
      name: '新项目',
      rootPath: 'new',
    );
    await tester.pumpAndSettle();
    pending.complete(
      DesktopReplyGitApproval(
        requestId: 'previous',
        operation: 'git_switch_branch',
        target: 'draft-branch',
        arguments: const [],
        impact: '切换本地分支',
        risk: '文件将更新',
        expiresAtMs: WireU64('9999999999999'),
        commits: const [],
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('新项目'), findsOneWidget);
    expect(find.byType(FlintDecisionCard), findsNothing);
    await _tap(tester, _button('新建分支'));
    expect(find.text('draft-branch'), findsNothing);
  });

  testWidgets('工作树增删列等宽，长分支与大数字在窄面板内可读', (tester) async {
    final session = SessionController(
      '项目',
      SessionFeed(HistoryPipe.desktop, SessionCursor(sessionId: 'sample')),
    );
    addTearDown(session.dispose);
    session.synchronize(
      const HistoryPage(
        sessionId: 'sample',
        turns: [
          HistoryTurn(
            number: 1,
            userText: '问题',
            assistantText: '答复',
            taskId: 'task',
            turnId: 'turn',
            artifacts: [],
          ),
        ],
      ),
    );
    session.head!.worktree = const PayloadWorktreeUpdated(
      path: 'local',
      branch: 'task-branch',
      dirty: true,
    );
    await _show(
      tester,
      FlintGitPanel(
        workspace: _workspace,
        session: session,
        command: (cmd) async => switch (cmd) {
          DesktopCommandGitBranches() => const DesktopReplyGitBranches(
            branches: [
              GitBranch(
                name: 'main',
                remote: false,
                current: true,
                ahead: 9999,
                behind: 123,
              ),
            ],
          ),
          DesktopCommandGitRemotes() => const DesktopReplyGitRemotes(
            remotes: [],
          ),
          DesktopCommandWorktreeSummary() => DesktopReplyWorktreeSummary(
            sessionId: 'sample',
            turnId: 'turn',
            branch: 'feature-' * 7,
            baseCommit: 'abcd0123456',
            head: 'ff012345678',
            commits: const [],
            filesChanged: 654,
            insertions: 123456,
            deletions: 987,
            untracked: 0,
            dirty: true,
            canFastForward: false,
          ),
          _ => throw StateError('Unexpected command'),
        },
      ),
      size: const Size(276, 740),
    );
    _mono(tester, '+123456');
    _mono(tester, '-987');
    _mono(tester, '↑9999 ↓123');
    expect(
      tester.getCenter(find.text('+123456')).dy,
      tester.getCenter(find.text('-987')).dy,
    );
    _action(tester, '提交', 36, primary: true);
    _flat(tester, find.byType(FlintGitPanel));
  });

  testWidgets('紧凑导航可筛选分类，未定价且无已知金额时显示费用未知', (tester) async {
    await _show(
      tester,
      _settings(
        command: (cmd) async {
          if (cmd is! DesktopCommandGetBudgetSummary) {
            throw StateError('Unexpected command');
          }
          return DesktopReplyBudgetSummary(
            summary: BudgetSummary(
              sessionUsdMicros: WireU64('0'),
              dailyUsdMicros: WireU64('0'),
              sessionHasUnknownCost: false,
              dailyHasUnknownCost: true,
            ),
          );
        },
      ),
      size: const Size(288, 520),
    );
    final search = _field('搜索设置');
    await tester.enterText(search, '预算');
    await tester.pumpAndSettle();
    await _tap(tester, _button('匹配 1 项'));
    await _tap(tester, find.text('预算与上下文'));
    expect(find.text('费用未知'), findsOneWidget);
    expect(find.text('含未定价请求，仅统计已知费用'), findsOneWidget);
    expect(tester.widget<TextField>(search).controller!.text, isEmpty);
    _action(tester, '保存预算', 36, primary: true);
    _flat(tester, find.byType(FlintSettings));
  });

  testWidgets('长审批详情可独立滚动，确认前完整展示风险，修饰键不触发决策', (tester) async {
    var confirm = 0;
    var cancel = 0;
    final commits = List.generate(80, (i) => 'commit-$i').join('\n');
    await _show(
      tester,
      Align(
        alignment: Alignment.topCenter,
        child: FlintDecisionCard(
          title: '待审批 · 合并',
          details: [('目标', 'main'), ('涉及提交', commits)],
          risk: '将应用这些提交中的变更与删除',
          confirmLabel: '批准执行',
          onConfirm: () => confirm++,
          onReject: () => cancel++,
        ),
      ),
      size: const Size(272, 480),
    );
    _mono(tester, commits);
    final warning = find.textContaining('变更与删除');
    expect(warning.hitTestable(), findsOneWidget);
    final action = _button('批准执行');
    final before = tester.getRect(action);
    expect(action.hitTestable(), findsOneWidget);
    final details = find.ancestor(
      of: find.text(commits),
      matching: find.byType(SingleChildScrollView),
    );
    await tester.drag(details, const Offset(0, -120));
    await tester.pumpAndSettle();
    expect(tester.getRect(action), before);
    expect(warning.hitTestable(), findsOneWidget);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    expect((confirm, cancel), (0, 0));
    await tester.sendKeyEvent(LogicalKeyboardKey.numpadEnter);
    await tester.pumpAndSettle();
    expect((confirm, cancel), (1, 0));
  });

  testWidgets('多选可滚动长列表，发送操作保持可见', (tester) async {
    final options = [
      for (var i = 1; i <= 6; i++)
        AiChoiceOption(key: '$i', title: '选项 $i', description: '描述' * 24),
    ];
    final sent = <String>[];
    await _show(
      tester,
      Center(
        child: FlintChoicePopupCard(
          choice: AiChoicePrompt(
            prompt: '请选择',
            allowMultiple: true,
            options: options,
          ),
          onSelect: sent.add,
          onFill: (_) {},
          onDismiss: () {},
        ),
      ),
      size: const Size(304, 440),
    );
    final send = _key('ai-choice-send-multi');
    await _tap(tester, _key('ai-choice-opt-1'));
    expect(send.hitTestable(), findsOneWidget);
    await _tap(tester, _key('ai-choice-opt-6'));
    expect(send.hitTestable(), findsOneWidget);
    await _tap(tester, send);
    expect(
      sent.single,
      [options.first.replyText, options.last.replyText].join('\n'),
    );
  });
}
