import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 's6_cli_engines_test.dart' show engine, pump, settings, tap;

const other = CliEngineProfile(
  id: 'second',
  name: 'Claude Code',
  kind: CliEngineKind.claudeCode,
  program: 'claude',
  enabled: true,
);

DesktopSettings catalog(RoleRouting routing, {bool byok = true}) {
  final base = settings([engine, other], byok: byok);
  return DesktopSettings(
    cliEngines: base.cliEngines,
    models: base.models,
    providers: base.providers,
    routing: routing,
    leftWidth: base.leftWidth,
    rightWidth: base.rightWidth,
  );
}

void main() {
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
    await tap(tester, find.text('编排与路由'));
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
    await tap(tester, find.text('编排 · Codex'));
    await tap(tester, find.text('Local · One'));
    expect(composer().orchestrating, isFalse);
    expect(
      calls.whereType<DesktopCommandSelectPlanner>().last.enabled,
      isFalse,
    );
    await tap(tester, find.text('One'));
    await tap(tester, find.text('Claude Code'));
    expect(composer().cliEngineId, 'second');
    await tap(tester, find.text('Claude Code'));
    await tap(tester, find.text('编排 · Codex → One'));
    expect(composer().useCli, isFalse);
    expect(composer().orchestrating, isTrue);
    expect(calls.whereType<DesktopCommandSelectPlanner>().last.enabled, isTrue);
    expect(find.text('→ One'), findsOneWidget);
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
    await tester.enterText(find.byType(TextField).last, '规划');
    await tester.pump();
    await tap(tester, find.byTooltip('发送 (Enter)'));
    expect(
      calls.whereType<DesktopCommandSend>().single.role,
      ModelRole.planner,
    );
  });

  testWidgets('对话栏从本轮用量恢复实际角色及 CLI 名称', (tester) async {
    final session = SessionController(
      '会话',
      SessionFeed(HistoryPipe.desktop, const SessionCursor(sessionId: 'chat')),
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
    append(const PayloadToolStarted(callId: 'delegate', tool: 'delegate_task'));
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
          success: true,
          output: InlineText('完成'),
        ),
      );
    }
    append(const PayloadTaskStateChanged(state: TaskState.completed));
    await pump(
      tester,
      FlintTranscript(session: session, settings: catalog(const RoleRouting())),
    );
    await tap(tester, find.textContaining('One → Claude Code'));
    expect(find.text('主力规划'), findsOneWidget);
    expect(find.text('执行模型'), findsOneWidget);
    expect(find.text('Claude Code'), findsOneWidget);
    expect(find.text('One'), findsOneWidget);
  });
}
