import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/budget_banner.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 's6_cli_engines_test.dart' show engine, pump, settings, tap;
import 'visual_matchers.dart';

const other = CliEngineProfile(
  id: 'second',
  name: 'Claude Code',
  kind: CliEngineKind.claudeCode,
  program: 'claude',
  enabled: true,
);

DesktopSettings catalog(
  RoleRouting routing, {
  bool byok = true,
  BudgetConfig budget = const BudgetConfig(),
}) {
  final base = settings([engine, other], byok: byok);
  return DesktopSettings(
    cliEngines: base.cliEngines,
    budget: budget,
    models: base.models,
    providers: base.providers,
    routing: routing,
    leftWidth: base.leftWidth,
    rightWidth: base.rightWidth,
  );
}

void expectPalette(WidgetTester tester, Finder root, {bool highRisk = false}) {
  final p = FlintPalette.of(tester.element(root));
  Iterable<T> descendants<T extends Widget>() =>
      tester.widgetList<T>(find.descendant(of: root, matching: find.byType(T)));
  void checkColor(Color? color, Color riskColor) {
    if (color == null || color.a == 0) return;
    expect(color, highRisk ? anyOf(isCoolNeutral, riskColor) : isCoolNeutral);
  }

  expect(descendants<DecoratedBox>(), isNotEmpty);
  if (highRisk) {
    final surface =
        descendants<DecoratedBox>().first.decoration as BoxDecoration;
    expect(surface.color, p.dangerBg);
    expect(surface.border, p.hairline);
    expect(
      descendants<FlintIcon>().map((icon) => icon.color),
      contains(p.dangerFg),
    );
  }
  for (final box in descendants<DecoratedBox>()) {
    if (box.decoration case final BoxDecoration decoration) {
      expect(decoration.boxShadow, isNull);
      expect(decoration.gradient, isNull);
      checkColor(decoration.color, p.dangerBg);
      expect(
        decoration.border,
        anyOf(
          isNull,
          p.hairline,
          Border(right: BorderSide(color: p.divider)),
          Border(bottom: BorderSide(color: p.divider)),
        ),
      );
    }
  }
  for (final text in descendants<Text>()) {
    checkColor(text.style?.color, p.dangerFg);
  }
  for (final icon in descendants<FlintIcon>()) {
    checkColor(icon.color, p.dangerFg);
  }
  for (final region in descendants<MouseRegion>()) {
    expect(region.cursor, isDesktopCursor);
  }
}

void main() {
  const api = ModelRef(providerId: 'p', modelId: 'one');
  for (final (label, route) in [
    ('API → CLI', const RoleRouting(planner: api, executorCli: 'second')),
    ('CLI → API', const RoleRouting(plannerCli: 'first', executor: api)),
    (
      'CLI → CLI',
      const RoleRouting(plannerCli: 'first', executorCli: 'second'),
    ),
  ]) {
    testWidgets('$label 恢复编排后按已知费用确认，取消保留草稿，确认只发送一次', (tester) async {
      final calls = <DesktopCommand>[];
      final saved = catalog(
        route,
        budget: BudgetConfig(sessionBudgetUsdMicros: WireU64('100')),
      );
      await pump(
        tester,
        FlintShell(
          dark: false,
          onToggleTheme: () {},
          command: (cmd) async {
            calls.add(cmd);
            if (cmd is DesktopCommandSessions) {
              return DesktopReplySessions(
                settings: DesktopSettings.fromJson(saved.toJson()),
                sessions: [
                  ChatSession(
                    sessionId: 's',
                    label: '已恢复',
                    after: WireU64('0'),
                    planner: true,
                  ),
                ],
              );
            }
            if (cmd is DesktopCommandGetBudgetSummary) {
              return DesktopReplyBudgetSummary(
                sessionId: cmd.sessionId,
                summary: BudgetSummary(
                  sessionUsdMicros: WireU64(cmd.sessionId == 's' ? '100' : '0'),
                  sessionHasUnknownCost: cmd.sessionId == 's',
                  dailyUsdMicros: WireU64('150'),
                  dailyHasUnknownCost: true,
                ),
              );
            }
            return const DesktopReplyAccepted();
          },
        ),
      );
      await tap(tester, find.text('已恢复'));
      final composer = find.byType(FlintComposer);
      expect(tester.widget<FlintComposer>(composer).orchestrating, isTrue);
      final input = find.descendant(
        of: composer,
        matching: find.byType(TextField),
      );
      await tester.enterText(input, '核对费用');
      await tester.pumpAndSettle();
      for (final choice in ['取消', '继续发送']) {
        calls.clear();
        await tap(tester, find.byKey(const ValueKey('composer-send')));
        final dialog = find.byType(FlintNextTurnBudgetDialog);
        expect(dialog, findsOneWidget);
        expect(
          find.descendant(of: dialog, matching: find.textContaining('含未定价请求')),
          findsOneWidget,
        );
        expect(
          calls.whereType<DesktopCommandGetBudgetSummary>().last.sessionId,
          's',
        );
        expect(calls.whereType<DesktopCommandSend>(), isEmpty);
        await tap(tester, find.text(choice));
        expect(calls.whereType<DesktopCommandSendCli>(), isEmpty);
        expect(calls.whereType<DesktopCommandControl>(), isEmpty);
        if (choice == '取消') {
          expect(tester.widget<TextField>(input).controller!.text, '核对费用');
          expect(calls.whereType<DesktopCommandSend>(), isEmpty);
        } else {
          final send = calls.whereType<DesktopCommandSend>().single;
          expect(send.role, ModelRole.planner);
          expect(send.sessionId, 's');
          expect(send.prompt, '核对费用');
        }
      }
    });
  }

  for (final brightness in Brightness.values) {
    testWidgets('本地 CLI 设置和编排路由沿用冷中性色板 $brightness', (tester) async {
      await tester.binding.setSurfaceSize(const Size(1280, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(brightness),
          home: Scaffold(
            body: FlintSettings(
              settings: catalog(
                const RoleRouting(plannerCli: 'first', executorCli: 'second'),
              ),
              dark: brightness == Brightness.dark,
              onToggleTheme: () {},
              onClose: () {},
              onSettingsUpdated: (_) {},
              onCommand: (_) async => const DesktopReplyAccepted(),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      await tap(tester, find.text('本地 CLI 引擎'));
      expect(find.text('我的引擎'), findsOneWidget);
      expectPalette(tester, find.byType(FlintSettings));
      await tap(tester, find.text('角色编排'));
      expect(find.text('规划：Codex → 执行：Claude Code'), findsOneWidget);
      expectPalette(tester, find.byType(FlintSettings));
    });
  }

  testWidgets('紧凑窗口可依次打开各设置页，切换后仍显示跨引擎路由', (tester) async {
    final commands = <DesktopCommand>[];
    await pump(
      tester,
      FlintSettings(
        settings: catalog(
          const RoleRouting(plannerCli: 'first', executor: api),
        ),
        dark: false,
        onToggleTheme: () {},
        onClose: () {},
        onSettingsUpdated: (_) {},
        onCommand: (command) async {
          commands.add(command);
          return switch (command) {
            DesktopCommandMcpServers() => const DesktopReplyMcpServers(
              servers: [],
            ),
            _ => const DesktopReplyAccepted(),
          };
        },
      ),
    );
    await tester.binding.setSurfaceSize(const Size(960, 540));
    await tester.pumpAndSettle();
    for (final (label, content) in [
      ('角色编排', '规划：Codex → 执行：One'),
      ('技能与 MCP', '本地技能'),
      ('MCP 服务', '尚未登记任何 MCP 服务'),
      ('提示模板', '新增模板'),
      ('工作区', '尚未选择工作区'),
      ('项目记忆', '请先在当前会话中选择工作区，再管理项目记忆。'),
      ('项目验证', '任务结束前验证'),
      ('模型与厂商', '添加厂商'),
      ('本地 CLI 引擎', '探测本机 CLI'),
      ('通用', '暗色外观'),
      ('角色编排', '规划：Codex → 执行：One'),
    ]) {
      await tap(tester, find.text(label));
      expect(tester.takeException(), isNull, reason: label);
      expect(find.text(content), findsOneWidget, reason: label);
    }
    expect(commands.whereType<DesktopCommandMcpServers>(), hasLength(1));
    expect(commands.whereType<DesktopCommandGetBudgetSummary>(), isEmpty);
    expect(commands.whereType<DesktopCommandSetRouting>(), isEmpty);
  });

  testWidgets('三个角色可在两组引擎间切换并独立保存，兼容旧配置', (tester) async {
    var current = catalog(
      RoleRouting.fromJson({
        'executor': {'provider_id': 'p', 'model_id': 'one'},
      }),
    );
    final saved = <RoleRouting>[];
    await pump(
      tester,
      StatefulBuilder(
        builder: (context, update) => FlintSettings(
          settings: current,
          dark: false,
          onToggleTheme: () {},
          onClose: () {},
          onSettingsUpdated: (next) => update(() => current = next),
          onCommand: (command) async {
            final change = command as DesktopCommandSetRouting;
            final route = RoleRouting.fromJson(change.routing.toJson());
            saved.add(route);
            return DesktopReplySettings(settings: catalog(route));
          },
        ),
      ),
    );
    await tap(tester, find.text('角色编排'));
    expect(find.textContaining('本机官方登录态'), findsOneWidget);
    Future<void> choose(String role, String label) async {
      await tap(tester, find.byKey(ValueKey('routing-$role')));
      expect(find.text('API 模型'), findsOneWidget);
      expect(find.text('本地订阅 CLI'), findsOneWidget);
      await tap(tester, find.text(label).last);
    }

    await choose('planner', 'Codex');
    expect(find.text('规划：Codex → 执行：One'), findsOneWidget);
    expect(saved.last.executor?.modelId, 'one');
    await choose('executor', 'Claude Code');
    expect(find.text('规划：Codex → 执行：Claude Code'), findsOneWidget);
    expect(saved.last.executor, isNull);
    await choose('summarizer', 'Codex');
    expect(saved.last.summarizerCli, 'first');
    await choose('planner', 'Local · One');
    expect(saved.last.plannerCli, isNull);
    expect(saved.last.planner?.modelId, 'one');
    expect(saved.last.executorCli, 'second');
    expect(find.text('规划：One → 执行：Claude Code'), findsOneWidget);
    await choose('summarizer', '未启用');
    expect(saved.last.summarizerCli, isNull);
    expect(saved.last.summarizer, isNull);
  });

  testWidgets('会话恢复 CLI 规划并在单模型、单 CLI 和编排间切换', (tester) async {
    final calls = <DesktopCommand>[];
    await pump(
      tester,
      FlintShell(
        dark: false,
        onToggleTheme: () {},
        command: (cmd) async {
          calls.add(cmd);
          if (cmd is DesktopCommandSessions) {
            return DesktopReplySessions(
              settings: catalog(
                const RoleRouting(
                  plannerCli: 'first',
                  executor: ModelRef(providerId: 'p', modelId: 'one'),
                ),
              ),
              sessions: [
                ChatSession(
                  sessionId: 'a',
                  label: '跨引擎会话',
                  after: WireU64('0'),
                  planner: true,
                ),
              ],
            );
          }
          return const DesktopReplyAccepted();
        },
      ),
    );
    FlintComposer composer() =>
        tester.widget<FlintComposer>(find.byType(FlintComposer));
    await tap(tester, find.text('跨引擎会话'));
    expect(find.text('→ One'), findsOneWidget);
    final addImage = find.byKey(const ValueKey('composer-add-image'));
    expect(addImage, findsNothing);
    await tap(tester, find.text('编排 · Codex'));
    await tap(tester, find.text('Local · One'));
    expect(composer().orchestrating, isFalse);
    expect(addImage, findsOneWidget);
    expect(
      calls.whereType<DesktopCommandSelectPlanner>().last.enabled,
      isFalse,
    );
    await tap(tester, find.text('One'));
    await tap(tester, find.text('Claude Code'));
    expect(composer().cliEngineId, 'second');
    await tester.binding.setSurfaceSize(const Size(960, 680));
    await tester.pumpAndSettle();
    await tap(tester, find.byKey(const ValueKey('inspector-toggle')));
    final send = find.byKey(const ValueKey('composer-send'));
    final usage = find.byTooltip('本轮用量与费用');
    final sendY = tester.getCenter(send).dy;
    expect(find.text('本地 CLI · 每次审批'), findsOneWidget);
    expect(tester.getCenter(usage).dy, closeTo(sendY, 0.5));
    await tap(tester, find.text('Claude Code'));
    await tap(tester, find.text('编排 · Codex → One'));
    expect(composer().useCli, isFalse);
    expect(composer().orchestrating, isTrue);
    expect(calls.whereType<DesktopCommandSelectPlanner>().last.enabled, isTrue);
    expect(find.text('→ One'), findsOneWidget);
    expect(tester.getCenter(send).dy, closeTo(sendY, 0.5));
    expect(tester.getCenter(usage).dy, closeTo(sendY, 0.5));
  });

  testWidgets('无工作区时规划 CLI 可单独问答，切换被拒后仍可重试', (tester) async {
    final calls = <DesktopCommand>[];
    var reject = true;
    await pump(
      tester,
      FlintShell(
        dark: false,
        onToggleTheme: () {},
        command: (cmd) async {
          calls.add(cmd);
          if (cmd is DesktopCommandSessions) {
            return DesktopReplySessions(
              settings: catalog(
                const RoleRouting(plannerCli: 'first'),
                byok: false,
              ),
              sessions: [
                ChatSession(
                  sessionId: 'plain',
                  label: '问答会话',
                  after: WireU64('0'),
                ),
              ],
            );
          }
          if (cmd is DesktopCommandSelectSessionCliEngine && reject) {
            reject = false;
            throw const BackendErrorRejected(reason: '引擎暂不可用');
          }
          return const DesktopReplyAccepted();
        },
      ),
    );
    FlintComposer composer() =>
        tester.widget<FlintComposer>(find.byType(FlintComposer));
    await tap(tester, find.text('问答会话'));
    await tap(tester, find.text('选择引擎'));
    await tap(tester, find.text('编排 · Codex'));
    expect(composer().orchestrating, isTrue);
    expect(find.textContaining('未选执行模型'), findsNothing);
    await tester.enterText(find.byType(TextField).last, '检查');
    await tester.pump();
    await tap(tester, find.byTooltip('发送 (Enter)'));
    expect(
      calls.whereType<DesktopCommandSend>().single.role,
      ModelRole.planner,
    );
    for (final retry in [false, true]) {
      await tap(tester, find.text('编排 · Codex'));
      await tap(tester, find.text('Claude Code'));
      expect(composer().syncing, isFalse);
      expect(composer().useCli, retry);
      expect(composer().orchestrating, !retry);
    }
    expect(composer().cliEngineId, 'second');
    expect(
      calls.whereType<DesktopCommandSelectSessionCliEngine>(),
      hasLength(2),
    );
  });

  testWidgets('仅有 CLI 时可从默认执行引擎开启双 CLI 编排并发送', (tester) async {
    final calls = <DesktopCommand>[];
    await pump(
      tester,
      FlintShell(
        dark: false,
        onToggleTheme: () {},
        command: (cmd) async {
          calls.add(cmd);
          if (cmd is DesktopCommandSessions) {
            return DesktopReplySessions(
              settings: catalog(
                const RoleRouting(plannerCli: 'first', executorCli: 'second'),
                byok: false,
              ),
              sessions: const [],
            );
          }
          if (cmd is DesktopCommandCreate) {
            return DesktopReplyCreated(
              session: ChatSession(
                sessionId: 'new',
                label: '新会话',
                after: WireU64('0'),
              ),
            );
          }
          return const DesktopReplyAccepted();
        },
      ),
    );
    await tap(tester, find.text('Claude Code'));
    await tap(tester, find.text('编排 · Codex → Claude Code'));
    expect(find.text('→ Claude Code'), findsOneWidget);
    await tester.enterText(find.byType(TextField).last, '检查项目');
    await tester.pump();
    await tap(tester, find.byTooltip('发送 (Enter)'));
    expect(
      calls.whereType<DesktopCommandSend>().single.role,
      ModelRole.planner,
    );
    expect(calls.whereType<DesktopCommandSendCli>(), isEmpty);
    expect(calls.whereType<DesktopCommandSelectModel>(), isEmpty);
  });

  testWidgets('旧会话默认使用单 CLI，开启 API 规划后按角色发送', (tester) async {
    final calls = <DesktopCommand>[];
    await pump(
      tester,
      FlintShell(
        dark: false,
        onToggleTheme: () {},
        command: (cmd) async {
          calls.add(cmd);
          if (cmd is DesktopCommandSessions) {
            return DesktopReplySessions(
              settings: catalog(
                const RoleRouting(
                  planner: ModelRef(providerId: 'p', modelId: 'one'),
                  executorCli: 'first',
                ),
              ),
              sessions: [
                ChatSession(
                  sessionId: 'old',
                  label: '旧会话',
                  after: WireU64('0'),
                ),
              ],
            );
          }
          return const DesktopReplyAccepted();
        },
      ),
    );
    await tap(tester, find.text('旧会话'));
    await tester.enterText(find.byType(TextField).last, '第一次问答');
    await tester.pump();
    await tap(tester, find.byTooltip('发送 (Enter)'));
    final selected = calls
        .whereType<DesktopCommandSelectSessionCliEngine>()
        .single;
    expect(selected.profileId, 'first');
    expect(
      calls.indexOf(selected),
      lessThan(calls.indexOf(calls.whereType<DesktopCommandSendCli>().single)),
    );
    await tap(tester, find.text('Codex'));
    await tap(tester, find.text('编排 · One → Codex'));
    expect(find.text('→ Codex'), findsOneWidget);
    expect(
      tester.widget(find.byKey(const ValueKey('orchestrator-executor-badge'))),
      isA<FlintButton>(),
    );
    await tester.enterText(find.byType(TextField).last, '规划');
    await tester.pump();
    await tap(tester, find.byTooltip('发送 (Enter)'));
    expect(
      calls.whereType<DesktopCommandSend>().single.role,
      ModelRole.planner,
    );
  });

  (SessionController, void Function(Payload)) streaming(
    List<DesktopCommand> calls,
  ) {
    final session = SessionController(
      '会话',
      SessionFeed(HistoryPipe.desktop, const SessionCursor(sessionId: 'chat')),
      command: (cmd) async {
        calls.add(cmd);
        return const DesktopReplyAccepted();
      },
    );
    addTearDown(session.dispose);
    session.synchronize(
      const HistoryPage(
        sessionId: 'chat',
        turns: [
          HistoryTurn(
            number: 1,
            userText: '检查',
            assistantText: '',
            askState: AskState.streaming,
            taskId: 'work',
            turnId: 'work',
            artifacts: [],
          ),
        ],
      ),
    );
    int seq = 0;
    void append(Payload payload) {
      seq++;
      session.accept(
        EventDelta(
          eventId: 'e-$seq',
          sessionId: 'chat',
          taskId: 'work',
          turnId: 'work',
          sequence: WireU64('$seq'),
          timestamp: WireU64('1000'),
          payload: payload,
        ),
      );
    }

    session.setCaughtUp(true);
    return (session, append);
  }

  testWidgets('CLI 启动审批不可复用于项目命令，停止后不再接受审批', (tester) async {
    final calls = <DesktopCommand>[];
    final (session, append) = streaming(calls);
    const cli = PayloadApprovalRequested(
      requestId: 'local',
      callId: 'run',
      operation: 'cli_engine',
      target: '/tools/claude',
      arguments: ['-p'],
      impact: '执行 CLI 将通过标准输入接收任务。',
      risk: '高风险，程序可访问本机文件。',
    );
    const command = PayloadApprovalRequested(
      requestId: 'shell',
      callId: 'check',
      operation: 'run_workspace_command',
      target: '/project',
      arguments: [
        '/tools/python',
        'check.py',
        'timeout_ms=8000',
        'max_output_bytes=65536',
        'program=python',
      ],
      impact: '运行检查',
      risk: '执行项目代码',
    );
    const waiting = PayloadTaskStateChanged(state: TaskState.awaitingApproval);
    append(const PayloadTaskStateChanged(state: TaskState.running));
    append(cli);
    append(waiting);
    await pump(tester, FlintTranscript(session: session));
    expect(find.text('启动本地 CLI · 仅此一次'), findsOneWidget);
    expect(find.textContaining('程序可访问本机文件'), findsOneWidget);
    expectPalette(tester, find.byType(FlintApprovalCard), highRisk: true);
    await tap(tester, find.text('仅允许一次'));
    expect(session.pendingCount, 0);
    append(const PayloadApprovalResolved(requestId: 'local', approved: true));
    append(const PayloadTaskStateChanged(state: TaskState.running));
    append(command);
    append(waiting);
    await tester.pumpAndSettle();
    expect(find.text('允许运行这条命令吗？'), findsOneWidget);
    expect(find.text('check.py'), findsOneWidget);
    expectPalette(tester, find.byType(FlintApprovalCard));
    await session.respond(cli, true);
    expect(session.pendingCount, 1);
    await session.cancel('work');
    await session.respond(command, true);
    append(const PayloadApprovalResolved(requestId: 'shell', approved: false));
    append(const PayloadTaskStateChanged(state: TaskState.cancelled));
    await tester.pumpAndSettle();
    expect(session.pendingCount, 0);
    expect(find.text('允许本次'), findsNothing);
    final decision =
        calls.whereType<DesktopCommandControl>().single.command
            as BackendControlReply;
    expect(decision.requestId, 'local');
    expect(decision.approved, isTrue);
    expect(calls.whereType<DesktopCommandCancel>().single.taskId, 'work');
  });

  for (final success in [true, false]) {
    testWidgets('对话栏从本轮用量恢复实际角色及 CLI 名称，执行成功 $success', (tester) async {
      final (session, append) = streaming([]);
      append(
        const PayloadUsageUpdated(
          usage: Usage(
            requestId: 'p',
            provider: 'p',
            model: 'one',
            role: ModelRole.planner,
            confidence: Confidence.unknown,
          ),
        ),
      );
      append(
        const PayloadToolStarted(callId: 'delegate', tool: 'delegate_task'),
      );
      append(
        const PayloadUsageUpdated(
          usage: Usage(
            requestId: 'c',
            provider: 'local-cli',
            model: 'second',
            role: ModelRole.executor,
            confidence: Confidence.unknown,
          ),
        ),
      );
      append(const PayloadToolStarted(callId: 'run', tool: 'cli_engine'));
      for (final id in ['run', 'delegate']) {
        append(
          PayloadToolCompleted(
            callId: id,
            success: success,
            output: InlineText(success ? '完成' : '未获得有效回答'),
          ),
        );
      }
      append(
        PayloadTaskStateChanged(
          state: success ? TaskState.completed : TaskState.failed,
        ),
      );
      await pump(
        tester,
        FlintTranscript(
          session: session,
          settings: catalog(const RoleRouting()),
        ),
      );
      await tap(tester, find.textContaining('One → Claude Code'));
      expect(find.text('主力规划'), findsOneWidget);
      expect(find.text('执行模型'), findsOneWidget);
      expect(find.text('Claude Code'), findsOneWidget);
      expect(find.text('One'), findsOneWidget);
      // The turn-level failure banner is separate from the workflow card.
      expectPalette(tester, find.byKey(const ValueKey('wf-group-0')));
    });
  }
}
