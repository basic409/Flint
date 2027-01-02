import 'dart:async';
import 'dart:convert';
import 'dart:io' show Platform;

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/main.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/choice_prompt.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/inspector.dart';
import 'package:flint/ui/markdown.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/sidebar.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart' hide StepState;

import 'visual_matchers.dart';

DesktopSettings _sampleSettings({bool withPlanner = true}) => DesktopSettings(
  providers: const [
    ProviderConfig(
      id: 'ds',
      name: 'DeepSeek',
      format: ByokFormat.openAiCompatible,
      baseUrl: 'https://api.deepseek.com/v1',
      enabled: true,
    ),
    ProviderConfig(
      id: 'oa',
      name: 'OpenAI',
      format: ByokFormat.openAiCompatible,
      baseUrl: 'https://api.openai.com/v1',
      enabled: true,
    ),
  ],
  models: const [
    ModelConfig(
      providerId: 'ds',
      modelId: 'deepseek-chat',
      displayName: 'DeepSeek V4',
      contextLimit: 1000000,
      supportsReasoning: true,
      customPricing: false,
      multiplier: '1',
      enabled: true,
    ),
    ModelConfig(
      providerId: 'oa',
      modelId: 'gpt-5.4',
      displayName: 'GPT-5.4 Architect',
      contextLimit: 400000,
      supportsReasoning: true,
      customPricing: false,
      multiplier: '1',
      enabled: true,
    ),
  ],
  routing: RoleRouting(
    planner: withPlanner
        ? const ModelRef(
            providerId: 'oa',
            modelId: 'gpt-5.4',
            reasoningEffort: ReasoningEffort.high,
          )
        : null,
    executor: const ModelRef(
      providerId: 'ds',
      modelId: 'deepseek-chat',
      reasoningEffort: ReasoningEffort.medium,
    ),
  ),
  leftWidth: 248,
  rightWidth: 340,
);

SessionController _makeController({
  String id = 's-1',
  String label = '测试会话',
  Future<DesktopReply> Function(DesktopCommand)? command,
}) => SessionController(
  label,
  SessionFeed(HistoryPipe.desktop, SessionCursor(sessionId: id)),
  command: command,
);

EventDelta _evt(
  String sessionId,
  int seq,
  Payload payload, {
  String taskId = 'task-1',
  String turnId = 'turn-1',
  int tsMs = 1000,
}) => EventDelta(
  eventId: 'e-$seq',
  sessionId: sessionId,
  taskId: taskId,
  turnId: turnId,
  sequence: WireU64('$seq'),
  timestamp: WireU64('$tsMs'),
  payload: payload,
);

DesktopReplySessions _cliSessions({bool cli = false}) => DesktopReplySessions(
  settings: _sampleSettings(withPlanner: false),
  workspaces: const [
    Workspace(
      workspaceId: 1,
      name: '测试项目',
      rootPath: r'D:\fixture',
      cli: BackendCapabilities(
        kind: EngineKind.cli,
        modes: [AgentMode.ask],
        canPause: false,
        canResume: false,
        canInterceptEffects: false,
      ),
    ),
  ],
  sessions: [
    ChatSession(
      sessionId: 'a',
      label: '项目问答',
      after: WireU64('0'),
      workspaceId: 1,
      cli: cli ? true : null,
    ),
    ChatSession(sessionId: 'b', label: '普通问答', after: WireU64('0')),
  ],
);

Future<void> _pumpShell(
  WidgetTester tester,
  Future<DesktopReply> Function(DesktopCommand) command,
) async {
  await tester.binding.setSurfaceSize(const Size(1280, 820));
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(Brightness.light),
      home: FlintShell(dark: false, onToggleTheme: () {}, command: command),
    ),
  );
  await tester.pumpAndSettle();
}

Future<SessionController> _pumpWorkflow(
  WidgetTester tester,
  List<Payload> events, {
  List<HistoryArtifact> artifacts = const [],
  bool running = false,
}) async {
  final controller = _makeController();
  addTearDown(controller.dispose);
  controller.synchronize(
    HistoryPage(
      sessionId: 's-1',
      turns: [
        HistoryTurn(
          number: 1,
          userText: '检查改动',
          assistantText: '',
          askState: AskState.streaming,
          taskId: 'task-1',
          turnId: 'turn-1',
          artifacts: artifacts,
        ),
      ],
    ),
  );
  var sequence = 0;
  for (final payload in [
    const PayloadTaskStateChanged(state: TaskState.running),
    ...events,
    if (!running) const PayloadTaskStateChanged(state: TaskState.completed),
  ]) {
    controller.accept(_evt('s-1', ++sequence, payload));
  }
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(Brightness.light),
      home: Scaffold(
        body: FlintTranscript(session: controller, bottomPadding: 0),
      ),
    ),
  );
  if (running) {
    await tester.pump();
  } else {
    await tester.pumpAndSettle();
    await tester.tap(find.textContaining('用时'));
    await tester.pumpAndSettle();
  }
  return controller;
}

void main() {
  group('In-app updates', () {
    DesktopReplyUpdateState snapshot(UpdatePhase phase) =>
        DesktopReplyUpdateState(
          currentVersion: '0.1.0-alpha',
          version: '0.1.1-alpha',
          notes: '改进会话恢复',
          phase: phase,
          total: 100,
          downloaded: phase == UpdatePhase.downloading ? 42 : 100,
        );

    testWidgets(
      'checks on startup and manually, downloads only on click and waits for idle restart',
      (tester) async {
        final calls = <DesktopCommand>[];
        final quit = <MethodCall>[];
        const channel = MethodChannel('flint/window');
        final messenger = tester.binding.defaultBinaryMessenger;
        messenger.setMockMethodCallHandler(channel, (call) async {
          if (call.method == 'confirmQuit') quit.add(call);
          return null;
        });
        addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
        var busy = true;
        var phase = UpdatePhase.verifying;
        await _pumpShell(tester, (cmd) async {
          calls.add(cmd);
          return switch (cmd) {
            DesktopCommandSessions() => _cliSessions(),
            DesktopCommandCheckUpdate() => snapshot(UpdatePhase.available),
            DesktopCommandDownloadUpdate() => snapshot(UpdatePhase.downloading),
            DesktopCommandUpdateStatus() => snapshot(phase),
            DesktopCommandApplyUpdate() when busy =>
              const DesktopReplyShutdownBusy(activeTasks: 1),
            _ => const DesktopReplyAccepted(),
          };
        });
        expect(calls.whereType<DesktopCommandCheckUpdate>(), hasLength(1));
        await tester.tap(find.text('发现新版本'));
        await tester.pumpAndSettle();
        expect(find.text('改进会话恢复'), findsOneWidget);
        await tester.tap(find.text('检查更新'));
        await tester.pumpAndSettle();
        expect(calls.whereType<DesktopCommandCheckUpdate>(), hasLength(2));
        expect(calls.whereType<DesktopCommandDownloadUpdate>(), isEmpty);
        expect(find.text('发现新版本  ·  100 B'), findsOneWidget);
        await tester.tap(find.text('下载更新'));
        await tester.pump();
        await tester.pump();
        expect(
          calls.whereType<DesktopCommandDownloadUpdate>().single.version,
          '0.1.1-alpha',
        );
        expect(
          tester
              .widget<LinearProgressIndicator>(
                find.byType(LinearProgressIndicator),
              )
              .value,
          0.42,
        );
        expect(find.textContaining('42 B / 100 B'), findsOneWidget);
        await tester.pump(const Duration(milliseconds: 360));
        await tester.pump();
        expect(find.text('正在校验并解压…'), findsOneWidget);
        phase = UpdatePhase.ready;
        await tester.pump(const Duration(milliseconds: 360));
        await tester.pumpAndSettle();
        expect(calls.whereType<DesktopCommandApplyUpdate>(), isEmpty);
        await tester.tap(find.text('重启并更新'));
        await tester.pumpAndSettle();
        expect(find.textContaining('请在完成后重试'), findsOneWidget);
        expect(quit, isEmpty);
        busy = false;
        await tester.tap(find.text('重启并更新'));
        await tester.pumpAndSettle();
        expect(
          calls.whereType<DesktopCommandApplyUpdate>().last.version,
          '0.1.1-alpha',
        );
        expect(calls.whereType<DesktopCommandShutdown>(), isEmpty);
        expect((quit.single.arguments as Map)['stopDaemon'], false);
      },
    );

    testWidgets(
      'check failure is quiet and a manual retry records the last successful check',
      (tester) async {
        var attempts = 0;
        await _pumpShell(tester, (cmd) async {
          if (cmd is DesktopCommandSessions) return _cliSessions();
          if (cmd is DesktopCommandCheckUpdate) {
            attempts++;
            return DesktopReplyUpdateState(
              currentVersion: '0.1.1-alpha',
              phase: attempts == 1 ? UpdatePhase.failed : UpdatePhase.current,
              downloaded: 0,
              total: 0,
              error: attempts == 1 ? '请检查网络后重试。' : null,
            );
          }
          return const DesktopReplyAccepted();
        });
        expect(find.text('请检查网络后重试。'), findsNothing);
        await tester.tap(find.text('设置'));
        await tester.pumpAndSettle();
        await tester.enterText(
          find
              .descendant(
                of: find.byType(FlintSettings),
                matching: find.byType(TextField),
              )
              .first,
          '升级',
        );
        await tester.pumpAndSettle();
        expect(find.text('通用'), findsOneWidget);
        await tester.tap(find.text('通用'));
        await tester.pumpAndSettle();
        expect(find.text('请检查网络后重试。'), findsOneWidget);
        expect(find.textContaining('上次检查'), findsNothing);
        await tester.tap(find.text('检查更新'));
        await tester.pumpAndSettle();
        expect(find.text('已是最新版本'), findsOneWidget);
        expect(find.textContaining('上次检查'), findsOneWidget);
        expect(attempts, 2);
      },
    );

    testWidgets(
      'a rejected restart keeps the verified package available for retry',
      (tester) async {
        var attempts = 0;
        await _pumpShell(tester, (cmd) async {
          if (cmd is DesktopCommandSessions) return _cliSessions();
          if (cmd is DesktopCommandCheckUpdate) {
            return snapshot(UpdatePhase.ready);
          }
          if (cmd is DesktopCommandApplyUpdate) {
            attempts++;
            throw const BackendErrorRejected(reason: '无法启动更新，请重试。');
          }
          return const DesktopReplyAccepted();
        });
        await tester.tap(find.text('更新已就绪'));
        await tester.pumpAndSettle();
        await tester.binding.setSurfaceSize(const Size(740, 640));
        await tester.pumpAndSettle();
        for (var attempt = 1; attempt <= 2; attempt++) {
          await tester.tap(find.text('重启并更新'));
          await tester.pumpAndSettle();
          expect(find.text('无法启动更新，请重试。'), findsOneWidget);
          expect(attempts, attempt);
        }
      },
    );

    testWidgets(
      'local send prevents restart even before daemon task admission',
      (tester) async {
        final sending = Completer<DesktopReply>();
        final calls = <DesktopCommand>[];
        await _pumpShell(tester, (cmd) async {
          calls.add(cmd);
          return switch (cmd) {
            DesktopCommandSessions() => _cliSessions(),
            DesktopCommandCheckUpdate() => snapshot(UpdatePhase.ready),
            DesktopCommandCreate() => sending.future,
            _ => const DesktopReplyAccepted(),
          };
        });
        await tester.enterText(find.byType(TextField).last, '执行长任务');
        await tester.pump();
        await tester.tap(find.byTooltip('发送 (Enter)'));
        await tester.pump();
        expect(calls.whereType<DesktopCommandCreate>(), hasLength(1));
        await tester.tap(find.text('设置'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('通用'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('应用更新'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('重启并更新'));
        await tester.pumpAndSettle();
        expect(find.textContaining('请在完成后重试'), findsOneWidget);
        expect(calls.whereType<DesktopCommandApplyUpdate>(), isEmpty);
        sending.complete(const DesktopReplyAccepted());
        await tester.pumpAndSettle();
      },
    );
  });

  for (final brightness in Brightness.values) {
    testWidgets(
      'Transcript anchor follows new output after one click ($brightness)',
      (tester) async {
        final controller = _makeController();
        addTearDown(controller.dispose);
        controller.synchronize(
          HistoryPage(
            sessionId: 's-1',
            turns: [
              const HistoryTurn(
                number: 30,
                userText: '最新提问',
                assistantText: '',
                askState: AskState.streaming,
                taskId: 'task-1',
                turnId: 'turn-1',
                artifacts: [],
              ),
              for (var i = 29; i > 0; i--)
                HistoryTurn(
                  number: i,
                  userText: '问题 $i',
                  assistantText: '回答 $i',
                  artifacts: const [],
                ),
            ],
          ),
        );
        await tester.pumpWidget(
          MaterialApp(
            theme: buildFlintTheme(brightness),
            home: Scaffold(
              body: FlintTranscript(session: controller, bottomPadding: 0),
            ),
          ),
        );
        Future<void> advance() async {
          await tester.pump();
          await tester.pump(const Duration(milliseconds: 240));
          await tester.pump();
        }

        await advance();
        final position = tester
            .widget<ListView>(find.byType(ListView).first)
            .controller!
            .position;
        final jump = find.byTooltip('回到底部');
        expect(position.extentAfter, 0);
        expect(jump, findsNothing);
        position.jumpTo(position.maxScrollExtent - 120);
        await advance();
        expect(jump, findsNothing);
        position.jumpTo(position.maxScrollExtent - 121);
        await advance();
        expect(jump, findsOneWidget);
        final ring = tester
            .widgetList<DecoratedBox>(
              find.ancestor(of: jump, matching: find.byType(DecoratedBox)),
            )
            .map((box) => box.decoration)
            .whereType<BoxDecoration>()
            .singleWhere(
              (box) =>
                  box.borderRadius == BorderRadius.circular(18) &&
                  box.border != null,
            );
        expect(find.text('回到最新'), findsOneWidget);
        expect(ring.border!.top.width, 1);
        final color = ring.border!.top.color;
        expect(color, FlintPalette.of(tester.element(jump)).divider);
        expect(ring.boxShadow, isNull);
        position.jumpTo(200);
        await advance();
        expect(find.text('最新提问'), findsNothing);
        expect(find.bySemanticsLabel('有新消息'), findsNothing);
        controller.accept(_evt('s-1', 1, const PayloadTextDelta(text: '更新')));
        await advance();
        expect(position.pixels, 200);
        expect(find.bySemanticsLabel('有新消息'), findsOneWidget);
        double dotOpacity() {
          final dot = find.descendant(
            of: find.byWidgetPredicate(
              (w) => w is Semantics && w.properties.label == '有新消息',
            ),
            matching: find.byType(Container),
          );
          final decoration =
              tester.widget<Container>(dot).decoration! as BoxDecoration;
          expect(decoration.boxShadow, isNull);
          final fade = find.descendant(
            of: find.ancestor(of: dot, matching: find.byType(FlintPulseDot)),
            matching: find.byType(FadeTransition),
          );
          return tester.widget<FadeTransition>(fade).opacity.value;
        }

        await tester.pump(const Duration(milliseconds: 1000));
        final opacity = dotOpacity();
        await tester.pump(const Duration(milliseconds: 400));
        expect(dotOpacity(), isNot(opacity));
        await tester.tap(jump);
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 60));
        expect(position.pixels, greaterThan(200));
        expect(position.extentAfter, greaterThan(0));
        controller.accept(_evt('s-1', 2, PayloadTextDelta(text: '输出\n' * 24)));
        await advance();
        await advance();
        expect(position.extentAfter, 0);
        expect(jump, findsNothing);
        expect(find.bySemanticsLabel('有新消息'), findsNothing);
        final previous = position.maxScrollExtent;
        controller.accept(_evt('s-1', 3, PayloadTextDelta(text: '追加\n' * 24)));
        await advance();
        expect(position.maxScrollExtent, greaterThan(previous));
        expect(position.extentAfter, 0);

        position.jumpTo(200);
        await advance();
        await tester.tap(jump);
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 50));
        final hold = await tester.startGesture(
          tester.getCenter(find.byType(ListView).first),
        );
        final heldAt = position.pixels;
        await advance();
        expect(position.pixels, heldAt);
        expect(position.extentAfter, greaterThan(120));
        expect(jump, findsOneWidget);
        await hold.up();
        await advance();
        await tester.tap(jump);
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 50));
        await tester.drag(find.byType(ListView).first, const Offset(0, 180));
        await advance();
        expect(position.extentAfter, greaterThan(120));
        expect(jump, findsOneWidget);
      },
    );
  }

  testWidgets(
    'Transcript anchor stays above a multiline draft and accepts the first click',
    (tester) async {
      await _pumpShell(
        tester,
        (cmd) async => cmd is DesktopCommandSessions
            ? _cliSessions()
            : const DesktopReplyAccepted(),
      );
      await tester.tap(find.text('项目问答'));
      await tester.pumpAndSettle();
      final composer = tester.widget<FlintComposer>(find.byType(FlintComposer));
      composer.session!.synchronize(
        HistoryPage(
          sessionId: 'a',
          turns: [
            for (var i = 20; i > 0; i--)
              HistoryTurn(
                number: i,
                userText: '提问 $i',
                assistantText: '回复 $i',
                artifacts: const [],
              ),
          ],
        ),
      );
      await tester.pumpAndSettle();
      final list = find.descendant(
        of: find.byType(FlintTranscript),
        matching: find.byType(ListView),
      );
      final position = tester.widget<ListView>(list.first).controller!.position;
      position.jumpTo(0);
      await tester.pumpAndSettle();
      final jump = find.byTooltip('回到底部');
      final start = tester.getTopLeft(jump).dy;
      composer.controller.text = '一行草稿\n' * 7;
      await tester.pumpAndSettle();
      expect(tester.getTopLeft(jump).dy, lessThan(start));
      expect(
        tester.getBottomLeft(jump).dy,
        lessThan(tester.getTopLeft(find.byType(FlintComposer)).dy),
      );
      await tester.tap(jump);
      await tester.pumpAndSettle();
      expect(position.extentAfter, 0);
      expect(jump, findsNothing);
      expect(composer.controller.text, '一行草稿\n' * 7);
    },
  );

  testWidgets(
    'Workspace alias validates, displays and clears from the context menu',
    (tester) async {
      final requests = <DesktopCommandRenameWorkspace>[];
      await _pumpShell(tester, (cmd) async {
        if (cmd is DesktopCommandSessions) return _cliSessions();
        if (cmd is DesktopCommandRenameWorkspace) requests.add(cmd);
        return const DesktopReplyAccepted();
      });
      final sidebar = find.byType(FlintSidebar);
      Future<void> menu(String title) async {
        await tester.tap(
          find.descendant(of: sidebar, matching: find.text(title)),
          buttons: kSecondaryMouseButton,
        );
        await tester.pumpAndSettle();
      }

      await menu('测试项目');
      await tester.tap(find.text('设置工作区别名'));
      await tester.pumpAndSettle();
      final field = find.byKey(const ValueKey('workspace-alias'));
      final save = find.widgetWithText(FlintButton, '保存');
      await tester.enterText(field, '中' * 65);
      await tester.pump();
      expect(tester.widget<FlintButton>(save).onPressed, isNull);
      expect(requests, isEmpty);
      final label = '🌿' * 64;
      await tester.enterText(field, ' $label ');
      await tester.pump();
      await tester.tap(save);
      await tester.pumpAndSettle();
      expect(requests.single.workspaceId, 1);
      expect(requests.single.alias, label);
      expect(find.text('在 $label 中开始工作'), findsOneWidget);
      final project = tester.widget<FlintSidebar>(sidebar).workspaces.single;
      expect(project.name, '测试项目');
      expect(project.rootPath, _cliSessions().workspaces!.single.rootPath);
      expect(project.cli, isNotNull);
      await menu(label);
      await tester.tap(find.text('清空别名'));
      await tester.pumpAndSettle();
      expect(requests, hasLength(2));
      expect(requests.last.alias, isNull);
      expect(find.text('在 测试项目 中开始工作'), findsOneWidget);
      expect(find.text(label), findsNothing);
    },
  );

  testWidgets(
    'Workspace alias retry clears its own notice and survives an older catalog response',
    (tester) async {
      final stale = Completer<DesktopReply>();
      var reads = 0;
      var attempts = 0;
      await _pumpShell(tester, (cmd) async {
        if (cmd is DesktopCommandSessions) {
          if (++reads == 2) return stale.future;
          return _cliSessions();
        }
        if (cmd is DesktopCommandRenameWorkspace && ++attempts == 1) {
          throw const PipeDisconnected();
        }
        if (cmd is DesktopCommandRenameSession) {
          throw const BackendErrorRejected(reason: '会话标题保存失败');
        }
        return const DesktopReplyAccepted();
      });
      FlintSidebar sidebar() =>
          tester.widget<FlintSidebar>(find.byType(FlintSidebar));
      final project = sidebar().workspaces.single;
      final chat = sidebar().sessions.first;
      sidebar().onPinSession!(chat, true);
      await tester.pump();
      expect(reads, 2);
      await sidebar().onRenameWorkspace!(project, '新名称');
      await tester.pumpAndSettle();
      expect(find.textContaining('更新工作区别名失败'), findsOneWidget);
      await sidebar().onRenameSession!(chat, '另一个标题');
      await sidebar().onRenameWorkspace!(project, '新名称');
      await tester.pumpAndSettle();
      expect(find.textContaining('更新工作区别名失败'), findsNothing);
      expect(find.text('会话标题保存失败'), findsOneWidget);
      stale.complete(_cliSessions());
      await tester.pumpAndSettle();
      expect(sidebar().workspaces.single.alias, '新名称');
      sidebar().onPinSession!(chat, false);
      await tester.pumpAndSettle();
      expect(reads, 3);
      expect(sidebar().workspaces.single.alias, isNull);
    },
  );

  testWidgets(
    'Workspace alias fits a registered MCP row at the character limit',
    (tester) async {
      final label = '中' * 64;
      await _pumpShell(
        tester,
        (cmd) async => switch (cmd) {
          DesktopCommandSessions() => DesktopReplySessions(
            settings: _sampleSettings(),
            sessions: const [],
            workspaces: [
              Workspace(
                workspaceId: 1,
                name: 'project',
                rootPath: 'project',
                alias: label,
              ),
            ],
          ),
          DesktopCommandMcpServers() => const DesktopReplyMcpServers(
            servers: [
              McpServer(
                id: 'docs',
                workspaceId: 1,
                program: 'example',
                arguments: [],
                readOnly: true,
              ),
            ],
          ),
          _ => const DesktopReplyAccepted(),
        },
      );
      await tester.tap(find.text('设置'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('技能与 MCP'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('MCP 服务'));
      await tester.pumpAndSettle();
      final text = tester.widget<Text>(
        find.descendant(
          of: find.byType(FlintSettings),
          matching: find.text(label),
        ),
      );
      expect(text.maxLines, 1);
      expect(text.overflow, TextOverflow.ellipsis);
      expect(find.text('stdio'), findsOneWidget);
    },
  );

  testWidgets(
    'Alt arrows follow visible sidebar order, search and archive expansion',
    (tester) async {
      ChatSession session(String id, int? workspace) => ChatSession(
        sessionId: id,
        workspaceId: workspace,
        label: '对话 $id',
        after: WireU64('0'),
        archived: id == 'old',
      );
      await _pumpShell(tester, (cmd) async {
        if (cmd is DesktopCommandSessions) {
          return DesktopReplySessions(
            settings: _sampleSettings(),
            workspaces: const [
              Workspace(workspaceId: 1, name: 'Alpha', rootPath: 'alpha'),
              Workspace(workspaceId: 2, name: 'Beta', rootPath: 'beta'),
            ],
            sessions: cmd.archived == true
                ? [session('old', null)]
                : [
                    session('free', null),
                    session('b', 2),
                    session('a1', 1),
                    session('a2', 1),
                  ],
          );
        }
        return const DesktopReplyAccepted();
      });
      final sidebar = find.byType(FlintSidebar);
      Future<void> arrow(LogicalKeyboardKey key, String expected) async {
        await tester.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
        await tester.sendKeyEvent(key);
        await tester.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
        await tester.pumpAndSettle();
        expect(
          tester.widget<FlintSidebar>(sidebar).selectedSessionId,
          expected,
        );
      }

      const down = LogicalKeyboardKey.arrowDown;
      const up = LogicalKeyboardKey.arrowUp;
      await arrow(down, 'a1');
      await arrow(up, 'a1');
      final composer = tester.widget<FlintComposer>(find.byType(FlintComposer));
      composer.focusNode.requestFocus();
      composer.controller.value = const TextEditingValue(
        text: 'cao',
        composing: TextRange(start: 0, end: 3),
      );
      await tester.pump();
      await arrow(down, 'a1');
      composer.controller.text = '草稿';
      await arrow(down, 'a2');
      expect(composer.controller.text, isEmpty);
      await arrow(up, 'a1');
      expect(composer.controller.text, '草稿');
      await arrow(down, 'a2');
      await tester.tap(
        find.descendant(of: sidebar, matching: find.text('Beta')),
      );
      await tester.pumpAndSettle();
      await arrow(down, 'free');
      await arrow(down, 'free');
      await tester.tap(find.text('已归档'));
      await tester.pumpAndSettle();
      await arrow(down, 'old');
      await arrow(up, 'free');
      final search = find.descendant(
        of: sidebar,
        matching: find.byType(TextField),
      );
      await tester.enterText(search, '对话 b');
      await tester.pumpAndSettle();
      await arrow(up, 'b');
      await arrow(down, 'b');
      await tester.enterText(search, '无匹配');
      await tester.pumpAndSettle();
      await arrow(down, 'b');
    },
  );

  testWidgets(
    'empty live reply yields immediately to thinking and visible text',
    (tester) async {
      final session = await _pumpWorkflow(tester, [], running: true);
      expect(find.text('正在思考…'), findsOneWidget);
      expect(find.byType(FlintSpinner), findsOneWidget);
      session.accept(_evt('s-1', 2, const PayloadTextDelta(text: ' ')));
      await tester.pump();
      expect(find.text('正在思考…'), findsOneWidget);
      session.accept(_evt('s-1', 3, const PayloadThinkingDelta(text: '分析需求')));
      await tester.pump();
      expect(find.text('正在思考…'), findsOneWidget);
      expect(find.textContaining('1 次思考'), findsOneWidget);
      session.accept(_evt('s-1', 4, const PayloadTextDelta(text: '收到')));
      await tester.pump();
      expect(find.text('正在思考…'), findsNothing);
      expect(find.byType(FlintMarkdown), findsOneWidget);
    },
  );

  testWidgets(
    'streaming snapshot waits without task IDs, ends on plain text or error',
    (tester) async {
      final session = _makeController();
      addTearDown(session.dispose);
      session.synchronize(
        const HistoryPage(
          sessionId: 's-1',
          turns: [
            HistoryTurn(
              artifacts: [],
              number: 1,
              userText: '问题',
              assistantText: '',
              askState: AskState.streaming,
            ),
          ],
        ),
      );
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: Scaffold(body: FlintTranscript(session: session)),
        ),
      );
      expect(find.text('正在思考…'), findsOneWidget);
      session.synchronize(
        const HistoryPage(
          sessionId: 's-1',
          turns: [
            HistoryTurn(
              artifacts: [],
              number: 1,
              userText: '问题',
              assistantText: '回复',
              askState: AskState.answered,
            ),
          ],
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('正在思考…'), findsNothing);
      expect(find.byType(FlintMarkdown), findsOneWidget);
      session.synchronize(
        const HistoryPage(
          sessionId: 's-1',
          turns: [
            HistoryTurn(
              artifacts: [],
              number: 2,
              userText: '追问',
              assistantText: '',
              askState: AskState.streaming,
              taskId: 'task-1',
              turnId: 'turn-1',
            ),
          ],
        ),
      );
      await tester.pump();
      expect(find.text('正在思考…'), findsOneWidget);
      session.accept(
        _evt(
          's-1',
          1,
          const PayloadError(code: 'failed', message: '请求失败', retryable: true),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('正在思考…'), findsNothing);
      expect(find.text('请求失败'), findsOneWidget);
    },
  );

  testWidgets(
    'orchestration follows the active role until the first response',
    (tester) async {
      final session = await _pumpWorkflow(tester, [], running: true);
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: Scaffold(
            body: FlintTranscript(session: session, orchestrating: true),
          ),
        ),
      );
      for (final (role, label) in [
        (ModelRole.planner, '主力规划正在思考…'),
        (ModelRole.executor, '执行模型正在处理…'),
      ]) {
        session.accept(
          _evt(
            's-1',
            role.index + 2,
            PayloadUsageUpdated(
              usage: Usage(
                requestId: role.name,
                provider: 'provider',
                model: 'model',
                role: role,
                confidence: Confidence.unknown,
              ),
            ),
          ),
        );
        await tester.pump();
        expect(find.text(label), findsOneWidget);
        expect(find.byType(FlintSpinner), findsOneWidget);
      }
      session.accept(_evt('s-1', 6, const PayloadTextDelta(text: '完成')));
      await tester.pumpAndSettle();
      expect(find.byType(FlintSpinner), findsNothing);
      expect(find.byType(FlintMarkdown), findsOneWidget);
    },
  );

  testWidgets('workflow hands the waiting indicator to the next actor', (
    tester,
  ) async {
    PayloadUsageUpdated reserve(ModelRole role) => PayloadUsageUpdated(
      usage: Usage(
        requestId: role.name,
        provider: 'provider',
        model: role.name,
        role: role,
        confidence: Confidence.unknown,
      ),
    );
    final session = await _pumpWorkflow(tester, [
      reserve(ModelRole.planner),
      const PayloadThinkingDelta(text: '拟定方案'),
    ], running: true);
    expect(find.text('正在思考…'), findsOneWidget);
    session.accept(_evt('s-1', 4, reserve(ModelRole.executor)));
    await tester.pump();
    expect(find.text('正在思考…'), findsNothing);
    expect(find.textContaining('执行模型正在处理…'), findsOneWidget);
    session.accept(_evt('s-1', 5, const PayloadTextDelta(text: '开始执行')));
    await tester.pumpAndSettle();
    expect(find.textContaining('执行模型正在处理…'), findsNothing);
  });

  testWidgets('a pending approval or error stops the active thinking stage', (
    tester,
  ) async {
    final session = await _pumpWorkflow(tester, [
      const PayloadThinkingDelta(text: '分析需求'),
    ], running: true);
    final thinking = find.text('正在思考…');
    expect(thinking, findsOneWidget);
    session.accept(
      _evt(
        's-1',
        3,
        const PayloadApprovalRequested(
          requestId: 'approval',
          callId: 'call',
          operation: 'read_file',
          target: 'sample.txt',
          arguments: [],
          impact: '读取文件',
          risk: '只读',
        ),
      ),
    );
    await tester.pump();
    expect(thinking, findsNothing);
    session.accept(
      _evt(
        's-1',
        4,
        const PayloadTaskStateChanged(state: TaskState.awaitingApproval),
      ),
    );
    session.accept(
      _evt(
        's-1',
        5,
        const PayloadApprovalResolved(requestId: 'approval', approved: true),
      ),
    );
    await tester.pump();
    expect(thinking, findsNothing);
    session.accept(
      _evt('s-1', 6, const PayloadTaskStateChanged(state: TaskState.running)),
    );
    await tester.pump();
    expect(thinking, findsOneWidget);
    session.accept(
      _evt(
        's-1',
        7,
        const PayloadError(code: 'failed', message: '请求失败', retryable: true),
      ),
    );
    await tester.pumpAndSettle();
    expect(thinking, findsNothing);
    expect(find.text('请求失败'), findsOneWidget);
  });

  testWidgets('automatic summary events update only the running turn', (
    tester,
  ) async {
    final session = await _pumpWorkflow(tester, [], running: true);
    const start = PayloadToolStarted(
      callId: 'context-summary',
      tool: 'summarize_context',
    );
    session.accept(_evt('s-1', 2, start));
    await tester.pump();
    expect(find.text('正在压缩上下文…'), findsOneWidget);
    expect(find.text('正在思考…'), findsNothing);
    session.accept(
      _evt(
        's-1',
        3,
        const PayloadToolCompleted(callId: 'context-summary', success: true),
      ),
    );
    await tester.pump();
    expect(find.text('已压缩上下文，保留历史原文'), findsOneWidget);
    session.accept(
      _evt('s-1', 4, const PayloadTaskStateChanged(state: TaskState.completed)),
    );
    session.dismissCompaction();
    session.accept(_evt('s-1', 5, start));
    await tester.pumpAndSettle();
    expect(session.compactionFeedback.value, isNull);
  });

  testWidgets('Workflow keeps the streaming thought collapsible at the end', (
    tester,
  ) async {
    final controller = await _pumpWorkflow(tester, [
      PayloadThinkingDelta(text: '阅读长段落。' * 800),
    ], running: true);
    await tester.tap(find.text('正在思考…'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    final body = find.byType(FlintMarkdown);
    final scroll = Scrollable.of(tester.element(body));
    final viewport = find.byWidget(scroll.widget);
    final title = find.text('正在思考…');
    final top = tester.getTopLeft(title).dy;
    expect(scroll.position.maxScrollExtent, greaterThan(1000));
    await tester.drag(viewport, const Offset(0, -260));
    await tester.pump();
    expect(scroll.position.pixels, greaterThan(0));
    expect(tester.getTopLeft(title).dy, closeTo(top, 1));
    final offset = scroll.position.pixels;
    controller.accept(
      _evt('s-1', 3, const PayloadThinkingDelta(text: '\n\n末段')),
    );
    await tester.pump();
    expect(scroll.position.pixels, offset);
    scroll.position.jumpTo(scroll.position.maxScrollExtent);
    await tester.pump();
    expect(find.text('末段').hitTestable(), findsOneWidget);
    expect(tester.getTopLeft(title).dy, closeTo(top, 1));
    expect(find.text('收起').hitTestable(), findsOneWidget);
    await tester.tap(find.text('收起'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(body, findsNothing);
    expect(find.text('收起'), findsNothing);
    expect(title.hitTestable(), findsOneWidget);
    expect(scroll.position.pixels, 0);
  });

  testWidgets(
    'Workflow thought header toggles by keyboard and reports its state',
    (tester) async {
      final body = '检查每一段内容。' * 300;
      await _pumpWorkflow(tester, [PayloadThinkingDelta(text: body)]);
      final label = '思考过程 · ${body.length} 字';
      final title = find.text(label);
      void expectHeader(bool expanded) {
        final palette = FlintPalette.of(tester.element(title));
        expect(
          find.ancestor(of: title, matching: keyboardHighlight(palette.fg)),
          findsOneWidget,
        );
        expect(
          tester.getSemantics(title),
          isSemantics(
            label: label,
            isButton: true,
            hasTapAction: true,
            isFocusable: true,
            isFocused: true,
            hasExpandedState: true,
            isExpanded: expanded,
          ),
        );
      }

      // Traverse prompt actions and the workflow disclosure before the thought.
      await tester.tap(find.text('检查改动'));
      await tester.pumpAndSettle();
      for (var i = 0; i < 3; i++) {
        await tester.sendKeyEvent(LogicalKeyboardKey.tab);
        await tester.pumpAndSettle();
      }
      expectHeader(false);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expectHeader(true);
      final scroll = Scrollable.of(tester.element(find.byType(FlintMarkdown)));
      expect(scroll.position.maxScrollExtent, greaterThan(0));
      scroll.position.jumpTo(scroll.position.maxScrollExtent);
      await tester.pumpAndSettle();
      expect(title.hitTestable(), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.space);
      await tester.pumpAndSettle();
      expectHeader(false);
      expect(find.byType(FlintMarkdown), findsNothing);
    },
  );

  testWidgets('Workflow selection copies only the expanded thought body', (
    tester,
  ) async {
    const body = '展开后可以复制正文';
    await _pumpWorkflow(tester, const [PayloadThinkingDelta(text: body)]);
    final messenger = tester.binding.defaultBinaryMessenger;
    String? copied;
    messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') {
        copied = (call.arguments as Map)['text'] as String;
      }
      return null;
    });
    addTearDown(
      () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
    );

    Future<void> copyAll() async {
      await tester.tap(find.text('检查改动'));
      await tester.pump();
      await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.keyA);
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.keyC);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await tester.pump();
    }

    await tester.tap(find.textContaining('思考过程'));
    await tester.pumpAndSettle();
    await copyAll();
    expect(copied, contains(body));
    expect(copied, isNot(contains('收起')));
    expect(copied, isNot(contains('思考过程')));
    await tester.tap(find.text('收起'));
    await tester.pumpAndSettle();
    await copyAll();
    expect(copied, contains('检查改动'));
    expect(copied, isNot(contains(body)));
  });

  testWidgets('Workflow pins each thought only within its own section', (
    tester,
  ) async {
    final first = '第一段内容。' * 400;
    final second = '第二段内容。' * 500;
    await _pumpWorkflow(tester, [
      PayloadThinkingDelta(text: first),
      const PayloadToolStarted(
        callId: 'read',
        tool: 'read_file',
        detail: 'a.txt',
      ),
      const PayloadToolCompleted(callId: 'read', success: true),
      PayloadThinkingDelta(text: second),
      const PayloadToolStarted(callId: 'list', tool: 'list_dir'),
      PayloadToolCompleted(
        callId: 'list',
        success: true,
        output: InlineText('目录内容'),
      ),
    ]);
    final firstTitle = find.text('思考过程 · ${first.length} 字');
    final secondTitle = find.text('思考过程 · ${second.length} 字');
    await tester.tap(secondTitle);
    await tester.pumpAndSettle();
    await tester.tap(firstTitle);
    await tester.pumpAndSettle();
    final scroll = Scrollable.of(
      tester.element(find.byType(FlintMarkdown).first),
    );
    final viewport = find.byWidget(scroll.widget);
    expect(
      find.descendant(of: viewport, matching: find.byType(Scrollable)),
      findsNothing,
    );
    final top = tester.getTopLeft(viewport).dy;
    final middle = find.text('已读取 1 项');
    scroll.position.jumpTo(scroll.position.maxScrollExtent * 0.2);
    await tester.pumpAndSettle();
    expect(firstTitle.hitTestable(), findsOneWidget);
    expect(secondTitle.hitTestable(), findsNothing);
    scroll.position.jumpTo(
      scroll.position.pixels + tester.getTopLeft(middle).dy - top,
    );
    await tester.pumpAndSettle();
    expect(firstTitle.hitTestable(), findsNothing);
    expect(middle.hitTestable(), findsOneWidget);
    await tester.tap(middle);
    await tester.pumpAndSettle();
    expect(find.text('a.txt').hitTestable(), findsOneWidget);
    scroll.position.jumpTo(scroll.position.maxScrollExtent);
    await tester.pumpAndSettle();
    expect(firstTitle.hitTestable(), findsNothing);
    expect(secondTitle.hitTestable(), findsOneWidget);
    expect(tester.getTopLeft(secondTitle).dy - top, inInclusiveRange(0, 10));
    await tester.tap(find.text('已搜索 1 次'));
    await tester.pumpAndSettle();
    scroll.position.jumpTo(scroll.position.maxScrollExtent);
    await tester.pumpAndSettle();
    await tester.tap(find.text('list_dir'));
    await tester.pumpAndSettle();
    scroll.position.jumpTo(scroll.position.maxScrollExtent);
    await tester.pumpAndSettle();
    expect(find.text('目录内容').hitTestable(), findsOneWidget);
    await tester.tap(find.text('收起').hitTestable());
    await tester.pumpAndSettle();
    expect(find.byType(FlintMarkdown), findsOneWidget);
    expect(
      tester.widget<FlintMarkdown>(find.byType(FlintMarkdown)).text,
      first,
    );
    expect(find.text('目录内容').hitTestable(), findsOneWidget);
  });

  group('Session approval mode', () {
    final picker = find.byKey(const ValueKey('approval-mode-picker'));
    final modes = <String, AgentMode?>{};
    final commands = <DesktopCommand>[];
    setUp(() {
      commands.clear();
      modes.clear();
      modes['a'] = null;
      modes['b'] = AgentMode.sandboxAuto;
    });

    DesktopReplySessions catalog() => DesktopReplySessions(
      settings: _sampleSettings(withPlanner: false),
      workspaces: _cliSessions().workspaces,
      sessions: [
        for (final entry in modes.entries)
          ChatSession(
            sessionId: entry.key,
            label: '会话 ${entry.key}',
            workspaceId: 1,
            mode: entry.value,
            after: WireU64('0'),
          ),
      ],
    );

    Future<DesktopReply> command(DesktopCommand cmd) async {
      commands.add(cmd);
      if (cmd is DesktopCommandSessions) return catalog();
      if (cmd is DesktopCommandSelectMode) modes[cmd.sessionId] = cmd.mode;
      return const DesktopReplyAccepted();
    }

    Future<void> choose(WidgetTester tester, String option) async {
      await tester.tap(picker);
      await tester.pumpAndSettle();
      await tester.tap(find.textContaining('$option ·'));
      await tester.pumpAndSettle();
    }

    Future<void> open(WidgetTester tester, String id) async {
      await tester.tap(
        find.descendant(
          of: find.byType(FlintSidebar),
          matching: find.text('会话 $id'),
        ),
      );
      await tester.pumpAndSettle();
    }

    void refresh(WidgetTester tester) {
      final sidebar = tester.widget<FlintSidebar>(find.byType(FlintSidebar));
      sidebar.onPinSession!(sidebar.sessions.first, true);
    }

    testWidgets('follows switches, restart and a refreshed catalog', (
      tester,
    ) async {
      await _pumpShell(tester, command);
      await open(tester, 'a');
      expect(find.text('受控审批'), findsOneWidget);
      await choose(tester, '自主执行');
      final selected = commands.whereType<DesktopCommandSelectMode>().single;
      expect((selected.sessionId, selected.mode), ('a', AgentMode.fullAuto));
      expect(find.text('自主执行'), findsOneWidget);
      await open(tester, 'b');
      expect(find.text('受控审批'), findsOneWidget);
      await open(tester, 'a');
      expect(find.text('自主执行'), findsOneWidget);
      await tester.pumpWidget(const SizedBox.shrink());
      await _pumpShell(tester, command);
      expect(find.text('受控审批'), findsOneWidget);
      await open(tester, 'a');
      expect(find.text('自主执行'), findsOneWidget);
      await open(tester, 'b');
      expect(find.text('受控审批'), findsOneWidget);
      modes['b'] = AgentMode.fullAuto;
      refresh(tester);
      await tester.pumpAndSettle();
      expect(find.text('自主执行'), findsOneWidget);
      await choose(tester, '受控审批');
      expect(modes, {'a': AgentMode.fullAuto, 'b': AgentMode.sandboxAuto});
      expect(commands.whereType<DesktopCommandSelectMode>(), hasLength(2));
      await tester.enterText(find.byType(TextField).last, '检查');
      await tester.pump();
      await tester.tap(find.byTooltip('发送 (Enter)'));
      await tester.pumpAndSettle();
      final sent = commands.whereType<DesktopCommandSend>().single;
      expect((sent.sessionId, sent.mode), ('b', AgentMode.sandboxAuto));
    });

    testWidgets('sends the draft policy only to its new chat after switching', (
      tester,
    ) async {
      final created = Completer<DesktopReply>();
      await _pumpShell(tester, (cmd) async {
        if (cmd is DesktopCommandCreate) return created.future;
        return command(cmd);
      });
      await choose(tester, '自主执行');
      await tester.enterText(find.byType(TextField).last, '新会话');
      await tester.pump();
      await tester.tap(find.byTooltip('发送 (Enter)'));
      await tester.pump();
      await open(tester, 'b');
      expect(find.text('受控审批'), findsOneWidget);
      created.complete(
        DesktopReplyCreated(
          session: ChatSession(
            sessionId: 'new',
            label: '新会话',
            workspaceId: 1,
            after: WireU64('0'),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final selected = commands.whereType<DesktopCommandSelectMode>().single;
      final sent = commands.whereType<DesktopCommandSend>().single;
      expect((selected.sessionId, selected.mode), ('new', AgentMode.fullAuto));
      expect((sent.sessionId, sent.mode), ('new', AgentMode.fullAuto));
      expect(commands.indexOf(selected), lessThan(commands.indexOf(sent)));
      expect(find.text('受控审批'), findsOneWidget);
      expect(modes['b'], AgentMode.sandboxAuto);
    });

    testWidgets('retains the draft and stops the first send on refusal', (
      tester,
    ) async {
      await _pumpShell(tester, (cmd) async {
        if (cmd is DesktopCommandCreate) {
          return DesktopReplyCreated(
            session: ChatSession(
              sessionId: 'new',
              label: '新会话',
              workspaceId: 1,
              after: WireU64('0'),
            ),
          );
        }
        if (cmd is DesktopCommandSelectMode) {
          throw const BackendErrorRejected(reason: '此模式需要绑定工作区');
        }
        return command(cmd);
      });
      await choose(tester, '自主执行');
      await tester.enterText(find.byType(TextField).last, '保留我的草稿');
      await tester.pump();
      await tester.tap(find.byTooltip('发送 (Enter)'));
      await tester.pumpAndSettle();
      expect(commands.whereType<DesktopCommandSend>(), isEmpty);
      expect(find.text('保留我的草稿'), findsOneWidget);
      expect(find.text('此模式需要绑定工作区'), findsOneWidget);
      expect(find.text('受控审批'), findsOneWidget);
    });

    testWidgets('isolates pending changes and ignores an older catalog', (
      tester,
    ) async {
      final saving = Completer<DesktopReply>();
      final stale = Completer<DesktopReply>();
      var reads = 0;
      await _pumpShell(tester, (cmd) async {
        if (cmd is DesktopCommandSessions && ++reads == 2) return stale.future;
        if (cmd is DesktopCommandSelectMode) return saving.future;
        return command(cmd);
      });
      await open(tester, 'a');
      refresh(tester);
      await tester.pump();
      await choose(tester, '自主执行');
      expect(tester.widget<FlintPopoverMenu>(picker).onSelected, isNull);
      expect(find.text('受控审批'), findsOneWidget);
      await open(tester, 'b');
      saving.complete(const DesktopReplyAccepted());
      await tester.pumpAndSettle();
      expect(find.text('受控审批'), findsOneWidget);
      stale.complete(catalog());
      await tester.pumpAndSettle();
      await open(tester, 'a');
      expect(find.text('自主执行'), findsOneWidget);
    });

    testWidgets('keeps the confirmed mode on refusal and locks running turns', (
      tester,
    ) async {
      modes['a'] = AgentMode.fullAuto;
      modes['b'] = AgentMode.ask;
      var attempts = 0;
      await _pumpShell(tester, (cmd) async {
        if (cmd is DesktopCommandSelectMode) {
          attempts++;
          throw const BackendErrorRejected(reason: '请先结束此会话的当前任务或审批');
        }
        return command(cmd);
      });
      await open(tester, 'a');
      await choose(tester, '受控审批');
      expect(find.text('请先结束此会话的当前任务或审批'), findsOneWidget);
      expect(find.text('自主执行'), findsOneWidget);
      await open(tester, 'b');
      expect(find.text('请先结束此会话的当前任务或审批'), findsNothing);
      expect(find.text('只读问答'), findsOneWidget);
      expect(tester.widget<FlintPopoverMenu>(picker).onSelected, isNull);
      await open(tester, 'a');
      final composer = tester.widget<FlintComposer>(find.byType(FlintComposer));
      composer.session!.synchronize(
        const HistoryPage(
          sessionId: 'a',
          turns: [
            HistoryTurn(
              number: 1,
              userText: '执行中',
              assistantText: '',
              askState: AskState.streaming,
              taskId: 'task-1',
              turnId: 'turn-1',
              artifacts: [],
            ),
          ],
        ),
      );
      await tester.pump();
      expect(tester.widget<FlintPopoverMenu>(picker).onSelected, isNull);
      composer.onSelectApprovalMode!(AgentMode.sandboxAuto);
      expect(attempts, 1);
      composer.session!.accept(
        _evt('a', 1, const PayloadTaskStateChanged(state: TaskState.completed)),
      );
      await tester.pumpAndSettle();
      expect(tester.widget<FlintPopoverMenu>(picker).onSelected, isNotNull);
    });

    testWidgets('resyncs a lost acknowledgement without resending', (
      tester,
    ) async {
      await _pumpShell(tester, (cmd) async {
        final reply = await command(cmd);
        if (cmd is DesktopCommandSelectMode) throw const PipeDisconnected();
        return reply;
      });
      await open(tester, 'a');
      await choose(tester, '自主执行');
      expect(find.text('自主执行'), findsOneWidget);
      expect(find.textContaining('请核对当前引擎和权限'), findsOneWidget);
      expect(commands.whereType<DesktopCommandSelectMode>(), hasLength(1));
      expect(commands.whereType<DesktopCommandSend>(), isEmpty);
    });
  });

  testWidgets('费用达到已设上限时确认再发送，取消保留草稿，未知费用直接发送', (tester) async {
    final sends = <DesktopCommandSend>[];
    var known = true;
    await _pumpShell(tester, (cmd) async {
      if (cmd is DesktopCommandSessions) return _cliSessions();
      if (cmd is DesktopCommandReadUsageTotals) {
        final charges = UsageAmounts(
          unknownRequests: WireU64(known ? '0' : '1'),
          subtotals: [
            if (known)
              UsageAmount(
                currency: 'USD',
                confidence: Confidence.reported,
                requestCount: WireU64('1'),
                amount: '10',
              ),
          ],
        );
        return DesktopReplyUsageTotals(
          sessionId: cmd.sessionId,
          totals: SessionUsageTotals(
            requestCount: WireU64('1'),
            original: charges,
            display: charges,
          ),
        );
      }
      if (cmd is DesktopCommandSend) sends.add(cmd);
      return const DesktopReplyAccepted();
    });
    await tester.tap(find.text('普通问答'));
    await tester.pumpAndSettle();
    final composer = tester.widget<FlintComposer>(find.byType(FlintComposer));
    final session = composer.session!;
    session.synchronize(const HistoryPage(sessionId: 'b', turns: []));
    session.setCaughtUp(true);
    session.setCostLimit(10);
    await tester.pumpAndSettle();
    final field = find.descendant(
      of: find.byType(FlintComposer),
      matching: find.byType(TextField),
    );
    await tester.enterText(field, '检查费用');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(find.text('继续发送'), findsOneWidget);
    expect(sends, isEmpty);
    await tester.tap(find.text('取消'));
    await tester.pumpAndSettle();
    expect(sends, isEmpty);
    expect(composer.controller.text, '检查费用');
    final send = find.byKey(const ValueKey('composer-send'));
    await tester.tap(send);
    await tester.pumpAndSettle();
    await tester.tap(find.text('继续发送'));
    await tester.pumpAndSettle();
    expect(sends.single.prompt, '检查费用');
    expect(sends.single.sessionId, 'b');
    known = false;
    session.setCaughtUp(false);
    session.setCaughtUp(true);
    await tester.pumpAndSettle();
    await tester.enterText(field, '继续');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(find.text('继续发送'), findsNothing);
    expect(sends.map((s) => s.prompt), ['检查费用', '继续']);
  });

  testWidgets(
    'model menu exits orchestration even for the same executor and restores both routes',
    (tester) async {
      final settings = _sampleSettings();
      var model = settings.routing.executor!;
      var planner = false;
      final commands = <DesktopCommand>[];
      Future<DesktopReply> command(DesktopCommand cmd) async {
        commands.add(cmd);
        switch (cmd) {
          case DesktopCommandSessions():
            return DesktopReplySessions(
              settings: settings,
              sessions: [
                ChatSession(
                  sessionId: 'first',
                  label: '切换模式',
                  after: WireU64('0'),
                  model: model,
                  planner: planner ? true : null,
                ),
                ChatSession(
                  sessionId: 'second',
                  label: '其他会话',
                  after: WireU64('0'),
                ),
              ],
            );
          case DesktopCommandSelectModel():
            model = cmd.model!;
          case DesktopCommandSelectPlanner():
            planner = cmd.enabled;
          default:
            break;
        }
        return const DesktopReplyAccepted();
      }

      final menu = find.byKey(const ValueKey('composer-model'));
      FlintComposer composer() => tester.widget(find.byType(FlintComposer));
      FlintUsageButton usage() => tester.widget(find.byType(FlintUsageButton));
      Future<void> tap(Finder target) async {
        await tester.tap(target);
        await tester.pumpAndSettle();
      }

      Future<void> choose(String label) async {
        await tap(menu);
        expect(find.text('双模型编排'), findsOneWidget);
        expect(find.text('单独模型'), findsOneWidget);
        expect(
          tester.widget<FlintPopoverMenu>(menu).index,
          composer().orchestrating ? 0 : greaterThan(0),
        );
        await tap(find.text(label));
      }

      Future<void> send(ModelRole role) async {
        await tester.enterText(find.byType(TextField).last, '检查模型');
        await tester.pump();
        await tap(find.byKey(const ValueKey('composer-send')));
        expect(commands.whereType<DesktopCommandSend>().last.role, role);
      }

      await _pumpShell(tester, command);
      await choose('双模型编排');
      expect(composer().orchestrating, isTrue);
      await choose('DeepSeek · DeepSeek V4');
      expect(composer().orchestrating, isFalse);
      expect(commands.whereType<DesktopCommandSelectModel>(), isEmpty);
      await tap(find.text('切换模式'));
      await choose('双模型编排');
      expect(planner, isTrue);
      expect(usage().role, ModelRole.planner);
      expect(usage().secondaryModel?.modelId, model.modelId);
      await tap(find.text('中'));
      await tap(find.text('高'));
      expect(model.reasoningEffort, ReasoningEffort.high);
      expect(planner, isTrue);
      await send(ModelRole.planner);
      await tap(menu);
      expect(find.text('GPT-5.4 Architect → DeepSeek V4'), findsOneWidget);
      await tap(find.text('DeepSeek · DeepSeek V4'));
      expect(planner, isFalse);
      expect(usage().role, ModelRole.executor);
      expect(usage().configuredLimit, 1000000);
      expect(usage().secondaryModel, isNull);
      expect(find.text('高'), findsOneWidget);
      expect(
        find.byKey(const ValueKey('orchestrator-executor-badge')),
        findsNothing,
      );
      await send(ModelRole.executor);
      await choose('双模型编排');
      await choose('OpenAI · GPT-5.4 Architect');
      expect(planner, isFalse);
      expect(model.providerId, 'oa');
      expect(usage().configuredLimit, 400000);
      await tap(find.text('其他会话'));
      await tap(find.text('切换模式'));
      expect(composer().orchestrating, isFalse);
      expect(composer().selectedModel?.providerId, 'oa');
      await tester.pumpWidget(const SizedBox.shrink());
      await _pumpShell(tester, command);
      await tap(find.text('切换模式'));
      expect(composer().orchestrating, isFalse);
      expect(usage().model?.modelId, 'gpt-5.4');
      await send(ModelRole.executor);
      await choose('双模型编排');
      expect(planner, isTrue);
      await send(ModelRole.planner);
    },
  );

  testWidgets(
    'late catalog cannot restore the old planner or executor after selection',
    (tester) async {
      final stale = Completer<DesktopReply>();
      final settings = _sampleSettings();
      final catalog = DesktopReplySessions(
        settings: settings,
        sessions: [
          ChatSession(
            sessionId: 'a',
            label: '规划中',
            after: WireU64('0'),
            model: settings.routing.executor,
            planner: true,
          ),
          ChatSession(sessionId: 'b', label: '普通会话', after: WireU64('0')),
        ],
      );
      var reads = 0;
      await _pumpShell(tester, (cmd) async {
        if (cmd is DesktopCommandSessions) {
          if (++reads == 2) return stale.future;
          return catalog;
        }
        return const DesktopReplyAccepted();
      });
      await tester.tap(find.text('规划中'));
      await tester.pumpAndSettle();
      final sidebar = tester.widget<FlintSidebar>(find.byType(FlintSidebar));
      sidebar.onPinSession!(sidebar.sessions.first, true);
      await tester.pump();
      expect(reads, 2);
      await tester.tap(find.byKey(const ValueKey('composer-model')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('OpenAI · GPT-5.4 Architect'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('普通会话'));
      await tester.pumpAndSettle();
      stale.complete(catalog);
      await tester.pumpAndSettle();
      await tester.tap(find.text('规划中'));
      await tester.pumpAndSettle();
      final composer = tester.widget<FlintComposer>(find.byType(FlintComposer));
      expect(composer.orchestrating, isFalse);
      expect(composer.selectedModel?.providerId, 'oa');
    },
  );

  testWidgets('未配置编排时从模型菜单直接打开路由设置', (tester) async {
    await _pumpShell(
      tester,
      (cmd) async => cmd is DesktopCommandSessions
          ? _cliSessions()
          : const DesktopReplyAccepted(),
    );
    await tester.tap(find.byKey(const ValueKey('composer-model')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('双模型编排'));
    await tester.pumpAndSettle();
    expect(find.text('编排方式'), findsOneWidget);
    expect(find.text('高级压缩设置'), findsOneWidget);
  });

  testWidgets(
    'planner survives creation, restart, effort, refresh and resync',
    (tester) async {
      final commands = <DesktopCommand>[];
      final settings = _sampleSettings();
      var created = false;
      var planner = false;
      var loseReply = false;
      var model = settings.routing.executor;
      ChatSession session() => ChatSession(
        sessionId: 'chat-1',
        label: '编排会话',
        after: WireU64('0'),
        planner: planner ? true : null,
        model: model,
      );
      Future<DesktopReply> command(DesktopCommand cmd) async {
        commands.add(cmd);
        switch (cmd) {
          case DesktopCommandSessions():
            return DesktopReplySessions(
              settings: settings,
              sessions: [if (created) session()],
            );
          case DesktopCommandCreate():
            created = true;
            return DesktopReplyCreated(session: session());
          case DesktopCommandSelectPlanner():
            planner = cmd.enabled;
            if (loseReply) throw const PipeDisconnected();
          case DesktopCommandSelectModel():
            model = cmd.model;
          default:
            break;
        }
        return const DesktopReplyAccepted();
      }

      FlintComposer composer() =>
          tester.widget<FlintComposer>(find.byType(FlintComposer));
      Future<void> refresh() async {
        final sidebar = tester.widget<FlintSidebar>(find.byType(FlintSidebar));
        sidebar.onPinSession!(sidebar.sessions.single, true);
        await tester.pumpAndSettle();
      }

      await _pumpShell(tester, command);
      composer().onToggleOrchestration(true);
      await tester.pumpAndSettle();
      expect(commands.whereType<DesktopCommandSelectPlanner>(), isEmpty);
      await tester.enterText(find.byType(TextField).last, '检查进度');
      await tester.pump();
      await tester.tap(find.byTooltip('发送 (Enter)'));
      await tester.pumpAndSettle();
      final select = commands.whereType<DesktopCommandSelectPlanner>().single;
      final send = commands.whereType<DesktopCommandSend>().single;
      expect((select.sessionId, select.enabled), ('chat-1', true));
      expect(commands.indexOf(select), lessThan(commands.indexOf(send)));
      expect(send.role, ModelRole.planner);

      await tester.pumpWidget(const SizedBox.shrink());
      await _pumpShell(tester, command);
      expect(composer().orchestrating, isFalse);
      await tester.tap(find.text('编排会话'));
      await tester.pumpAndSettle();
      expect(composer().orchestrating, isTrue);
      await tester.tap(find.text('中'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('极高'));
      await tester.pumpAndSettle();
      expect(model?.reasoningEffort, ReasoningEffort.xHigh);
      expect(composer().orchestrating, isTrue);
      await refresh();
      expect(composer().orchestrating, isTrue);
      composer().onToggleOrchestration(false);
      await tester.pumpAndSettle();
      expect(planner, isFalse);
      planner = true;
      await refresh();
      expect(composer().orchestrating, isTrue);
      planner = false;
      await refresh();
      expect(composer().orchestrating, isFalse);
      loseReply = true;
      composer().onToggleOrchestration(true);
      await tester.pumpAndSettle();
      expect(composer().orchestrating, isTrue);
      expect(composer().onResync, isNull);
      expect(commands.whereType<DesktopCommandSend>(), hasLength(1));
    },
  );

  testWidgets(
    'a paged planner stays selected on rejection and clears on CLI selection',
    (tester) async {
      await _pumpShell(tester, (cmd) async {
        if (cmd is DesktopCommandSessions) {
          final first = cmd.before == null;
          return DesktopReplySessions(
            settings: _sampleSettings(),
            workspaces: _cliSessions().workspaces,
            nextBefore: first ? 2 : null,
            sessions: [
              if (first)
                _cliSessions().sessions.last
              else
                ChatSession(
                  sessionId: 'chat-1',
                  label: '较早的编排',
                  after: WireU64('0'),
                  workspaceId: 1,
                  planner: true,
                ),
            ],
          );
        }
        if (cmd is DesktopCommandSelectPlanner && !cmd.enabled) {
          throw const BackendErrorRejected(reason: '切换失败');
        }
        return const DesktopReplyAccepted();
      });
      tester.widget<FlintSidebar>(find.byType(FlintSidebar)).onLoadMore();
      await tester.pumpAndSettle();
      await tester.tap(find.text('较早的编排'));
      await tester.pumpAndSettle();
      FlintComposer composer() =>
          tester.widget<FlintComposer>(find.byType(FlintComposer));
      expect(composer().orchestrating, isTrue);
      // A catalog refresh replaces the sidebar with page one. The selected
      // session still owns the composer, including subsequent engine changes.
      final sidebar = tester.widget<FlintSidebar>(find.byType(FlintSidebar));
      sidebar.onPinSession!(sidebar.sessions.first, true);
      await tester.pumpAndSettle();
      expect(composer().orchestrating, isTrue);
      expect(composer().selectedWorkspace?.workspaceId, 1);
      composer().onToggleOrchestration(false);
      await tester.pumpAndSettle();
      expect(find.text('切换失败'), findsOneWidget);
      expect(composer().orchestrating, isTrue);
      composer().onSelectCli();
      await tester.pumpAndSettle();
      expect(composer().useCli, isTrue);
      expect(composer().orchestrating, isFalse);
      composer().onToggleOrchestration(true);
      await tester.pumpAndSettle();
      expect(composer().useCli, isFalse);
      expect(composer().orchestrating, isTrue);
    },
  );

  testWidgets(
    'CLI selection waits for acceptance, isolates drafts and rolls back on refusal',
    (tester) async {
      final selection = Completer<DesktopReply>();
      final commands = <DesktopCommand>[];
      await _pumpShell(tester, (cmd) async {
        commands.add(cmd);
        return switch (cmd) {
          DesktopCommandSessions() => _cliSessions(),
          DesktopCommandSelectCli() => selection.future,
          DesktopCommandSelectModel() => throw const BackendErrorRejected(
            reason: '模型已停用',
          ),
          _ => const DesktopReplyAccepted(),
        };
      });
      await tester.tap(find.text('项目问答'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField).last, '本轮输入');
      await tester.tap(find.text('DeepSeek V4'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('只读 CLI · 每轮审批'));
      await tester.pumpAndSettle();
      expect(find.text('正在确认引擎…'), findsOneWidget);
      final blocked = tester.widget<FlintButton>(
        find.byKey(const ValueKey('composer-send')),
      );
      expect(blocked.onPressed, isNull);
      await tester.tap(find.text('普通问答'));
      await tester.pumpAndSettle();
      expect(find.text('本轮输入'), findsNothing);
      final other = tester.widget<FlintComposer>(find.byType(FlintComposer));
      expect(other.canUseCli, isFalse);
      expect(other.selectedWorkspace, isNull);
      await tester.enterText(find.byType(TextField).last, '另一个草稿');
      selection.complete(const DesktopReplyAccepted());
      await tester.pumpAndSettle();
      expect(find.text('另一个草稿'), findsOneWidget);
      expect(commands.whereType<DesktopCommandSend>(), isEmpty);
      expect(commands.whereType<DesktopCommandSendCli>(), isEmpty);
      await tester.tap(find.text('项目问答'));
      await tester.pumpAndSettle();
      expect(find.text('本轮输入'), findsOneWidget);
      await tester.tap(find.text('只读 CLI'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('DeepSeek · DeepSeek V4'));
      await tester.pumpAndSettle();
      expect(find.text('模型已停用'), findsOneWidget);
      expect(find.text('只读 CLI'), findsOneWidget);
      await tester.tap(find.byTooltip('发送 (Enter)'));
      await tester.pumpAndSettle();
      final sent = commands.whereType<DesktopCommandSendCli>().single;
      expect((sent.sessionId, sent.prompt), ('a', '本轮输入'));
      expect(commands.whereType<DesktopCommandSend>(), isEmpty);
    },
  );

  testWidgets('lost engine acknowledgement resyncs before a manual send', (
    tester,
  ) async {
    var sessions = 0;
    final commands = <DesktopCommand>[];
    await _pumpShell(tester, (cmd) async {
      commands.add(cmd);
      if (cmd is DesktopCommandSessions) {
        sessions++;
        if (sessions == 2) throw const PipeDisconnected();
        return _cliSessions(cli: sessions > 1);
      }
      if (cmd is DesktopCommandSelectCli) throw const PipeDisconnected();
      return const DesktopReplyAccepted();
    });
    await tester.tap(find.text('项目问答'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField).last, '再确认');
    await tester.tap(find.text('DeepSeek V4'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('只读 CLI · 每轮审批'));
    await tester.pumpAndSettle();
    expect(
      tester
          .widget<FlintButton>(find.byKey(const ValueKey('composer-send')))
          .onPressed,
      isNull,
    );
    await tester.tap(find.text('重新同步引擎'));
    await tester.pumpAndSettle();
    expect(find.text('再确认'), findsOneWidget);
    expect(find.text('只读 CLI'), findsOneWidget);
    expect(commands.whereType<DesktopCommandSelectCli>(), hasLength(1));
    expect(commands.whereType<DesktopCommandSendCli>(), isEmpty);
    await tester.tap(find.byTooltip('发送 (Enter)'));
    await tester.pumpAndSettle();
    expect(commands.whereType<DesktopCommandSendCli>().single.prompt, '再确认');
  });

  testWidgets(
    'two CLI approvals disclose the worktree and preserve ordered Codex arguments',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1100, 940));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      final replies = <BackendControlReply>[];
      final controller = _makeController(
        command: (cmd) async {
          if (cmd is DesktopCommandControl) {
            replies.add(cmd.command as BackendControlReply);
          }
          return const DesktopReplyAccepted();
        },
      );
      addTearDown(controller.dispose);
      controller.synchronize(
        const HistoryPage(
          sessionId: 's-1',
          turns: [
            HistoryTurn(
              number: 1,
              userText: '只读问题',
              assistantText: '',
              askState: AskState.streaming,
              taskId: 'task-1',
              turnId: 'turn-1',
              artifacts: [],
            ),
          ],
        ),
      );
      controller.setCaughtUp(true);
      var seq = 0;
      void publish(Payload payload) =>
          controller.accept(_evt('s-1', ++seq, payload));
      publish(const PayloadTaskStateChanged(state: TaskState.awaitingApproval));
      publish(
        const PayloadApprovalRequested(
          requestId: 'prepare',
          callId: 'one',
          operation: 'cli_prepare',
          target: r'D:\tree',
          arguments: [r'D:\repo', 'branch', 'base'],
          impact: '创建分支',
          risk: '保留目录',
        ),
      );
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: Scaffold(
            body: Row(
              children: [
                Expanded(child: FlintTranscript(session: controller)),
                SizedBox(
                  width: 300,
                  child: FlintInspector(
                    session: controller,
                    tab: 2,
                    visible: true,
                    onTabChanged: (_) {},
                    onClose: () {},
                  ),
                ),
              ],
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('准备工作树 · 第一步'), findsNWidgets(2));
      expect(find.text('正在思考…'), findsNothing);
      expect(find.text('base'), findsNWidgets(2));
      await tester.tap(find.text('仅允许一次').first);
      await tester.pumpAndSettle();
      expect(replies.single.requestId, 'prepare');
      expect(replies.single.approved, isTrue);
      expect(controller.pendingCount, 0);
      publish(
        const PayloadApprovalResolved(requestId: 'prepare', approved: true),
      );
      publish(
        const PayloadWorktreeUpdated(
          path: r'D:\tree',
          branch: 'topic',
          dirty: true,
        ),
      );
      final args = [
        'exec',
        '--json',
        'a b',
        '',
        '"quoted"',
        ...List.generate(15, (i) => 'option-$i'),
      ];
      publish(
        PayloadApprovalRequested(
          requestId: 'launch',
          callId: 'two',
          operation: 'cli_codex',
          target: r'D:\tools\codex.exe',
          arguments: args,
          impact: '模型 local · 127.0.0.1:8080',
          risk: '费用未知',
        ),
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('topic'), findsOneWidget);
      expect(find.text('启动 Codex 本机问答 · 第二步'), findsNWidgets(2));
      expect(find.text(args.map(jsonEncode).join('\n')), findsNWidgets(2));
      expect(find.text('模型 local · 127.0.0.1:8080'), findsNWidgets(2));
      expect(find.text('撤销本轮'), findsNothing);
      expect(controller.pendingCount, 1);
      String? copied;
      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method == 'Clipboard.setData') {
          copied = (call.arguments as Map)['text'] as String;
        }
        return null;
      });
      addTearDown(
        () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
      );
      await tester.tap(find.byTooltip('按顺序复制全部参数（JSON）').last);
      await tester.pumpAndSettle();
      expect(jsonDecode(copied!), args);
      await tester.tap(find.text('拒绝').last);
      await tester.pumpAndSettle();
      expect(replies, hasLength(2));
      expect(
        (replies.last.requestId, replies.last.approved),
        ('launch', false),
      );
      publish(
        const PayloadApprovalResolved(requestId: 'launch', approved: false),
      );
      publish(const PayloadTaskStateChanged(state: TaskState.cancelled));
      await tester.pumpAndSettle();
      expect(controller.approval, isNull);
      expect(find.textContaining('topic'), findsOneWidget);
      expect(find.text('当前无待办审批'), findsOneWidget);
    },
  );

  testWidgets('Instant theme toggle syncs DWM setTheme channel', (
    tester,
  ) async {
    final calls = <MethodCall>[];
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(const MethodChannel('flint/window'), (
          call,
        ) async {
          calls.add(call);
          return null;
        });
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(const MethodChannel('flint/window'), null);
    });

    await tester.pumpWidget(const Flint(desktop: true));
    await tester.pump();
    expect(calls.where((c) => c.method == 'setTheme'), isNotEmpty);
    final initialDark =
        (calls.last.arguments as Map<Object?, Object?>)['dark'] as bool;
    // Desktop defaults to Light theme.
    expect(initialDark, isFalse);

    await tester.tap(find.byTooltip('切换到暗色主题'));
    await tester.pump();
    final toggledDark =
        (calls.last.arguments as Map<Object?, Object?>)['dark'] as bool;
    expect(toggledDark, isTrue);
    final chrome = calls.last.arguments as Map<Object?, Object?>;
    expect(chrome['captionColor'], 0xff101012);
    expect(
      chrome['borderColor'],
      Color.alphaBlend(
        FlintPalette.dark.divider,
        FlintPalette.dark.bg,
      ).toARGB32(),
    );
  });

  testWidgets(
    'FlintPopoverMenu content-fits Effort vs Model width, has zero 默认, and leaves zero sticky focus',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1000, 700));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      var selectedModel = const ModelRef(
        providerId: 'ds',
        modelId: 'deepseek-chat',
        reasoningEffort: ReasoningEffort.medium,
      );
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.dark),
          home: Scaffold(
            body: Center(
              child: Row(
                mainAxisSize: MainAxisSize.min,
                spacing: 12,
                children: [
                  FlintPopoverMenu(
                    label: 'DeepSeek V4',
                    options: const [
                      'DeepSeek · DeepSeek V4',
                      'OpenAI · GPT-5.4 Architect',
                    ],
                    index: 0,
                    onSelected: (_) {},
                  ),
                  EffortPicker(
                    model: selectedModel,
                    onChanged: (next) => selectedModel = next,
                  ),
                ],
              ),
            ),
          ),
        ),
      );

      await tester.tap(find.text('中'));
      await tester.pumpAndSettle();
      expect(find.text('默认'), findsNothing);
      expect(find.text('极高'), findsOneWidget);
      final effortMenuBox = tester.getSize(
        find
            .ancestor(
              of: find.text('极高'),
              matching: find.byType(RepaintBoundary),
            )
            .first,
      );

      await tester.tap(find.text('极高'));
      await tester.pumpAndSettle();
      expect(selectedModel.reasoningEffort, ReasoningEffort.xHigh);
      // Mouse selection must not leave sticky focus on the trigger button.
      final effortBtn = tester.widget<TextButton>(
        find.ancestor(of: find.text('中'), matching: find.byType(TextButton)),
      );
      expect(effortBtn.focusNode?.hasFocus, isFalse);

      await tester.tap(find.text('DeepSeek V4'));
      await tester.pumpAndSettle();
      final modelMenuBox = tester.getSize(
        find
            .ancestor(
              of: find.text('OpenAI · GPT-5.4 Architect'),
              matching: find.byType(RepaintBoundary),
            )
            .first,
      );
      expect(modelMenuBox.width, greaterThan(effortMenuBox.width));
    },
  );

  testWidgets('Workflow joins replacement results to the cumulative diff', (
    tester,
  ) async {
    const path = 'src/a (draft).dart';
    const diff = '--- a/$path\n+++ b/$path\n@@ -1,1 +1,2 @@\n-old\n+one\n+two';
    await _pumpWorkflow(
      tester,
      [
        const PayloadToolStarted(callId: 'first', tool: 'replace_in_file'),
        PayloadToolCompleted(
          callId: 'first',
          success: true,
          output: InlineText('Replaced 2 occurrence(s) in $path (+4 -3)'),
        ),
        const PayloadToolStarted(
          callId: 'again',
          tool: 'replace_in_file',
          detail: 'src/…',
        ),
        PayloadToolCompleted(
          callId: 'again',
          success: true,
          output: InlineText(
            'Replaced 1 occurrence(s) in SRC/a (draft).dart (+1 -1)',
          ),
        ),
        const PayloadToolStarted(callId: 'other', tool: 'replace_in_file'),
        PayloadToolCompleted(
          callId: 'other',
          success: true,
          output: InlineText('Replaced 3 occurrence(s) in lib/b.dart (+6 -5)'),
        ),
      ],
      artifacts: [
        HistoryArtifact(
          callId: 'snapshot',
          kind: ArtifactKind.diff,
          body: HistoryBodyInline(text: InlineText(diff)),
        ),
      ],
    );
    expect(find.text('已更改 2 个文件'), findsOneWidget);
    expect(find.text(path), findsOneWidget);
    expect(find.text('lib/b.dart'), findsOneWidget);
    await tester.tap(find.text('已修改 2 个文件'));
    await tester.pumpAndSettle();
    expect(find.text('a (draft).dart'), findsNWidgets(2));
    expect(find.text('+2'), findsNWidgets(3));
    expect(find.text('-1'), findsNWidgets(3));
    expect(find.text('+6'), findsNWidgets(2));
    expect(find.text('-5'), findsNWidgets(2));
    await tester.tap(find.text('a (draft).dart').first);
    await tester.pumpAndSettle();
    expect(tester.widget<FlintDiffView>(find.byType(FlintDiffView)).text, diff);
  });

  testWidgets('Workflow DOM page content alone cannot create a file change', (
    tester,
  ) async {
    await _pumpWorkflow(tester, [
      const PayloadToolStarted(callId: 'page', tool: 'browser_inspect'),
      PayloadToolCompleted(
        callId: 'page',
        success: true,
        output: InlineText(
          jsonEncode({
            'text': '{"screenshot":{"path":"page.png"}}',
            'elements': {'links': 1, 'buttons': 0, 'inputs': 0},
          }),
        ),
      ),
    ]);
    expect(find.textContaining('已更改'), findsNothing);
    await tester.tap(find.text('已读取 1 项'));
    await tester.pumpAndSettle();
    expect(find.text('已读取'), findsOneWidget);
    expect(find.text('已编辑'), findsNothing);
  });

  testWidgets('Workflow counts only saved browser screenshots as edits', (
    tester,
  ) async {
    const path = 'images/view.png';
    await _pumpWorkflow(
      tester,
      [
        const PayloadToolStarted(
          callId: 'capture',
          tool: 'browser_inspect',
          detail: r'.\images\view.png',
        ),
        const PayloadToolCompleted(callId: 'capture', success: true),
        const PayloadToolStarted(callId: 'replay', tool: 'browser_inspect'),
        PayloadToolCompleted(
          callId: 'replay',
          success: true,
          output: InlineText(
            '{"screenshot":{"path":"images/view.PNG","dimensions":[800,600]}}',
          ),
        ),
        const PayloadToolStarted(callId: 'dom', tool: 'browser_inspect'),
        PayloadToolCompleted(
          callId: 'dom',
          success: true,
          output: InlineText(
            '{"text":"screenshot view.png","elements":{"links":1}}',
          ),
        ),
        const PayloadToolStarted(callId: 'invalid', tool: 'browser_inspect'),
        PayloadToolCompleted(
          callId: 'invalid',
          success: true,
          output: InlineText('{"screenshot":{"path":"notes.txt"}}'),
        ),
        const PayloadToolStarted(
          callId: 'failed',
          tool: 'browser_inspect',
          detail: 'images/missing.png',
        ),
        const PayloadToolCompleted(callId: 'failed', success: false),
      ],
      artifacts: [
        HistoryArtifact(
          callId: 'image-snapshot',
          kind: ArtifactKind.diff,
          body: HistoryBodyInline(
            text: InlineText('--- a/$path\n+++ b/$path\n'),
          ),
        ),
      ],
    );
    expect(find.text('已更改 1 个文件'), findsOneWidget);
    expect(find.text(path), findsOneWidget);
    await tester.tap(find.text('已读取 2 项 · 已修改 1 个文件 · 已执行 1 项工具'));
    await tester.pumpAndSettle();
    expect(find.text('view.png'), findsNWidgets(2));
    expect(find.text('已读取'), findsNWidgets(2));
    expect(find.text('失败'), findsOneWidget);
  });

  testWidgets(
    'Snapshot changes match Windows edit paths once and share lazy paged diffs',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1100, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      const first =
          '--- a/src/game.ts\n+++ b/src/game.ts\n@@ -1,1 +1,2 @@\n-old\n+first\n';
      final last = '+${'x' * 4100}\n';
      final offsets = <int>[];
      var reviews = 0;
      final controller = _makeController(
        command: (cmd) async {
          if (cmd is DesktopCommandReadArtifact) {
            expect(cmd.callId, 'diff-snapshot-current');
            offsets.add(cmd.offset);
            return cmd.offset == 0
                ? DesktopReplyArtifactPage(
                    text: first,
                    nextOffset: first.length,
                  )
                : DesktopReplyArtifactPage(text: last);
          }
          return const DesktopReplyAccepted();
        },
      );
      addTearDown(controller.dispose);
      final page = HistoryPage(
        sessionId: 's-1',
        turns: [
          HistoryTurn(
            number: 1,
            userText: '更新',
            assistantText: '完成',
            askState: AskState.answered,
            taskId: 'task-1',
            turnId: 'turn-1',
            artifacts: [
              HistoryArtifact(
                callId: 'diff-snapshot-current',
                kind: ArtifactKind.diff,
                body: HistoryBodyExternal(
                  blob: BlobRef(
                    hash: 'abc',
                    bytes: WireU64('${first.length + last.length}'),
                    mediaType: 'text/plain',
                    preview: InlineText(first),
                  ),
                ),
              ),
            ],
          ),
        ],
      );
      controller.synchronize(page);
      Widget transcript() => MaterialApp(
        theme: buildFlintTheme(Brightness.light),
        home: Scaffold(
          body: FlintTranscript(
            session: controller,
            onOpenChanges: () => reviews++,
          ),
        ),
      );
      await tester.pumpWidget(transcript());
      await tester.pumpAndSettle();
      expect(find.text('src/game.ts'), findsOneWidget);
      expect(find.textContaining('项文件变更'), findsNothing);
      controller.accept(
        _evt(
          's-1',
          1,
          const PayloadToolStarted(callId: 'edit', tool: 'create_file'),
        ),
      );
      controller.accept(
        _evt(
          's-1',
          2,
          PayloadToolCompleted(
            callId: 'edit',
            success: true,
            output: InlineText(r'Wrote 4200 bytes to \\?\D:\demo\src\game.ts'),
          ),
        ),
      );
      controller.accept(
        _evt(
          's-1',
          3,
          const PayloadToolStarted(
            callId: 'edit2',
            tool: 'apply_patch',
            detail: r'.\src\game.ts',
          ),
        ),
      );
      controller.accept(
        _evt(
          's-1',
          4,
          const PayloadToolCompleted(callId: 'edit2', success: true),
        ),
      );
      controller.accept(
        _evt(
          's-1',
          5,
          const PayloadTaskStateChanged(state: TaskState.completed),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('已更改 1 个文件'), findsOneWidget);
      expect(find.text('TS'), findsOneWidget);
      expect(find.text('+2'), findsOneWidget);
      expect(find.text('-1'), findsOneWidget);
      expect(offsets, isEmpty);
      await tester.tap(find.text('src/game.ts'));
      await tester.pumpAndSettle();
      expect(offsets, [0]);
      expect(find.byType(FlintDiffView), findsOneWidget);
      await tester.tap(find.text('继续读取'));
      await tester.pumpAndSettle();
      expect(offsets, [0, first.length]);
      expect(
        tester.widget<FlintDiffView>(find.byType(FlintDiffView)).text,
        first + last,
      );
      await tester.tap(find.text('src/game.ts'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('审查'));
      await tester.pumpAndSettle();
      expect(reviews, 1);
      await tester.tap(find.textContaining('2 项工具活动'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('已修改 1 个文件'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('game.ts').first);
      await tester.pumpAndSettle();
      expect(find.byType(FlintDiffView), findsOneWidget);
      expect(find.textContaining(r'\\?\'), findsNothing);
      expect(offsets, [0, first.length]);
    },
  );

  testWidgets(
    'FlintTranscript renders chronological interleaved timeline, 3-level nested tools, diff badges, external paging, and clean error localization',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1100, 820));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      var artifactReads = 0;
      final controller = _makeController(
        command: (cmd) async {
          if (cmd is DesktopCommandReadArtifact) {
            artifactReads++;
            return const DesktopReplyArtifactPage(
              text: 'FULL-EXTERNAL-LOG-LINE-1\nFULL-EXTERNAL-LOG-LINE-2',
              nextOffset: null,
            );
          }
          return const DesktopReplyAccepted();
        },
      );
      addTearDown(controller.dispose);

      controller.synchronize(
        HistoryPage(
          sessionId: 's-1',
          turns: [
            HistoryTurn(
              number: 1,
              userText: '帮我修改入口并跑测试',
              assistantText: '',
              askState: AskState.streaming,
              taskId: 'task-1',
              turnId: 'turn-1',
              artifacts: [
                HistoryArtifact(
                  callId: 'c-2',
                  kind: ArtifactKind.tool,
                  body: HistoryBodyExternal(
                    blob: BlobRef(
                      hash: 'abc123',
                      bytes: WireU64('4800'),
                      mediaType: 'text/plain',
                      preview: InlineText('preview-line'),
                    ),
                  ),
                ),
              ],
            ),
          ],
        ),
      );

      controller.accept(
        _evt(
          's-1',
          1,
          const PayloadTaskStateChanged(state: TaskState.running),
          tsMs: 1000,
        ),
      );
      controller.accept(
        _evt(
          's-1',
          2,
          const PayloadThinkingDelta(text: '先检查入口文件结构'),
          tsMs: 1200,
        ),
      );
      controller.accept(
        _evt(
          's-1',
          3,
          const PayloadTextDelta(text: '我将先应用补丁再运行验证。'),
          tsMs: 1400,
        ),
      );
      controller.accept(
        _evt(
          's-1',
          4,
          const PayloadToolStarted(callId: 'c-1', tool: 'apply_patch'),
          tsMs: 1500,
        ),
      );
      controller.accept(
        _evt(
          's-1',
          5,
          PayloadToolCompleted(
            callId: 'c-1',
            success: true,
            output: InlineText(
              '@@ -1,2 +1,3 @@\n-old line\n+new line 1\n+new line 2',
            ),
          ),
          tsMs: 1900,
        ),
      );
      controller.accept(
        _evt(
          's-1',
          6,
          const PayloadToolStarted(callId: 'c-2', tool: 'run_shell'),
          tsMs: 2000,
        ),
      );
      controller.accept(
        _evt(
          's-1',
          7,
          PayloadBlobRef(
            callId: 'c-2',
            blob: BlobRef(
              hash: 'abc123',
              bytes: WireU64('4800'),
              mediaType: 'text/plain',
              preview: InlineText('preview-line'),
            ),
          ),
          tsMs: 2200,
        ),
      );
      controller.accept(
        _evt(
          's-1',
          8,
          const PayloadToolCompleted(callId: 'c-2', success: true),
          tsMs: 2500,
        ),
      );
      controller.accept(
        _evt(
          's-1',
          9,
          const PayloadError(
            code: 'incomplete',
            message: 'Ask did not produce a complete answer',
            retryable: true,
          ),
          tsMs: 3000,
        ),
      );
      expect(
        controller.needsSnapshot(
          EventPage(
            head: WireU64('10'),
            events: [
              _evt(
                's-1',
                10,
                const PayloadTaskStateChanged(state: TaskState.failed),
              ),
            ],
          ),
        ),
        isTrue,
      );
      controller.accept(
        _evt(
          's-1',
          10,
          const PayloadTaskStateChanged(state: TaskState.failed),
          tsMs: 3000,
        ),
      );

      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.dark),
          home: Scaffold(body: FlintTranscript(session: controller)),
        ),
      );
      await tester.pumpAndSettle();

      // Master workflow capsule rolls up duration + thinking + tools cleanly,
      // no debug metadata spam, no orphaned "工具输出", localized error.
      expect(find.textContaining('用时 2秒'), findsOneWidget);
      expect(find.textContaining('Completed'), findsNothing);
      expect(find.text('工具输出'), findsNothing);
      expect(find.text('模型未返回完整回答，可重试或更换模型。'), findsOneWidget);

      // Expand Master Workflow capsule downward first (thinking segment is first).
      await tester.tap(find.textContaining('用时 2秒'));
      await tester.pumpAndSettle();

      // Thinking unfolds downward.
      await tester.tap(find.textContaining('思考过程'));
      await tester.pumpAndSettle();
      expect(find.text('先检查入口文件结构'), findsOneWidget);

      // Expand second Master Workflow capsule (the tool batch after text) downward.
      await tester.tap(find.textContaining('2 项工具活动'));
      await tester.pumpAndSettle();

      // Level-1 batch summary unfolds Level-2 activity rows with semantic +2 -1 badges.
      await tester.tap(find.textContaining('已修改 1 个文件 · 已运行 1 条命令'));
      await tester.pumpAndSettle();
      expect(find.text('apply_patch'), findsOneWidget);
      expect(find.text('已更改 1 个文件'), findsOneWidget);
      expect(find.text('+2'), findsNWidgets(2));
      expect(find.text('-1'), findsNWidgets(2));

      // Level-2 row unfolds Level-3 inline diff.
      await tester.tap(find.text('apply_patch'));
      await tester.pumpAndSettle();
      expect(find.byType(FlintDiffView), findsOneWidget);

      // Level-2 external artifact row loads external blob on demand.
      await tester.tap(find.text('run_shell'));
      await tester.pumpAndSettle();
      expect(artifactReads, 1);
      expect(find.textContaining('FULL-EXTERNAL-LOG-LINE-1'), findsOneWidget);
    },
  );

  testWidgets(
    'FlintShell toggles single Inspector button, persists drag resize widths, switches Orchestrator mode, and opens Settings & Usage cleanly',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1280, 820));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      final commands = <DesktopCommand>[];
      final settings = _sampleSettings(withPlanner: true);
      final sessionMeta = ChatSession(
        sessionId: 's-main',
        label: '重构工作台',
        after: WireU64('0'),
        workspaceId: 1,
        model: settings.routing.executor,
      );

      Future<DesktopReply> handleCommand(DesktopCommand cmd) async {
        commands.add(cmd);
        return switch (cmd) {
          DesktopCommandSessions() => DesktopReplySessions(
            sessions: [sessionMeta],
            workspaces: const [
              Workspace(
                workspaceId: 1,
                name: 'Flint',
                rootPath: r'C:\work\flint',
              ),
            ],
            settings: settings,
          ),
          DesktopCommandWorkspaceStatus() => const DesktopReplyWorkspaceStatus(
            branch: 'main',
            direct: true,
          ),
          DesktopCommandChanges() => const DesktopReplyChanges(files: []),
          DesktopCommandCompactContext() => const DesktopReplyContextCompaction(
            state: CompactionState.empty,
          ),
          _ => const DesktopReplyAccepted(),
        };
      }

      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.dark),
          home: FlintShell(
            dark: true,
            onToggleTheme: () {},
            command: handleCommand,
            feedFactory: (meta) => SessionFeed(
              HistoryPipe.desktop,
              SessionCursor(sessionId: meta.sessionId, after: meta.after),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      // Single inspector toggle opens AND closes cleanly.
      final toggle = find.byKey(const ValueKey('inspector-toggle'));
      expect(toggle, findsOneWidget);
      await tester.tap(toggle);
      await tester.pumpAndSettle();
      expect(find.text('检查器'), findsOneWidget);

      await tester.tap(toggle);
      await tester.pumpAndSettle();
      expect(find.text('检查器'), findsNothing);

      // Select existing session so composer + usage button are active.
      await tester.tap(find.text('重构工作台'));
      await tester.pumpAndSettle();
      final composer = tester.widget<FlintComposer>(find.byType(FlintComposer));
      composer.session!.synchronize(
        const HistoryPage(sessionId: 's-main', turns: []),
      );
      await tester.pumpAndSettle();
      expect(find.byType(FlintTranscript), findsNothing);

      // Empty sessions need a transcript surface for command results too.
      await tester.enterText(find.byType(TextField).last, '/compact');
      await tester.pumpAndSettle();
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(
        commands.whereType<DesktopCommandCompactContext>().single.sessionId,
        's-main',
      );
      expect(
        find.descendant(
          of: find.byType(FlintTranscript),
          matching: find.text('当前暂无需要压缩的已完成对话'),
        ),
        findsOneWidget,
      );
      await tester.tap(find.byTooltip('关闭压缩提示'));
      await tester.pumpAndSettle();
      expect(find.byType(FlintTranscript), findsNothing);

      // Verify the Send button is pinned to the right edge of the composer card.
      final composerBox = tester.getRect(
        find.byKey(const ValueKey('composer-card')),
      );
      final sendBox = tester.getRect(
        find.byKey(const ValueKey('composer-send')),
      );
      final modelBox = tester.getRect(find.text('DeepSeek V4'));
      expect(sendBox.left, greaterThan(modelBox.right + 120));
      expect(composerBox.right - sendBox.right, lessThan(24));

      // Standalone Orchestrator entry in model menu toggles orchestration and sends with ModelRole.planner.
      await tester.tap(find.text('DeepSeek V4'));
      await tester.pumpAndSettle();
      expect(find.text('双模型编排'), findsOneWidget);
      await tester.tap(find.text('双模型编排'));
      await tester.pumpAndSettle();

      await tester.enterText(find.byType(TextField).last, '执行架构检查');
      await tester.pump();
      await tester.tap(find.byTooltip('发送 (Enter)'));
      await tester.pumpAndSettle();

      final sendCmd = commands.whereType<DesktopCommandSend>().single;
      expect(sendCmd.role, ModelRole.planner);
      expect(sendCmd.prompt, '执行架构检查');

      // Usage popover opens and closes with zero sticky focus highlight.
      await tester.tap(find.byTooltip('本轮用量与费用'));
      await tester.pumpAndSettle();
      expect(find.text('上下文水位'), findsOneWidget);
      await tester.tap(find.byTooltip('本轮用量与费用'));
      await tester.pumpAndSettle();
      expect(find.text('上下文水位'), findsNothing);
      final usageBtn = tester.widget<TextButton>(
        find.descendant(
          of: find.byTooltip('本轮用量与费用'),
          matching: find.byType(TextButton),
        ),
      );
      expect(usageBtn.focusNode?.hasFocus, isFalse);

      // Drag left resize handle persists DesktopCommandSetWidths.
      final resizeRegion = find
          .byWidgetPredicate(
            (w) =>
                w is MouseRegion && w.cursor == SystemMouseCursors.resizeColumn,
          )
          .first;
      await tester.drag(resizeRegion, const Offset(32, 0));
      await tester.pumpAndSettle();
      final widthCmd = commands.whereType<DesktopCommandSetWidths>().last;
      expect(widthCmd.leftWidth, greaterThan(248));

      await tester.tap(find.text('设置'));
      await tester.pumpAndSettle();
      expect(find.byType(FlintSettings), findsOneWidget);
      expect(find.text('厂商与密钥'), findsWidgets);
      expect(find.text('引擎与编排'), findsOneWidget);
      expect(find.text('工作区与扩展'), findsOneWidget);
      final icons = <IconData?>{};
      expect(find.text('应用'), findsOneWidget);
      final pages = [
        '模型与厂商',
        '本地 CLI 引擎',
        '角色编排',
        '工作区',
        '插件',
        '技能与 MCP',
        '通用',
      ];
      for (var i = 0; i < pages.length; i++) {
        final row = find.byKey(ValueKey('settings-page-$i'));
        expect(
          find.descendant(of: row, matching: find.text(pages[i])),
          findsOneWidget,
        );
        expect(tester.getSize(row).height, 38);
        icons.add(
          tester
              .widget<Icon>(
                find.descendant(of: row, matching: find.byType(Icon)),
              )
              .icon,
        );
      }
      expect(icons, hasLength(pages.length));
      expect(
        find.byKey(ValueKey('settings-page-${pages.length}')),
        findsNothing,
      );
      expect(find.text('预算与上下文'), findsNothing);

      // Editing an existing provider expands downward directly below its card.
      final providerText = find.text('DeepSeek');
      final providerRect = tester.getRect(providerText);
      await tester.tap(find.text('编辑').first);
      await tester.pumpAndSettle();
      final formRect = tester.getRect(find.text('编辑厂商'));
      expect(formRect.top, greaterThan(providerRect.bottom));

      await tester.tap(find.text('模型选择'));
      await tester.pumpAndSettle();
      expect(find.text('一键获取远端模型'), findsOneWidget);

      await tester.tap(find.text('添加模型'));
      await tester.pumpAndSettle();
      expect(find.text('模型配置'), findsOneWidget);
      expect(find.text('自定义单价与倍率'), findsNothing);
      expect(find.text('启用输入阶梯定价'), findsNothing);

      // Close settings back to workbench.
      await tester.tap(find.text('返回应用'));
      await tester.pumpAndSettle();
      expect(find.byType(FlintSettings), findsNothing);
    },
  );

  testWidgets(
    'FlintApprovalCard discloses full fields, previews semantic diff deltas, dispatches approval, and stays well under 150 RenderObjects',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1100, 820));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      DesktopCommandControl? sentControl;
      final controller = _makeController(
        command: (cmd) async {
          if (cmd is DesktopCommandChanges) {
            return DesktopReplyChanges(
              files: [
                FileChange(
                  turnId: 'turn-1',
                  number: 1,
                  path: 'lib/app.dart',
                  undone: false,
                  diff: HistoryArtifact(
                    callId: 'd-1',
                    kind: ArtifactKind.diff,
                    body: HistoryBodyInline(
                      text: InlineText(
                        '@@ -1,2 +1,4 @@\n-old\n+new1\n+new2\n+new3',
                      ),
                    ),
                  ),
                ),
              ],
            );
          }
          if (cmd is DesktopCommandControl) {
            sentControl = cmd;
            return const DesktopReplyAccepted();
          }
          return const DesktopReplyAccepted();
        },
      );
      addTearDown(controller.dispose);

      controller.synchronize(
        const HistoryPage(
          sessionId: 's-1',
          turns: [
            HistoryTurn(
              number: 1,
              userText: '清理旧文件',
              assistantText: '',
              askState: AskState.streaming,
              taskId: 'task-1',
              turnId: 'turn-1',
              artifacts: [],
            ),
          ],
        ),
      );
      controller.setCaughtUp(true);
      controller.accept(
        _evt(
          's-1',
          1,
          const PayloadTaskStateChanged(state: TaskState.awaitingApproval),
        ),
      );
      controller.accept(
        _evt(
          's-1',
          2,
          const PayloadApprovalRequested(
            requestId: 'req-1',
            callId: 'call-del',
            operation: 'delete_file',
            target: r'C:\work\flint\legacy.txt',
            arguments: ['--force'],
            impact: '永久删除工作区文件',
            risk: '高风险：不可逆删除',
          ),
        ),
      );

      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.dark),
          home: Scaffold(body: FlintTranscript(session: controller)),
        ),
      );
      await tester.pumpAndSettle();

      expect(find.textContaining('delete_file'), findsOneWidget);
      expect(find.text(r'C:\work\flint\legacy.txt'), findsOneWidget);
      expect(find.text('高风险：不可逆删除'), findsOneWidget);
      final surface =
          tester
                  .widget<DecoratedBox>(
                    find
                        .descendant(
                          of: find.byType(FlintApprovalCard),
                          matching: find.byType(DecoratedBox),
                        )
                        .first,
                  )
                  .decoration
              as BoxDecoration;
      expect(surface.color, FlintPalette.dark.dangerBg);
      expect(surface.border, FlintPalette.dark.hairline);

      // Expand inline diff preview with semantic +3 -1 badges.
      await tester.tap(find.text('查看本轮变更'));
      await tester.pumpAndSettle();
      expect(find.text('lib/app.dart'), findsOneWidget);
      expect(find.text('+3'), findsOneWidget);
      expect(find.text('-1'), findsOneWidget);

      // Count live RenderObjects inside FlintTranscript (< 150 budget).
      final rootRo = tester.renderObject(find.byType(FlintTranscript));
      final visited = <RenderObject>{};
      void walk(RenderObject node) {
        if (visited.add(node)) node.visitChildren(walk);
      }

      walk(rootRo);
      expect(visited.length, lessThan(150));

      // Approve once dispatches BackendControlReply(approved: true).
      await tester.tap(find.text('仅允许一次'));
      await tester.pumpAndSettle();
      expect(sentControl, isNotNull);
      final reply = sentControl!.command as BackendControlReply;
      expect(reply.requestId, 'req-1');
      expect(reply.approved, isTrue);
    },
  );

  testWidgets('Spring animations interrupt cleanly mid-flight', (tester) async {
    var expanded = false;
    var tab = 0;
    late StateSetter setHostState;
    await tester.pumpWidget(
      MaterialApp(
        theme: buildFlintTheme(Brightness.light),
        home: Scaffold(
          body: StatefulBuilder(
            builder: (context, setState) {
              setHostState = setState;
              return Column(
                children: [
                  FlintPillTabs(
                    labels: const ['一', '二', '三', '四'],
                    index: tab,
                    onChanged: (i) => setState(() => tab = i),
                  ),
                  FlintAccordion(
                    expanded: expanded,
                    child: const SizedBox(height: 160, child: Text('详情内容')),
                  ),
                ],
              );
            },
          ),
        ),
      ),
    );

    // Rapidly interrupt accordion & pill tabs mid-spring without throwing.
    setHostState(() {
      expanded = true;
      tab = 3;
    });
    await tester.pump(const Duration(milliseconds: 50));
    setHostState(() {
      expanded = false;
      tab = 1;
    });
    await tester.pump(const Duration(milliseconds: 50));
    setHostState(() {
      expanded = true;
      tab = 2;
    });
    await tester.pumpAndSettle();
    expect(find.text('详情内容'), findsOneWidget);
  });

  testWidgets(
    'FlintButton fires immediately on first realistic mouse click (down -> 40ms hold -> up)',
    (tester) async {
      var clicks = 0;
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: Scaffold(
            body: Center(
              child: FlintButton(
                label: '立即响应',
                primary: true,
                onPressed: () => clicks++,
              ),
            ),
          ),
        ),
      );

      final center = tester.getCenter(find.text('立即响应'));
      final gesture = await tester.startGesture(center);
      // Hold for 40ms while press spring animates 1.0 -> 0.96 so any widget
      // tree swap would cancel the active TapGestureRecognizer.
      await tester.pump(const Duration(milliseconds: 20));
      await tester.pump(const Duration(milliseconds: 20));
      await gesture.up();
      await tester.pumpAndSettle();
      expect(clicks, 1);
    },
  );

  testWidgets(
    'Collapsing a workspace folder hides the sidebar active pill cleanly and send error banner collapses smoothly when dismissed',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1280, 820));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      final settings = _sampleSettings(withPlanner: false);
      final sessionMeta = ChatSession(
        sessionId: 's-ws1',
        label: '项目内会话',
        after: WireU64('0'),
        workspaceId: 1,
        model: settings.routing.executor,
      );

      Future<DesktopReply> handleCommand(DesktopCommand cmd) async {
        if (cmd is DesktopCommandSessions) {
          return DesktopReplySessions(
            sessions: [sessionMeta],
            workspaces: const [
              Workspace(
                workspaceId: 1,
                name: 'AlphaRepo',
                rootPath: r'D:\project\Alpha',
              ),
            ],
            settings: settings,
          );
        }
        if (cmd is DesktopCommandSend) {
          throw const BackendErrorRejected(reason: '测试错误提示');
        }
        return const DesktopReplyAccepted();
      }

      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: FlintShell(
            dark: false,
            onToggleTheme: () {},
            command: handleCommand,
            feedFactory: (meta) => SessionFeed(
              HistoryPipe.desktop,
              SessionCursor(sessionId: meta.sessionId, after: meta.after),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      // Select the session inside AlphaRepo -> sidebar active pill is visible.
      await tester.tap(find.text('项目内会话'));
      await tester.pumpAndSettle();
      FadeTransition activePill() => tester.widget<FadeTransition>(
        find.byKey(const ValueKey('sidebar-active-pill')),
      );
      expect(activePill().opacity.value, closeTo(1.0, 0.01));

      // Collapse AlphaRepo -> active pill must hide completely (0.0 opacity)!
      await tester.tap(find.text('AlphaRepo').first);
      await tester.pumpAndSettle();
      expect(activePill().opacity.value, closeTo(0.0, 0.01));

      // Re-expand AlphaRepo -> active pill returns cleanly.
      await tester.tap(find.text('AlphaRepo').first);
      await tester.pumpAndSettle();
      expect(activePill().opacity.value, closeTo(1.0, 0.01));

      // Trigger send error banner and dismiss it cleanly via animated Accordion.
      await tester.enterText(find.byType(TextField).last, '触发错误');
      await tester.pump();
      await tester.tap(find.byTooltip('发送 (Enter)'));
      await tester.pumpAndSettle();
      expect(find.text('测试错误提示'), findsOneWidget);

      await tester.tap(find.byTooltip('关闭提示'));
      await tester.pumpAndSettle();
      expect(find.text('测试错误提示'), findsNothing);
    },
  );

  testWidgets(
    'Non-Git workspace displays direct-edit badge and sidebar drag clamps to daemon bounds (200..360)',
    (tester) async {
      final widthCmds = <DesktopCommandSetWidths>[];
      await _pumpShell(tester, (cmd) async {
        if (cmd is DesktopCommandSetWidths) widthCmds.add(cmd);
        return switch (cmd) {
          DesktopCommandSessions() => DesktopReplySessions(
            settings: _sampleSettings(withPlanner: false),
            workspaces: const [
              Workspace(
                workspaceId: 1,
                name: 'PlainDir',
                rootPath: r'D:\plain',
              ),
            ],
            sessions: const [],
          ),
          DesktopCommandWorkspaceStatus() => const DesktopReplyWorkspaceStatus(
            branch: null,
            direct: true,
          ),
          _ => const DesktopReplyAccepted(),
        };
      });

      expect(find.text('未隔离 · 直接修改'), findsOneWidget);

      final resizeRegion = find
          .byWidgetPredicate(
            (w) =>
                w is MouseRegion && w.cursor == SystemMouseCursors.resizeColumn,
          )
          .first;
      await tester.drag(resizeRegion, const Offset(300, 0));
      await tester.pumpAndSettle();
      expect(widthCmds, isNotEmpty);
      expect(widthCmds.last.leftWidth, inInclusiveRange(200, 360));
    },
  );

  testWidgets('workspace picker preserves the selected path and cancellation', (
    tester,
  ) async {
    const channel = MethodChannel('flint/window');
    final messenger = tester.binding.defaultBinaryMessenger;
    const directory = '/fixture/工作区 ';
    var picks = 0;
    messenger.setMockMethodCallHandler(channel, (call) async {
      if (call.method != 'pickWorkspace') return null;
      expect(call.arguments, isNull);
      return ++picks == 1 ? null : directory;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    final added = <String>[];
    await _pumpShell(tester, (cmd) async {
      if (cmd is DesktopCommandSessions) return _cliSessions();
      if (cmd is DesktopCommandAddWorkspace) added.add(cmd.rootPath);
      return const DesktopReplyAccepted();
    });
    final picker = find.byTooltip('添加项目工作区');
    await tester.tap(picker);
    await tester.pumpAndSettle();
    expect(added, isEmpty);
    await tester.tap(picker);
    await tester.pumpAndSettle();
    expect(picks, 2);
    expect(added, [directory]);
  });

  testWidgets('a timed out quit check requires explicit confirmation', (
    tester,
  ) async {
    const channel = MethodChannel('flint/window');
    final messenger = tester.binding.defaultBinaryMessenger;
    final calls = <MethodCall>[];
    messenger.setMockMethodCallHandler(channel, (call) async {
      calls.add(call);
      return null;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    final shutdown = <bool>[];
    final delayed = Completer<DesktopReply>();
    await _pumpShell(tester, (cmd) async {
      if (cmd is DesktopCommandSessions) return _cliSessions();
      if (cmd is DesktopCommandShutdown) {
        shutdown.add(cmd.force);
        return delayed.future;
      }
      return const DesktopReplyAccepted();
    });
    Future<void> close() => messenger.handlePlatformMessage(
      channel.name,
      channel.codec.encodeMethodCall(const MethodCall('requestQuit')),
      (_) {},
    );
    final first = close();
    await tester.pump();
    await close();
    expect(shutdown, [false]);
    await tester.pump(const Duration(seconds: 3));
    await first;
    await tester.pumpAndSettle();
    expect(calls.any((call) => call.method == 'confirmQuit'), isFalse);
    expect(find.textContaining('无法确认后台任务状态'), findsOneWidget);
    await tester.tap(find.text('继续后台运行'));
    delayed.complete(const DesktopReplyAccepted());
    await tester.pumpAndSettle();
    expect(calls.any((call) => call.method == 'confirmQuit'), isFalse);
    expect(shutdown, [false]);
  });

  testWidgets(
    'Tray settings toggle syncs native window channel, idle quit confirms immediately, busy quit warns first, and daemon mismatch shows actionable hint',
    (tester) async {
      const windowChannel = MethodChannel('flint/window');
      final nativeCalls = <MethodCall>[];
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        windowChannel,
        (call) async {
          nativeCalls.add(call);
          return null;
        },
      );
      addTearDown(
        () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
          windowChannel,
          null,
        ),
      );

      await _pumpShell(
        tester,
        (_) async => throw const DesktopDaemonPermissionDenied(),
      );
      expect(find.textContaining('history.sock（0600）'), findsOneWidget);

      // 1. Daemon mismatch shows actionable guidance instead of generic offline text.
      await tester.pumpWidget(const SizedBox.shrink());
      await _pumpShell(
        tester,
        (_) async => throw const DesktopDaemonMismatch(),
      );
      expect(find.textContaining('旧版 Flint 后台仍在运行'), findsOneWidget);

      // 2. Normal workbench: toggle hide-to-tray OFF and back ON -> syncs setHideToTray.
      await tester.pumpWidget(const SizedBox.shrink());
      nativeCalls.clear();
      final shutdownCmds = <DesktopCommandShutdown>[];
      var daemonBusyTasks = 0;
      final pendingSend = Completer<DesktopReply>();
      addTearDown(() {
        if (!pendingSend.isCompleted) {
          pendingSend.complete(const DesktopReplyAccepted());
        }
      });
      await _pumpShell(tester, (cmd) async {
        if (cmd is DesktopCommandShutdown) {
          shutdownCmds.add(cmd);
          if (!cmd.force && daemonBusyTasks > 0) {
            return DesktopReplyShutdownBusy(activeTasks: daemonBusyTasks);
          }
          return const DesktopReplyAccepted();
        }
        return switch (cmd) {
          DesktopCommandSessions() => DesktopReplySessions(
            settings: _sampleSettings(withPlanner: false),
            workspaces: const [
              Workspace(workspaceId: 1, name: 'Flint', rootPath: r'D:\Flint'),
            ],
            sessions: [
              ChatSession(
                sessionId: 's-tray',
                workspaceId: 1,
                label: '后台任务会话',
                after: WireU64('0'),
              ),
            ],
          ),
          DesktopCommandCreate() => pendingSend.future,
          _ => const DesktopReplyAccepted(),
        };
      });

      await tester.tap(find.text('设置'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('通用'));
      await tester.pumpAndSettle();
      if (Platform.isWindows) {
        expect(find.text('关闭窗口时最小化到系统托盘'), findsOneWidget);

        final trayRow = find.ancestor(
          of: find.text('关闭窗口时最小化到系统托盘'),
          matching: find.byType(Row),
        );
        final traySwitch = find.descendant(
          of: trayRow.first,
          matching: find.byType(FlintSwitch),
        );
        await tester.tap(traySwitch);
        await tester.pumpAndSettle();
        expect(
          nativeCalls.any(
            (c) => c.method == 'setHideToTray' && c.arguments == false,
          ),
          isTrue,
        );

        await tester.tap(traySwitch);
        await tester.pumpAndSettle();
        expect(
          nativeCalls.any(
            (c) => c.method == 'setHideToTray' && c.arguments == true,
          ),
          isTrue,
        );
      } else {
        expect(find.text('关闭窗口时最小化到系统托盘'), findsNothing);
      }
      await tester.tap(find.text('返回应用'));
      await tester.pumpAndSettle();

      // 3. Idle quit sends DesktopCommandShutdown(force: false) -> confirms clean exit without force kill.
      nativeCalls.clear();
      shutdownCmds.clear();
      const codec = StandardMethodCodec();
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        windowChannel.name,
        codec.encodeMethodCall(const MethodCall('requestQuit')),
        (_) {},
      );
      await tester.pumpAndSettle();
      expect(shutdownCmds.map((c) => c.force), [false]);
      expect(
        nativeCalls.any(
          (c) =>
              c.method == 'confirmQuit' &&
              (c.arguments as Map)['stopDaemon'] == false,
        ),
        isTrue,
      );

      // 4. Background daemon reports 2 busy tasks -> restores window and shows count.
      nativeCalls.clear();
      shutdownCmds.clear();
      daemonBusyTasks = 2;
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        windowChannel.name,
        codec.encodeMethodCall(const MethodCall('requestQuit')),
        (_) {},
      );
      await tester.pumpAndSettle();
      expect(shutdownCmds.map((c) => c.force), [false]);
      expect(nativeCalls.any((c) => c.method == 'restoreWindow'), isTrue);
      expect(nativeCalls.any((c) => c.method == 'confirmQuit'), isFalse);
      expect(find.textContaining('后台仍有 2 个任务在运行或等待审批'), findsOneWidget);

      // Repeating Close while the banner is visible is not confirmation.
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        windowChannel.name,
        codec.encodeMethodCall(const MethodCall('requestQuit')),
        (_) {},
      );
      await tester.pumpAndSettle();
      expect(shutdownCmds.map((c) => c.force), [false]);
      expect(nativeCalls.any((c) => c.method == 'confirmQuit'), isFalse);

      await tester.tap(find.text('继续后台运行'));
      await tester.pumpAndSettle();

      // 5. Active send in flight -> requestQuit restores window & warns, confirming sends force=true.
      daemonBusyTasks = 0;
      await tester.enterText(find.byType(TextField).last, '执行长任务');
      await tester.pump();
      await tester.tap(find.byTooltip('发送 (Enter)'));
      await tester.pump();
      nativeCalls.clear();
      shutdownCmds.clear();
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        windowChannel.name,
        codec.encodeMethodCall(const MethodCall('requestQuit')),
        (_) {},
      );
      await tester.pumpAndSettle();
      expect(nativeCalls.any((c) => c.method == 'restoreWindow'), isTrue);
      expect(nativeCalls.any((c) => c.method == 'confirmQuit'), isFalse);
      expect(find.textContaining('当前仍有任务在运行或等待审批'), findsOneWidget);

      // User confirms quit -> sends DesktopCommandShutdown(force: true) then confirmQuit(stopDaemon: true).
      await tester.tap(find.text('仍要完全退出'));
      await tester.pumpAndSettle();
      expect(shutdownCmds.map((c) => c.force), [true]);
      expect(
        nativeCalls.any(
          (c) =>
              c.method == 'confirmQuit' &&
              (c.arguments as Map)['stopDaemon'] == true,
        ),
        isTrue,
      );
    },
  );

  testWidgets(
    'T2.5 Settings exposes all 4 BYOK protocols with dynamic endpoint guidance and pre-fills remote inputTokenLimit',
    (tester) async {
      final savedProviders = <DesktopCommandSaveProvider>[];
      var settings = _sampleSettings(withPlanner: false);

      await _pumpShell(tester, (cmd) async {
        if (cmd is DesktopCommandSaveProvider) {
          savedProviders.add(cmd);
          settings = DesktopSettings(
            providers: [...settings.providers, cmd.provider],
            models: settings.models,
            routing: settings.routing,
            leftWidth: settings.leftWidth,
            rightWidth: settings.rightWidth,
          );
          return DesktopReplySettings(settings: settings);
        }
        if (cmd is DesktopCommandFetchModels) {
          return const DesktopReplyModels(
            models: [
              RemoteModel(
                modelId: 'gemini-3-flash',
                displayName: 'Gemini 3 Flash',
                inputTokenLimit: 1048576,
              ),
            ],
          );
        }
        return switch (cmd) {
          DesktopCommandSessions() => DesktopReplySessions(
            settings: settings,
            workspaces: const [],
            sessions: const [],
          ),
          _ => const DesktopReplyAccepted(),
        };
      });

      await tester.tap(find.text('设置'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('添加厂商'));
      await tester.pumpAndSettle();

      // Open 4-protocol dropdown and verify all 4 formats exist.
      await tester.tap(find.text('OpenAI Chat Completions'));
      await tester.pumpAndSettle();
      expect(find.text('OpenAI Responses'), findsOneWidget);
      expect(find.text('Anthropic Messages'), findsOneWidget);
      expect(find.text('Google Gemini'), findsOneWidget);

      // Select Google Gemini -> verify URL hint & auth guidance, then save.
      await tester.tap(find.text('Google Gemini'));
      await tester.pumpAndSettle();
      expect(find.textContaining('谷歌专用密钥请求头'), findsOneWidget);

      final fields = find.descendant(
        of: find.byType(FlintSettings),
        matching: find.byType(TextField),
      );
      // fields: 0=sidebar search, 1=provider name, 2=provider url, 3=api key
      await tester.enterText(fields.at(1), 'Google AI');
      await tester.enterText(
        fields.at(2),
        'https://generativelanguage.googleapis.com/v1beta',
      );
      await tester.pump();
      await tester.tap(find.text('保存厂商'));
      await tester.pumpAndSettle();

      expect(savedProviders, hasLength(1));
      expect(savedProviders.single.provider.format, ByokFormat.gemini);
      expect(find.text('Gemini'), findsOneWidget);

      // Verify remote model fetch pre-fills inputTokenLimit into model editor.
      await tester.tap(find.text('模型选择'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('获取模型'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('添加').first);
      await tester.pumpAndSettle();
      expect(find.text('1048576'), findsOneWidget);
    },
  );

  testWidgets('session menu saves normalized tags and filters the sidebar', (
    tester,
  ) async {
    var tags = <String>[];
    await _pumpShell(tester, (cmd) async {
      switch (cmd) {
        case DesktopCommandSessions():
          return DesktopReplySessions(
            settings: _sampleSettings(withPlanner: false),
            workspaces: const [],
            sessions: [
              ChatSession(
                sessionId: 's-1',
                label: '第一条',
                after: WireU64('0'),
                tags: tags,
              ),
              ChatSession(sessionId: 's-2', label: '第二条', after: WireU64('0')),
            ],
          );
        case DesktopCommandListSessionTags():
          expect(cmd.workspaceId, isNull);
          return DesktopReplySessionTags(tags: tags);
        case DesktopCommandSetSessionTags():
          expect(cmd.sessionId, 's-1');
          tags = cmd.tags;
          return const DesktopReplyAccepted();
        default:
          return const DesktopReplyAccepted();
      }
    });
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: Offset.zero);
    addTearDown(mouse.removePointer);
    final sidebar = find.byType(FlintSidebar);
    Finder row(String text) =>
        find.descendant(of: sidebar, matching: find.text(text));
    await mouse.moveTo(tester.getCenter(row('第一条')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('session-menu-s-1')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('编辑标签'));
    await tester.pumpAndSettle();
    final field = find.descendant(
      of: find.byType(AlertDialog),
      matching: find.byType(TextField),
    );
    await tester.enterText(field, '  项目   A  ');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    await tester.enterText(field, '项目 A');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    await tester.enterText(field, '调试');
    await tester.tap(find.text('保存'));
    await tester.pumpAndSettle();
    expect(tags, ['项目 A', '调试']);
    expect(row('#项目 A'), findsOneWidget);
    expect(row('调试'), findsNothing);
    expect(find.byTooltip('项目 A · 调试'), findsOneWidget);
    await tester.tap(row('全部标签'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('项目 A'));
    await tester.pumpAndSettle();
    expect(row('第一条'), findsOneWidget);
    expect(row('第二条'), findsNothing);
    await tester.tap(row('项目 A'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('全部标签'));
    await tester.pumpAndSettle();
    expect(row('第二条'), findsOneWidget);
  });

  testWidgets(
    'T4 Sidebar supports session rename, pin, paged export, archive/restore, guarded delete, and top-bar double-click rename',
    (tester) async {
      String? copiedText;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copiedText = (call.arguments as Map)['text'] as String?;
          }
          return null;
        },
      );
      addTearDown(
        () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
          SystemChannels.platform,
          null,
        ),
      );

      final cmds = <DesktopCommand>[];
      var activeSessions = [
        ChatSession(
          sessionId: 's-1',
          workspaceId: 1,
          label: '新对话',
          after: WireU64('0'),
        ),
      ];
      var archivedSessions = <ChatSession>[];

      await _pumpShell(tester, (cmd) async {
        cmds.add(cmd);
        switch (cmd) {
          case DesktopCommandSessions(archived: true):
            return DesktopReplySessions(
              settings: _sampleSettings(withPlanner: false),
              workspaces: const [
                Workspace(workspaceId: 1, name: 'Flint', rootPath: r'D:\Flint'),
              ],
              sessions: archivedSessions,
            );
          case DesktopCommandSessions():
            return DesktopReplySessions(
              settings: _sampleSettings(withPlanner: false),
              workspaces: const [
                Workspace(workspaceId: 1, name: 'Flint', rootPath: r'D:\Flint'),
              ],
              sessions: activeSessions,
            );
          case DesktopCommandRenameSession(:final sessionId, :final title):
            activeSessions = [
              for (final s in activeSessions)
                if (s.sessionId == sessionId)
                  ChatSession(
                    sessionId: s.sessionId,
                    workspaceId: s.workspaceId,
                    label: title,
                    after: s.after,
                    pinned: s.pinned,
                  )
                else
                  s,
            ];
            return const DesktopReplyAccepted();
          case DesktopCommandPinSession(:final sessionId, :final pinned):
            activeSessions = [
              for (final s in activeSessions)
                if (s.sessionId == sessionId)
                  ChatSession(
                    sessionId: s.sessionId,
                    workspaceId: s.workspaceId,
                    label: s.label,
                    after: s.after,
                    pinned: pinned,
                  )
                else
                  s,
            ];
            return const DesktopReplyAccepted();
          case DesktopCommandArchiveSession(:final sessionId, :final archived):
            if (archived) {
              final target = activeSessions.firstWhere(
                (s) => s.sessionId == sessionId,
              );
              activeSessions = activeSessions
                  .where((s) => s.sessionId != sessionId)
                  .toList();
              archivedSessions = [
                ChatSession(
                  sessionId: target.sessionId,
                  workspaceId: target.workspaceId,
                  label: target.label,
                  after: target.after,
                  archived: true,
                ),
              ];
            } else {
              final target = archivedSessions.firstWhere(
                (s) => s.sessionId == sessionId,
              );
              archivedSessions = archivedSessions
                  .where((s) => s.sessionId != sessionId)
                  .toList();
              activeSessions = [
                ChatSession(
                  sessionId: target.sessionId,
                  workspaceId: target.workspaceId,
                  label: target.label,
                  after: target.after,
                ),
              ];
            }
            return const DesktopReplyAccepted();
          case DesktopCommandExportSession(:final format):
            expect(format, ExportFormat.json);
            return const DesktopReplyExported(
              content:
                  '{"session_id":"s-1","title":"对话","turns":['
                  '{"turn_no":1,"user":"Part1","assistant":"答复","tools":[]}',
              nextAfter: 1,
              through: 2,
            );
          case DesktopCommandContinueExport():
            return const DesktopReplyExported(
              content:
                  ',{"turn_no":2,"user":"Part2","assistant":"完成","tools":[]}]}',
              nextAfter: null,
              through: 2,
            );
          case DesktopCommandDeleteSession(:final sessionId):
            activeSessions = activeSessions
                .where((s) => s.sessionId != sessionId)
                .toList();
            archivedSessions = archivedSessions
                .where((s) => s.sessionId != sessionId)
                .toList();
            return const DesktopReplyAccepted();
          default:
            return const DesktopReplyAccepted();
        }
      });

      // Hover session in sidebar -> reveals menu button without covering idle titles.
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer(location: Offset.zero);
      addTearDown(mouse.removePointer);

      Future<void> hoverSession(String label) async {
        final target = find.descendant(
          of: find.byType(FlintSidebar),
          matching: find.text(label),
        );
        await mouse.moveTo(tester.getCenter(target));
        await tester.pumpAndSettle();
      }

      await tester.tap(
        find.descendant(
          of: find.byType(FlintSidebar),
          matching: find.text('新对话'),
        ),
      );
      await tester.pumpAndSettle();

      // 1. Pin session via action menu.
      await hoverSession('新对话');
      await tester.tap(find.byKey(const ValueKey('session-menu-s-1')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('置顶会话'));
      await tester.pumpAndSettle();
      expect(cmds.whereType<DesktopCommandPinSession>().single.pinned, isTrue);

      // 2. Two-page Markdown export concatenates pages to clipboard.
      await hoverSession('新对话');
      await tester.tap(find.byKey(const ValueKey('session-menu-s-1')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('导出会话'));
      await tester.pumpAndSettle();
      expect(copiedText, isNull);
      await tester.tap(find.text('复制到剪贴板'));
      await tester.pumpAndSettle();
      expect(copiedText, startsWith('# 对话'));
      expect(copiedText, contains('Part1'));
      expect(copiedText, contains('Part2'));
      expect(find.text('已复制 Markdown'), findsOneWidget);
      await tester.tap(find.byTooltip('关闭导出窗口'));
      await tester.pumpAndSettle();
      expect(cmds.whereType<DesktopCommandContinueExport>(), hasLength(1));

      // 3. Top-bar double-click inline rename (top bar is outside FlintSidebar).
      final topTitle = find.text('新对话').last;
      await tester.tap(topTitle);
      await tester.pump(const Duration(milliseconds: 40));
      await tester.tap(topTitle);
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('top-title-editor')), findsOneWidget);
      await tester.enterText(
        find.byKey(const ValueKey('top-title-editor')),
        '重构架构讨论',
      );
      await tester.testTextInput.receiveAction(TextInputAction.done);
      await tester.pumpAndSettle();
      expect(
        cmds.whereType<DesktopCommandRenameSession>().last.title,
        '重构架构讨论',
      );

      // 4. Archive session -> expand 已归档 -> restore session.
      await hoverSession('重构架构讨论');
      await tester.tap(find.byKey(const ValueKey('session-menu-s-1')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('归档会话'));
      await tester.pumpAndSettle();
      expect(
        cmds.whereType<DesktopCommandArchiveSession>().last.archived,
        isTrue,
      );

      await tester.tap(find.text('已归档'));
      await tester.pumpAndSettle();
      expect(find.text('重构架构讨论'), findsOneWidget);

      await tester.tap(find.text('重构架构讨论'));
      await tester.pumpAndSettle();
      await hoverSession('重构架构讨论');
      await tester.tap(find.byKey(const ValueKey('session-menu-s-1')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('恢复会话'));
      await tester.pumpAndSettle();
      expect(
        cmds.whereType<DesktopCommandArchiveSession>().last.archived,
        isFalse,
      );

      // 5. The centered dialog must allow cancellation before any deletion.
      await hoverSession('重构架构讨论');
      await tester.tap(find.byKey(const ValueKey('session-menu-s-1')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('删除会话'));
      await tester.pumpAndSettle();
      expect(cmds.whereType<DesktopCommandDeleteSession>(), isEmpty);
      expect(find.textContaining('删除对话「'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(find.text('确认删除'), findsNothing);
      expect(cmds.whereType<DesktopCommandDeleteSession>(), isEmpty);
      await hoverSession('重构架构讨论');
      await tester.tap(find.byKey(const ValueKey('session-menu-s-1')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('删除会话'));
      await tester.pumpAndSettle();

      await tester.tap(find.text('确认删除'));
      await tester.pumpAndSettle();
      expect(cmds.whereType<DesktopCommandDeleteSession>(), hasLength(1));

      // Advance past auto-dismiss notice timer so no timers remain pending.
      await tester.pump(const Duration(seconds: 3));
      await tester.pumpAndSettle();
    },
  );

  testWidgets(
    'T6 Global search palette queries FTS5, highlights U+0002/U+0003 spans, jumps to session, and composer uploads chunked PNG images',
    (tester) async {
      // Valid 1x1 transparent PNG bytes.
      final tinyPng = Uint8List.fromList(const [
        0x89,
        0x50,
        0x4E,
        0x47,
        0x0D,
        0x0A,
        0x1A,
        0x0A,
        0x00,
        0x00,
        0x00,
        0x0D,
        0x49,
        0x48,
        0x44,
        0x52,
        0x00,
        0x00,
        0x00,
        0x01,
        0x00,
        0x00,
        0x00,
        0x01,
        0x08,
        0x06,
        0x00,
        0x00,
        0x00,
        0x1F,
        0x15,
        0xC4,
        0x89,
        0x00,
        0x00,
        0x00,
        0x0A,
        0x49,
        0x44,
        0x41,
        0x54,
        0x78,
        0x9C,
        0x63,
        0x00,
        0x01,
        0x00,
        0x00,
        0x05,
        0x00,
        0x01,
        0x0D,
        0x0A,
        0x2D,
        0xB4,
        0x00,
        0x00,
        0x00,
        0x00,
        0x49,
        0x45,
        0x4E,
        0x44,
        0xAE,
        0x42,
        0x60,
        0x82,
      ]);
      expect(detectImageMime(tinyPng), 'image/png');
      expect(detectImageMime(Uint8List.fromList(const [1, 2, 3, 4])), isNull);

      final cmds = <DesktopCommand>[];
      const windowChannel = MethodChannel('flint/window');
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        windowChannel,
        (call) async {
          if (call.method == 'readClipboardImage') {
            return <String, Object?>{'bytes': tinyPng};
          }
          return null;
        },
      );
      addTearDown(
        () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
          windowChannel,
          null,
        ),
      );
      await tester.binding.setSurfaceSize(const Size(1280, 820));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: FlintShell(
            dark: false,
            onToggleTheme: () {},
            command: (cmd) async {
              cmds.add(cmd);
              return switch (cmd) {
                DesktopCommandSessions(:final before) => DesktopReplySessions(
                  settings: _sampleSettings(withPlanner: false),
                  nextBefore: before == null ? 2 : null,
                  workspaces: const [
                    Workspace(
                      workspaceId: 1,
                      name: 'Flint',
                      rootPath: r'D:\Flint',
                    ),
                  ],
                  sessions: [
                    ChatSession(
                      sessionId: before == null ? 's-1' : 's-found',
                      workspaceId: 1,
                      label: before == null ? '当前会话' : '历史命中会话',
                      mode: before == null ? null : AgentMode.fullAuto,
                      after: WireU64('0'),
                    ),
                  ],
                ),
                DesktopCommandSearchSessions() =>
                  DesktopReplySessionSearchResults(
                    results: [
                      SessionSearchHit(
                        matchOffset: 3,
                        updatedAt: WireU64('42'),
                        workspaceId: 1,
                        tags: const [],
                        pinned: false,
                        archived: false,
                        sessionId: 's-found',
                        turnNo: 3,
                        title: '历史命中会话',
                        snippet: '检查 \u0002FTS5\u0003 检索延迟',
                      ),
                    ],
                  ),
                DesktopCommandUploadImage(:final offset, :final dataBase64) =>
                  DesktopReplyImageProgress(
                    nextOffset: offset + base64Decode(dataBase64).length,
                  ),
                _ => const DesktopReplyAccepted(),
              };
            },
          ),
        ),
      );
      await tester.pumpAndSettle();

      // 1. Open global search palette -> query FTS5 -> jump to hit session.
      await tester.tap(find.byKey(const ValueKey('global-search-toggle')));
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const ValueKey('search-palette-input')),
        'FTS5',
      );
      await tester.pump(const Duration(milliseconds: 180));
      await tester.pumpAndSettle();

      expect(cmds.whereType<DesktopCommandSearchSessions>(), hasLength(1));
      expect(find.text('历史命中会话'), findsOneWidget);
      expect(find.text('第 3 轮'), findsOneWidget);

      await tester.tap(find.text('历史命中会话'));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('search-palette-input')), findsNothing);
      expect(find.text('自主执行'), findsOneWidget);

      // 2. The picker and clipboard share attachments. Ctrl+V attaches PNG and
      //    sending verifies UploadImage + SendWithImages.
      expect(find.byKey(const ValueKey('composer-add-image')), findsOneWidget);
      final input = find.byType(TextField).last;
      expect(tester.widget<TextField>(input).maxLines, 8);
      await tester.tap(input);
      await tester.pump();
      await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.keyV);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await tester.pumpAndSettle();

      await tester.enterText(input, '看下这张图');
      await tester.pump();
      await tester.tap(find.byTooltip('发送 (Enter)'));
      await tester.pumpAndSettle();

      expect(cmds.whereType<DesktopCommandUploadImage>(), hasLength(1));
      final sendWithImages = cmds.whereType<DesktopCommandSendWithImages>();
      expect(sendWithImages, hasLength(1));
      expect(sendWithImages.single.imageIds, hasLength(1));
      expect(sendWithImages.single.mode, AgentMode.fullAuto);
    },
  );

  testWidgets(
    'T8 Git inspector loads branches and remotes, discloses full push approval, resolves on same review session, and reports compareUrl',
    (tester) async {
      final cmds = <DesktopCommand>[];
      await _pumpShell(tester, (cmd) async {
        cmds.add(cmd);
        return switch (cmd) {
          DesktopCommandSessions() => DesktopReplySessions(
            settings: _sampleSettings(withPlanner: false),
            workspaces: const [
              Workspace(workspaceId: 1, name: 'Flint', rootPath: r'D:\Flint'),
            ],
            sessions: const [],
          ),
          DesktopCommandGitBranches() => const DesktopReplyGitBranches(
            branches: [
              GitBranch(
                name: 'main',
                remote: false,
                current: true,
                ahead: 1,
                behind: 0,
              ),
              GitBranch(name: 'feat/ui', remote: false, current: false),
            ],
          ),
          DesktopCommandGitRemotes() => const DesktopReplyGitRemotes(
            remotes: [
              GitRemote(
                name: 'origin',
                url: 'https://github.com/example/flint.git',
              ),
            ],
          ),
          DesktopCommandGitPush() => DesktopReplyGitApproval(
            requestId: 'git-req-1',
            operation: 'git_push',
            target: 'https://github.com/example/flint.git',
            arguments: const [
              'origin',
              'main',
              'main',
              'origin/main',
              'abc12345',
            ],
            impact: '推送 1 个本地提交到 origin/main',
            risk: '远端写入：将更新远端分支',
            expiresAtMs: WireU64('9999999999'),
            commits: const [
              GitCommit(hash: 'abc123456789', subject: 'feat: desktop polish'),
            ],
          ),
          DesktopCommandResolveGit() => const DesktopReplyGitResult(
            operation: 'git_push',
            head: 'abc123456789',
            compareUrl: 'https://github.com/example/flint/compare/main',
          ),
          _ => const DesktopReplyAccepted(),
        };
      });

      // Open right inspector and switch to Git via the clean panel dropdown.
      await tester.tap(find.byKey(const ValueKey('inspector-toggle')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('inspector-panel-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Git · 分支与远端推送'));
      await tester.pumpAndSettle();

      expect(find.text('main'), findsOneWidget);
      expect(find.text('https://github.com/example/flint.git'), findsOneWidget);

      // Expand push form and trigger push approval.
      await tester.tap(find.text('推送分支'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('发起推送审批'));
      await tester.pumpAndSettle();

      expect(find.text('待审批 · git_push'), findsOneWidget);
      expect(find.textContaining('远端写入'), findsOneWidget);
      expect(find.textContaining('feat: desktop polish'), findsOneWidget);

      // Approve execution -> sends ResolveGit(approved: true) and displays Compare PR copy button.
      await tester.tap(find.text('批准执行'));
      await tester.pumpAndSettle();
      final resolve = cmds.whereType<DesktopCommandResolveGit>().single;
      expect(resolve.requestId, 'git-req-1');
      expect(resolve.approved, isTrue);
      expect(find.text('复制 PR 链接'), findsOneWidget);
    },
  );

  testWidgets(
    'T10 Settings manages MCP registration approval and persisted shortcuts, and composer expands slash prompt templates',
    (tester) async {
      final cmds = <DesktopCommand>[];
      var mcpServers = <McpServer>[];
      var settings = _sampleSettings(withPlanner: false);

      await _pumpShell(tester, (cmd) async {
        cmds.add(cmd);
        switch (cmd) {
          case DesktopCommandSessions():
            return DesktopReplySessions(
              settings: settings,
              workspaces: const [
                Workspace(workspaceId: 1, name: 'Flint', rootPath: r'D:\Flint'),
              ],
              sessions: const [],
            );
          case DesktopCommandPromptTemplates():
            return const DesktopReplyPromptTemplates(
              templates: [
                PromptTemplate(
                  name: 'review',
                  content: '请审查最近提交的潜在风险与测试缺口。',
                  workspaceId: 1,
                ),
              ],
            );
          case DesktopCommandMcpServers():
            return DesktopReplyMcpServers(servers: mcpServers);
          case DesktopCommandRegisterMcp(:final server):
            return DesktopReplyMcpApproval(
              requestId: 'mcp-req-1',
              server: server,
              digest: '1234abcd' * 8,
              risk: '本地 stdio 可执行文件将在用户上下文运行',
              expiresAtMs: WireU64('9999999999'),
            );
          case DesktopCommandResolveMcp(:final approved):
            if (approved) {
              mcpServers = [
                McpServer(
                  id: 'docs',
                  program: Platform.resolvedExecutable,
                  arguments: const ['--stdio'],
                  readOnly: false,
                ),
              ];
            }
            return const DesktopReplyAccepted();
          case DesktopCommandSetShortcuts(:final shortcuts):
            settings = DesktopSettings(
              shortcuts: shortcuts,
              providers: settings.providers,
              models: settings.models,
              routing: settings.routing,
              leftWidth: settings.leftWidth,
              rightWidth: settings.rightWidth,
            );
            return DesktopReplySettings(settings: settings);
          default:
            return const DesktopReplyAccepted();
        }
      });

      // 1. Composer slash template picker expands on '/rev' and inserts content.
      final composerField = find.byType(TextField).last;
      await tester.enterText(composerField, '/rev');
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('slash-tpl-review')), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('slash-tpl-review')));
      await tester.pumpAndSettle();
      expect(find.text('请审查最近提交的潜在风险与测试缺口。'), findsOneWidget);

      // 2. Open Settings -> MCP 服务 -> register & approve.
      await tester.tap(find.text('设置'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('技能与 MCP'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('MCP 服务'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('添加服务'));
      await tester.pumpAndSettle();

      final mcpFields = find.descendant(
        of: find.byType(FlintSettings),
        matching: find.byType(TextField),
      );
      await tester.enterText(mcpFields.at(1), 'docs');
      await tester.enterText(mcpFields.at(2), Platform.resolvedExecutable);
      await tester.enterText(mcpFields.at(3), '--stdio');
      await tester.pump();
      await tester.tap(find.text('发起审批登记'));
      await tester.pumpAndSettle();

      expect(find.text('待确认登记 · docs'), findsOneWidget);
      expect(find.textContaining('1234abcd'), findsOneWidget);

      await tester.tap(find.text('批准登记'));
      await tester.pumpAndSettle();
      final resolveMcp = cmds.whereType<DesktopCommandResolveMcp>().single;
      expect(resolveMcp.requestId, 'mcp-req-1');
      expect(resolveMcp.approved, isTrue);
      expect(find.text('docs'), findsOneWidget);

      // 3. Switch to 通用 -> save custom shortcuts.
      await tester.tap(find.text('通用'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('保存快捷键'));
      await tester.pumpAndSettle();
      expect(cmds.whereType<DesktopCommandSetShortcuts>(), hasLength(1));
    },
  );

  testWidgets(
    'UX Polish: quick archive button, FullAuto approval mode toggle, ToolStarted detail file badge, FlintPlanCard, and non-Git calm state',
    (tester) async {
      final cmds = <DesktopCommand>[];
      await _pumpShell(tester, (cmd) async {
        cmds.add(cmd);
        return switch (cmd) {
          DesktopCommandSessions() => DesktopReplySessions(
            settings: _sampleSettings(withPlanner: false),
            workspaces: const [
              Workspace(
                workspaceId: 1,
                name: 'AI Tank Battle',
                rootPath: r'D:\project\AI Tank Battle',
              ),
            ],
            sessions: [
              ChatSession(
                sessionId: 's-ux',
                workspaceId: 1,
                label: '优化对战引擎',
                after: WireU64('0'),
              ),
            ],
          ),
          DesktopCommandWorkspaceStatus() => const DesktopReplyWorkspaceStatus(
            branch: null,
            direct: true,
          ),
          DesktopCommandCreate() => DesktopReplyCreated(
            session: ChatSession(
              sessionId: 's-new',
              workspaceId: 1,
              label: '新对话',
              after: WireU64('0'),
            ),
          ),
          _ => const DesktopReplyAccepted(),
        };
      });

      // 1. Switch approval mode in composer from 受控审批 to 自主执行 and send.
      await tester.tap(find.byKey(const ValueKey('approval-mode-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('自主执行 · 工作区内自动运行'));
      await tester.pumpAndSettle();
      expect(cmds.whereType<DesktopCommandSelectMode>(), isEmpty);

      await tester.enterText(find.byType(TextField).last, '自动优化物理碰撞');
      await tester.pump();
      await tester.tap(find.byTooltip('发送 (Enter)'));
      await tester.pumpAndSettle();
      final sent = cmds.whereType<DesktopCommandSend>().single;
      expect(sent.mode, AgentMode.fullAuto);
      final saved = cmds.whereType<DesktopCommandSelectMode>().single;
      expect((saved.sessionId, saved.mode), ('s-new', AgentMode.fullAuto));
      expect(cmds.indexOf(saved), lessThan(cmds.indexOf(sent)));
      tester.widget<FlintSidebar>(find.byType(FlintSidebar)).onNewSession();
      await tester.pumpAndSettle();
      expect(find.text('受控审批'), findsOneWidget);

      // 2. Quick-archive button reveals on hover and archives directly in 1 click.
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer(location: Offset.zero);
      addTearDown(mouse.removePointer);
      final uxSession = find.descendant(
        of: find.byType(FlintSidebar),
        matching: find.text('优化对战引擎'),
      );
      await tester.tap(uxSession);
      await tester.pumpAndSettle();
      await mouse.moveTo(tester.getCenter(uxSession));
      await tester.pumpAndSettle();
      await tester.tap(
        find.byKey(const ValueKey('session-quick-archive-s-ux')),
      );
      await tester.pumpAndSettle();
      expect(
        cmds.whereType<DesktopCommandArchiveSession>().last.archived,
        isTrue,
      );

      // 3. Non-Git workspace shows calm empty state in Git panel via picker.
      await tester.tap(find.byKey(const ValueKey('inspector-toggle')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('inspector-panel-picker')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Git · 分支与远端推送'));
      await tester.pumpAndSettle();
      expect(find.text('当前工作区未初始化 Git'), findsOneWidget);

      // 4. Verify ToolStarted detail renders filename badge + FlintPlanCard checklist.
      final ctrl = _makeController(id: 's-plan');
      addTearDown(ctrl.dispose);
      ctrl.synchronize(
        const HistoryPage(
          sessionId: 's-plan',
          turns: [
            HistoryTurn(
              number: 1,
              userText: '优化代码',
              assistantText: '',
              askState: AskState.streaming,
              taskId: 'task-1',
              turnId: 'turn-1',
              artifacts: [],
            ),
          ],
        ),
      );
      ctrl.accept(
        _evt(
          's-plan',
          1,
          const PayloadPlanUpdated(
            stepId: 's1',
            description: '检查物理碰撞热点',
            state: StepState.completed,
          ),
        ),
      );
      ctrl.accept(
        _evt(
          's-plan',
          2,
          const PayloadPlanUpdated(
            stepId: 's2',
            description: '优化回放渲染路径',
            state: StepState.running,
          ),
        ),
      );
      ctrl.accept(
        _evt(
          's-plan',
          3,
          const PayloadToolStarted(
            callId: 'c-1',
            tool: 'read_lines',
            detail: 'src/ui/useBattle.ts #L1-120',
          ),
        ),
      );
      ctrl.accept(
        _evt(
          's-plan',
          4,
          PayloadToolCompleted(
            callId: 'c-1',
            success: true,
            output: InlineText('export function useBattle() { return 1; }'),
          ),
        ),
      );
      ctrl.accept(
        _evt(
          's-plan',
          5,
          const PayloadToolStarted(
            callId: 'c-2',
            tool: 'apply_patch',
            detail: 'src/ui/useBattle.ts',
          ),
        ),
      );
      ctrl.accept(
        _evt(
          's-plan',
          6,
          PayloadToolCompleted(
            callId: 'c-2',
            success: true,
            output: InlineText('@@ -1,1 +1,2 @@\n-old\n+new1\n+new2'),
          ),
        ),
      );

      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: Scaffold(
            body: FlintTranscript(
              session: ctrl,
              onOpenChanges: () {},
              onQuoteSelection: (_) {},
            ),
          ),
        ),
      );
      await tester.pump(const Duration(milliseconds: 250));
      expect(find.text('任务进度'), findsOneWidget);
      expect(find.text('1/2'), findsOneWidget);
      expect(find.text('检查物理碰撞热点'), findsOneWidget);
      expect(find.text('优化回放渲染路径'), findsOneWidget);
      expect(find.text('已更改 1 个文件'), findsOneWidget);
      expect(find.text('审查'), findsOneWidget);

      await tester.tap(find.textContaining('已读取 1 项 · 已修改 1 个文件'));
      await tester.pump(const Duration(milliseconds: 300));
      expect(find.text('TS'), findsWidgets);
      expect(find.text('useBattle.ts #L1-120'), findsOneWidget);

      await tester.pump(const Duration(seconds: 3));
    },
  );

  testWidgets(
    'FlintPlanCard keeps the outline total and exposes each executor report after one tap',
    (tester) async {
      final ctrl = _makeController();
      addTearDown(ctrl.dispose);
      ctrl.synchronize(
        const HistoryPage(
          sessionId: 's-1',
          turns: [
            HistoryTurn(
              number: 1,
              userText: '检查项目',
              assistantText: '',
              askState: AskState.streaming,
              taskId: 'task-1',
              turnId: 'turn-1',
              artifacts: [],
            ),
          ],
        ),
      );
      var seq = 0;
      void emit(Payload payload) => ctrl.accept(_evt('s-1', ++seq, payload));
      const titles = ['检查输入', '核对结果', '复核变更'];
      void update(int index, StepState state) => emit(
        PayloadPlanUpdated(
          stepId: 's$index',
          description: titles[index],
          state: state,
        ),
      );
      void delegate(String id) => emit(
        PayloadToolStarted(tool: 'delegate_task', callId: id, detail: '检查输入'),
      );
      void report(String id, String summary) => emit(
        PayloadToolCompleted(
          callId: id,
          success: true,
          output: InlineText(jsonEncode({'summary': summary})),
        ),
      );
      for (var i = 0; i < titles.length; i++) {
        update(i, StepState.pending);
      }
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.dark),
          home: Scaffold(body: FlintTranscript(session: ctrl)),
        ),
      );
      const duration = Duration(milliseconds: 320);
      await tester.pump(duration);
      final card = find.byType(FlintPlanCard);
      Finder inside(String text) =>
          find.descendant(of: card, matching: find.text(text));
      void expectProgress(int count, int percent) {
        expect(inside('$count/3'), findsOneWidget);
        expect(inside('$percent%'), findsOneWidget);
      }

      expectProgress(0, 0);
      for (final title in titles) {
        expect(tester.widget<Text>(inside(title)).maxLines, 1);
      }
      // A manual re-open during execution must not override final folding.
      await tester.tap(inside('任务进度'));
      await tester.pump();
      await tester.pump(duration);
      await tester.tap(inside('任务进度'));
      await tester.pump();
      await tester.pump(duration);
      delegate('bad');
      emit(const PayloadToolCompleted(callId: 'bad', success: false));
      delegate('first');
      update(0, StepState.running);
      emit(
        const PayloadUsageUpdated(
          usage: Usage(
            requestId: 'req',
            provider: 'local',
            model: 'worker',
            role: ModelRole.executor,
            confidence: Confidence.unknown,
          ),
        ),
      );
      report('first', '找到输入文件');
      delegate('retry');
      update(0, StepState.running);
      report('retry', '复核输入通过');
      delegate('second');
      update(0, StepState.completed);
      update(1, StepState.running);
      await tester.pump();
      expectProgress(1, 33);
      report('second', '结果一致');
      delegate('third');
      update(1, StepState.completed);
      update(2, StepState.running);
      await tester.pump();
      expectProgress(2, 67);
      report('third', '变更符合预期');
      update(2, StepState.completed);
      await tester.pump();
      await tester.pump(duration);
      expectProgress(3, 100);
      expect(inside(titles.first), findsNothing);
      expect(tester.getSize(card).height, lessThan(50));
      await tester.tap(inside('3/3'));
      await tester.pump();
      await tester.pump(duration);
      for (final title in titles) {
        expect(inside(title), findsOneWidget);
      }
      emit(const PayloadTaskStateChanged(state: TaskState.completed));
      await tester.pumpAndSettle();
      await tester.tap(inside(titles.first));
      await tester.pumpAndSettle();
      expect(inside('执行模型 · worker · 完成 · 0ms'), findsNWidgets(2));
      expect(inside('找到输入文件'), findsOneWidget);
      expect(inside('复核输入通过'), findsOneWidget);
      expect(inside('结果一致'), findsNothing);
      expect(ctrl.head!.stepCalls('s0'), ['first', 'retry']);
      expect(ctrl.head!.stepCalls('s1'), ['second']);
      expect(ctrl.head!.stepCalls('s2'), ['third']);
    },
  );

  testWidgets(
    'FlintPlanCard summarizes verbose multi-paragraph steps, expands detail on tap, and collapses when complete',
    (tester) async {
      final verbose =
          '1. 重构侧边栏交互与选中态\n请仔细检查 sidebar.dart 的滑块偏移测量逻辑，并在会话置顶重排时立即同步高亮条。';
      final summary = summarizePlanStep(verbose);
      expect(summary.title, '重构侧边栏交互与选中态');
      expect(summary.detail, contains('sidebar.dart'));

      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: Scaffold(
            body: FlintPlanCard(
              running: true,
              steps: [
                PayloadPlanUpdated(
                  stepId: 's1',
                  description: verbose,
                  state: StepState.running,
                ),
                const PayloadPlanUpdated(
                  stepId: 's2',
                  description: '验证全部测试通过',
                  state: StepState.pending,
                ),
              ],
            ),
          ),
        ),
      );
      await tester.pump(const Duration(milliseconds: 250));
      expect(find.text('重构侧边栏交互与选中态'), findsOneWidget);
      expect(find.textContaining('滑块偏移测量逻辑'), findsNothing);

      // Tapping the verbose step unfolds its detail block.
      await tester.tap(find.text('重构侧边栏交互与选中态'));
      await tester.pump(const Duration(milliseconds: 260));
      expect(find.textContaining('滑块偏移测量逻辑'), findsOneWidget);

      // When all steps finish and running is false, the card auto-collapses.
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: const Scaffold(
            body: FlintPlanCard(
              running: false,
              steps: [
                PayloadPlanUpdated(
                  stepId: 's1',
                  description: '步骤一',
                  state: StepState.completed,
                ),
              ],
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('1/1'), findsOneWidget);
      expect(find.text('步骤一'), findsNothing);
    },
  );

  testWidgets(
    'Sidebar search clear button clears query and New Session inherits active session workspace',
    (tester) async {
      await _pumpShell(tester, (cmd) async {
        return switch (cmd) {
          DesktopCommandSessions() => DesktopReplySessions(
            settings: _sampleSettings(),
            workspaces: const [
              Workspace(workspaceId: 1, name: 'RepoA', rootPath: r'D:\a'),
              Workspace(workspaceId: 2, name: 'RepoB', rootPath: r'D:\b'),
            ],
            sessions: [
              ChatSession(
                sessionId: 's-a',
                workspaceId: 1,
                label: '甲项目对话',
                after: WireU64('0'),
              ),
              ChatSession(
                sessionId: 's-b',
                workspaceId: 2,
                label: '乙项目对话',
                after: WireU64('0'),
              ),
            ],
          ),
          DesktopCommandWorkspaceStatus() => const DesktopReplyWorkspaceStatus(
            branch: 'main',
          ),
          _ => const DesktopReplyAccepted(),
        };
      });

      // Enter search text -> clear button appears and resets query.
      final searchField = find.descendant(
        of: find.byType(FlintSidebar),
        matching: find.byType(TextField),
      );
      await tester.enterText(searchField, '乙项目');
      await tester.pumpAndSettle();
      expect(find.text('甲项目对话'), findsNothing);
      expect(find.text('乙项目对话'), findsOneWidget);
      await tester.tap(find.byTooltip('清空搜索'));
      await tester.pumpAndSettle();
      expect(find.text('甲项目对话'), findsOneWidget);

      // Select session in RepoB, then click top-level 新建会话 -> stays in RepoB.
      await tester.tap(find.text('乙项目对话'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('新建会话'));
      await tester.pumpAndSettle();
      expect(find.text('在 RepoB 中开始工作'), findsOneWidget);
    },
  );

  testWidgets(
    'extractAiChoicePrompt detects numbered AI options and FlintChoicePopupCard dispatches or fills',
    (tester) async {
      const reply = '''可以继续。我已查看当前工作区。

请告诉我接下来继续哪一项：
1. 优化多 AI 对战性能，解决卡顿问题。
2. 优化 Gemini 坦克 AI 策略。
3. 修复游戏逻辑或界面问题。

直接回复编号即可。''';

      final parsed = extractAiChoicePrompt(reply);
      expect(parsed, isNotNull);
      expect(parsed!.prompt, '请告诉我接下来继续哪一项');
      expect(parsed.options, hasLength(3));
      expect(parsed.options[0].key, '1');
      expect(parsed.options[0].title, '优化多 AI 对战性能，解决卡顿问题');

      // Plain tutorial steps without selection intent should NOT trigger popup.
      const tutorial = '''安装步骤如下：
1. 安装 Rust 工具链。
2. 运行 cargo build。''';
      expect(extractAiChoicePrompt(tutorial), isNull);

      String? sent;
      String? filled;
      var dismissed = false;
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: Scaffold(
            body: Center(
              child: SizedBox(
                width: 680,
                child: FlintChoicePopupCard(
                  choice: parsed,
                  onSelect: (v) => sent = v,
                  onFill: (v) => filled = v,
                  onDismiss: () => dismissed = true,
                ),
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const ValueKey('ai-choice-opt-2')));
      await tester.pump();
      expect(sent, '2. 优化 Gemini 坦克 AI 策略');

      // Hover option 1 -> reveals 填入 button.
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer(location: Offset.zero);
      addTearDown(mouse.removePointer);
      await mouse.moveTo(
        tester.getCenter(find.byKey(const ValueKey('ai-choice-opt-1'))),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('填入').first);
      await tester.pump();
      expect(filled, '1. 优化多 AI 对战性能，解决卡顿问题');

      await tester.tap(find.byKey(const ValueKey('ai-choice-dismiss')));
      await tester.pump();
      expect(dismissed, isTrue);
    },
  );

  testWidgets(
    'Single-model plain-text reply remains visible after snapshot publication without workflow stages',
    (tester) async {
      final ctrl = _makeController(id: 's-plain-reply');
      addTearDown(ctrl.dispose);

      // Simulate streaming plain text (no thinking, no tool calls) followed by
      // history snapshot publication with assistantText populated.
      ctrl.synchronize(
        const HistoryPage(
          sessionId: 's-plain-reply',
          turns: [
            HistoryTurn(
              number: 1,
              userText: '你好',
              assistantText: '',
              askState: AskState.streaming,
              taskId: 'task-1',
              turnId: 'turn-1',
              artifacts: [],
            ),
          ],
        ),
      );
      ctrl.accept(
        _evt(
          's-plain-reply',
          1,
          const PayloadTextDelta(text: '你好！请问有什么我可以帮你的？'),
        ),
      );
      ctrl.accept(
        _evt(
          's-plain-reply',
          2,
          const PayloadTaskStateChanged(state: TaskState.completed),
        ),
      );
      ctrl.synchronize(
        const HistoryPage(
          sessionId: 's-plain-reply',
          turns: [
            HistoryTurn(
              number: 1,
              userText: '你好',
              assistantText: '你好！请问有什么我可以帮你的？',
              askState: AskState.answered,
              taskId: 'task-1',
              turnId: 'turn-1',
              artifacts: [],
            ),
          ],
        ),
      );

      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: Scaffold(body: FlintTranscript(session: ctrl)),
        ),
      );
      await tester.pumpAndSettle();

      // Must render once (never vanish when publishedText arrives alongside text timeline).
      expect(find.text('你好！请问有什么我可以帮你的？'), findsOneWidget);
    },
  );

  testWidgets(
    'Orchestrated reply renders authoritative publishedText even after whitespace delta and labels Planner vs Executor handoff',
    (tester) async {
      final ctrl = _makeController(id: 's-orch-display');
      addTearDown(ctrl.dispose);

      ctrl.synchronize(
        const HistoryPage(
          sessionId: 's-orch-display',
          turns: [
            HistoryTurn(
              number: 1,
              userText: '优化项目',
              assistantText: '',
              askState: AskState.streaming,
              taskId: 'task-1',
              turnId: 'turn-1',
              artifacts: [],
            ),
          ],
        ),
      );
      // 1. Planner emits a stray whitespace delta + planning thought + delegate_task.
      ctrl.accept(
        _evt(
          's-orch-display',
          1,
          const PayloadUsageUpdated(
            usage: Usage(
              requestId: 'req-p1',
              provider: 'openai',
              model: 'gpt-6.3-astra',
              role: ModelRole.planner,
              confidence: Confidence.unknown,
            ),
          ),
        ),
      );
      ctrl.accept(_evt('s-orch-display', 2, const PayloadTextDelta(text: ' ')));
      ctrl.accept(
        _evt('s-orch-display', 3, const PayloadThinkingDelta(text: '拆解优化方案')),
      );
      ctrl.accept(
        _evt(
          's-orch-display',
          4,
          const PayloadToolStarted(
            callId: 't-1',
            tool: 'delegate_task',
            detail: '优化 src/game/bot-pool.ts 的并发池稳定性。',
          ),
        ),
      );
      // 2. Switch to Executor model -> thinking + file edit.
      ctrl.accept(
        _evt(
          's-orch-display',
          5,
          const PayloadUsageUpdated(
            usage: Usage(
              requestId: 'req-e1',
              provider: 'ds',
              model: 'deepseek-flash',
              role: ModelRole.executor,
              confidence: Confidence.unknown,
            ),
          ),
        ),
      );
      ctrl.accept(
        _evt(
          's-orch-display',
          6,
          const PayloadThinkingDelta(text: '定位 bot-pool.ts 竞态'),
        ),
      );
      ctrl.accept(
        _evt(
          's-orch-display',
          7,
          const PayloadToolStarted(
            callId: 't-2',
            tool: 'replace_in_file',
            detail: 'src/game/bot-pool.ts',
          ),
        ),
      );
      ctrl.accept(
        _evt(
          's-orch-display',
          8,
          PayloadToolCompleted(
            callId: 't-2',
            success: true,
            output: InlineText(
              'Replaced 1 occurrence(s) in src/game/bot-pool.ts (+2 -1)',
            ),
          ),
        ),
      );
      ctrl.accept(
        _evt(
          's-orch-display',
          9,
          PayloadToolCompleted(
            callId: 't-1',
            success: true,
            output: InlineText(
              '{"step_id":"step-1","workspace_verified":true}',
            ),
          ),
        ),
      );
      // 3. Snapshot arrives BEFORE trailing TextDelta (the exact chat-24 race!).
      ctrl.synchronize(
        const HistoryPage(
          sessionId: 's-orch-display',
          turns: [
            HistoryTurn(
              number: 1,
              userText: '优化项目',
              assistantText: '已完成项目梳理与稳定性优化。',
              askState: AskState.answered,
              taskId: 'task-1',
              turnId: 'turn-1',
              artifacts: [],
            ),
          ],
        ),
      );
      ctrl.accept(
        _evt(
          's-orch-display',
          10,
          const PayloadTextDelta(text: '已完成项目梳理与稳定性优化。'),
        ),
      );
      ctrl.accept(
        _evt(
          's-orch-display',
          11,
          const PayloadTaskStateChanged(state: TaskState.completed),
        ),
      );

      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: Scaffold(body: FlintTranscript(session: ctrl)),
        ),
      );
      await tester.pumpAndSettle();

      // Final authoritative answer MUST be visible once!
      expect(find.text('已完成项目梳理与稳定性优化。'), findsOneWidget);
      // Collapsed workflow header notes dual-model collaboration; expanding shows both models.
      expect(find.textContaining('双模型协作'), findsOneWidget);
      await tester.tap(find.textContaining('双模型协作'));
      await tester.pumpAndSettle();
      expect(find.text('主力规划'), findsOneWidget);
      expect(find.text('gpt-6.3-astra'), findsOneWidget);
      expect(find.text('执行模型'), findsOneWidget);
      expect(find.text('deepseek-flash'), findsOneWidget);
      await tester.tap(find.text('已执行 1 项工具'));
      await tester.pumpAndSettle();
      expect(find.text('委派子任务'), findsOneWidget);
    },
  );

  testWidgets(
    'Undo/Redo UI sync, external diff delta preview, line numbers, and Markdown code/inline selection polish',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1280, 860));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      // 1. External blob preview extracts +100 -52 before expanding.
      final externalDiff = HistoryArtifact(
        callId: 'diff-ext',
        kind: ArtifactKind.diff,
        body: HistoryBodyExternal(
          blob: BlobRef(
            hash: 'a' * 64,
            bytes: WireU64('5200'),
            mediaType: 'text/plain',
            preview: InlineText(
              '--- a/src/game/bot-pool.ts\n'
              '+++ b/src/game/bot-pool.ts\n'
              '@@ -9,52 +9,100 @@\n'
              '-old line\n'
              '+new line\n',
            ),
          ),
        ),
      );
      final delta = countDiffDelta(externalDiff);
      expect(delta, isNotNull);
      expect(delta!.added, 100);
      expect(delta.removed, 52);

      // 2. FlintDiffView renders old/new line numbers & Markdown code block shows
      //    line count, line numbers, and translucent inline code fill.
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: Scaffold(
            body: ListView(
              children: const [
                FlintMarkdown(
                  text:
                      '降低 `App.tsx` 复杂度：\n\n'
                      '```bash\n'
                      'npm test\n'
                      'npm run build\n'
                      '```',
                ),
                FlintDiffView(
                  text:
                      '--- a/a.ts\n'
                      '+++ b/a.ts\n'
                      '@@ -9,2 +9,3 @@\n'
                      ' const keep = 1;\n'
                      '-const oldVal = 2;\n'
                      '+const newVal = 3;\n'
                      '+const extra = 4;\n',
                ),
              ],
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      // Code block header shows language + line count.
      expect(find.text('bash'), findsOneWidget);
      expect(find.text('2 行'), findsOneWidget);
      // Inline code uses translucent background so selection highlight shows through.
      final richWidgets = tester.widgetList<Text>(find.byType(Text));
      TextSpan? inlineCodeSpan;
      for (final t in richWidgets) {
        final span = t.textSpan;
        if (span is TextSpan && span.children != null) {
          for (final child in span.children!) {
            if (child is TextSpan &&
                (child.text?.contains('App.tsx') ?? false)) {
              inlineCodeSpan = child;
            }
          }
        }
      }
      expect(inlineCodeSpan, isNotNull);
      expect(inlineCodeSpan!.style?.backgroundColor?.a, lessThan(0.5));
      // Diff viewer displays parsed line numbers 9, 10, 11.
      expect(find.text('9'), findsWidgets);
      expect(find.text('10'), findsWidgets);
      expect(find.text('11'), findsOneWidget);

      // 3. End-to-end Undo <-> Redo synchronization between Transcript card and Inspector.
      var undone = false;
      var undoCalls = 0;
      var redoCalls = 0;
      final ctrl = _makeController(
        command: (cmd) async {
          if (cmd is DesktopCommandChanges) {
            return DesktopReplyChanges(
              files: [
                FileChange(
                  turnId: 'turn-1',
                  number: 1,
                  path: 'src/game/bot-pool.ts',
                  undone: undone,
                  canRedo: undone ? true : null,
                  diff: externalDiff,
                ),
              ],
            );
          }
          if (cmd is DesktopCommandUndo) {
            undoCalls++;
            undone = true;
            return const DesktopReplyAccepted();
          }
          if (cmd is DesktopCommandRedo) {
            redoCalls++;
            undone = false;
            return const DesktopReplyAccepted();
          }
          return const DesktopReplyAccepted();
        },
      );
      addTearDown(ctrl.dispose);

      ctrl.synchronize(
        HistoryPage(
          sessionId: 's-1',
          turns: [
            HistoryTurn(
              number: 1,
              userText: '优化代码',
              assistantText: '已完成修改。',
              askState: AskState.answered,
              taskId: 'task-1',
              turnId: 'turn-1',
              artifacts: [externalDiff],
            ),
          ],
        ),
      );
      ctrl.setCaughtUp(true);
      await ctrl.refreshLiveChanges();

      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: Scaffold(
            body: Row(
              children: [
                Expanded(child: FlintTranscript(session: ctrl)),
                SizedBox(
                  width: 360,
                  child: FlintInspector(
                    session: ctrl,
                    tab: 1,
                    visible: true,
                    onTabChanged: (_) {},
                    onClose: () {},
                  ),
                ),
              ],
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      // External diff badge +100 -52 appears immediately without expanding.
      expect(find.text('+100'), findsWidgets);
      expect(find.text('-52'), findsWidgets);
      expect(find.text('已更改 1 个文件'), findsOneWidget);
      expect(find.byKey(const ValueKey('undo-turn-turn-1')), findsOneWidget);

      // Click Undo in inspector -> both inspector & transcript update to undone + redo buttons.
      await tester.tap(find.byKey(const ValueKey('undo-turn-turn-1')));
      await tester.pumpAndSettle();
      expect(undoCalls, 1);
      expect(find.text('已撤销 1 个文件'), findsOneWidget);
      expect(find.text('已还原磁盘'), findsOneWidget);
      expect(find.byKey(const ValueKey('redo-turn-turn-1')), findsOneWidget);
      expect(find.byKey(const ValueKey('turn-redo-1')), findsOneWidget);

      // Click Redo in transcript bottom card -> both panels revert to active changed state.
      await tester.tap(find.byKey(const ValueKey('turn-redo-1')));
      await tester.pumpAndSettle();
      expect(redoCalls, 1);
      expect(find.text('已更改 1 个文件'), findsOneWidget);
      expect(find.byKey(const ValueKey('undo-turn-turn-1')), findsOneWidget);
    },
  );

  testWidgets(
    'Usage popover shows TTFT, token speed, turn duration, and token breakdown from real event timestamps',
    (tester) async {
      final ctrl = _makeController();
      addTearDown(ctrl.dispose);

      ctrl.synchronize(
        const HistoryPage(
          sessionId: 's-1',
          turns: [
            HistoryTurn(
              number: 1,
              userText: '测速',
              assistantText: '',
              askState: AskState.streaming,
              taskId: 'task-1',
              turnId: 'turn-1',
              artifacts: [],
            ),
          ],
        ),
      );
      ctrl.setCaughtUp(true);

      EventDelta timedEvt(int seq, int tsMs, Payload payload) => EventDelta(
        eventId: 'evt-$seq',
        sequence: WireU64('$seq'),
        sessionId: 's-1',
        taskId: 'task-1',
        turnId: 'turn-1',
        timestamp: WireU64('$tsMs'),
        payload: payload,
      );

      ctrl.accept(
        timedEvt(
          1,
          1000,
          const PayloadTaskStateChanged(state: TaskState.running),
        ),
      );
      ctrl.accept(timedEvt(2, 1620, const PayloadThinkingDelta(text: '思考')));
      ctrl.accept(timedEvt(3, 2120, const PayloadTextDelta(text: '正文')));
      ctrl.accept(timedEvt(4, 3620, const PayloadTextDelta(text: '结束')));
      ctrl.accept(
        timedEvt(
          5,
          3620,
          const PayloadUsageUpdated(
            usage: Usage(
              requestId: 'req-1',
              provider: 'ds',
              model: 'deepseek-chat',
              role: ModelRole.executor,
              confidence: Confidence.reported,
              inputTokens: 19600,
              outputTokens: 120,
              reasoningTokens: 40,
              cacheReadTokens: 14700,
              contextUsed: 19600,
              contextLimit: 1000000,
            ),
          ),
        ),
      );
      ctrl.accept(
        timedEvt(
          6,
          3620,
          const PayloadTaskStateChanged(state: TaskState.completed),
        ),
      );

      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: Scaffold(
            body: Center(
              child: FlintUsageButton(
                session: ctrl,
                model: const ModelRef(
                  providerId: 'ds',
                  modelId: 'deepseek-chat',
                ),
                primaryLabel: 'deepseek-chat',
                configuredLimit: 1000000,
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      await tester.tap(find.byTooltip('本轮用量与费用'));
      await tester.pumpAndSettle();

      // TTFT = 1620 - 1000 = 620 ms; gen window = 3620 - 1620 = 2000 ms -> 120 tok / 2s = 60.0 tok/s; total = 2.62 s
      expect(find.text('当前模型 · deepseek-chat'), findsOneWidget);
      expect(find.text('首字延迟'), findsOneWidget);
      expect(find.text('620 ms'), findsOneWidget);
      expect(find.text('生成速度'), findsOneWidget);
      expect(find.text('60.0 tok/s'), findsOneWidget);
      expect(find.text('本轮耗时'), findsOneWidget);
      expect(find.text('2.62 s'), findsOneWidget);
      expect(find.text('输入 / 输出'), findsOneWidget);
      expect(find.text('19.6K / 120'), findsOneWidget);
      expect(find.text('推理 Token'), findsOneWidget);
      expect(find.text('40'), findsOneWidget);
    },
  );

  testWidgets('Bold text keeps its weight around inline code', (tester) async {
    await tester.pumpWidget(
      MaterialApp(
        theme: buildFlintTheme(Brightness.light),
        home: const Scaffold(
          body: FlintMarkdown(text: '已完成 **修复 `postMessage` 逻辑**。'),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final root = tester
        .widgetList<Text>(find.byType(Text))
        .map((text) => text.textSpan)
        .whereType<TextSpan>()
        .singleWhere((span) => span.toPlainText().contains('postMessage'));
    final weights = <String, FontWeight?>{};
    void collect(TextSpan span, FontWeight? inherited) {
      final weight = span.style?.fontWeight ?? inherited;
      if (span.text case final text?) weights[text] = weight;
      for (final child
          in span.children?.whereType<TextSpan>() ?? const <TextSpan>[]) {
        collect(child, weight);
      }
    }

    collect(root, null);
    expect(weights['修复 '], FontWeight.w600);
    expect(weights[' 逻辑'], FontWeight.w600);
    expect(weights['\u202FpostMessage\u202F'], FontWeight.w500);
  });

  testWidgets(
    'User turn ruler aligns unmounted turns across uneven reply heights',
    (tester) async {
      final ctrl = _makeController();
      addTearDown(ctrl.dispose);
      ctrl.synchronize(
        HistoryPage(
          sessionId: 's-1',
          turns: [
            for (var i = 36; i >= 1; i--)
              HistoryTurn(
                number: i,
                userText: '目标问题 $i',
                assistantText: i == 28 || i == 36 ? '长回复\n' * 140 : '短回复',
                askState: AskState.answered,
                artifacts: const [],
              ),
          ],
        ),
      );
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: Scaffold(
            body: FlintTranscript(session: ctrl, bottomPadding: 80),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final ruler = tester.getRect(
        find.byKey(const ValueKey('user-turn-ruler')),
      );
      final top = tester.getTopLeft(find.byType(ListView).first).dy;
      expect(find.text('目标问题 16'), findsNothing);
      Offset tick(int number) => Offset(
        ruler.center.dx,
        ruler.top + (number - 0.5) * ruler.height / 36,
      );
      for (final number in [16, 36, 30, 2]) {
        await tester.tapAt(tick(number));
        await tester.pumpAndSettle();
        final prompt = find.text('目标问题 $number');
        expect(prompt, findsOneWidget);
        // The message starts at the viewport edge, with a 14 px prompt inset.
        expect(tester.getTopLeft(prompt).dy, closeTo(top + 14, 1));
      }

      // A pending correction from the first click must not override the second.
      await tester.tapAt(tick(3));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 30));
      await tester.tapAt(tick(24));
      await tester.pumpAndSettle();
      expect(tester.getTopLeft(find.text('目标问题 24')).dy, closeTo(top + 14, 1));
      expect(find.byType(SnackBar), findsNothing);
    },
  );

  testWidgets(
    'User turn ruler shows hover preview and small upward scroll pauses live output',
    (tester) async {
      final ctrl = _makeController();
      addTearDown(ctrl.dispose);
      ctrl.synchronize(
        HistoryPage(
          sessionId: 's-1',
          turns: [
            for (var i = 10; i >= 1; i--)
              HistoryTurn(
                number: i,
                userText: '第 $i 轮标题\n检查 `src/app_$i.ts` 的状态',
                assistantText: i == 10 ? '' : '详情行\n' * 8,
                askState: i == 10 ? AskState.streaming : AskState.answered,
                taskId: 't-$i',
                turnId: 'turn-$i',
                artifacts: const [],
              ),
          ],
        ),
      );
      ctrl.setCaughtUp(true);
      void append(int seq, String text) {
        ctrl.accept(
          _evt(
            's-1',
            seq,
            PayloadTextDelta(text: text),
            taskId: 't-10',
            turnId: 'turn-10',
          ),
        );
      }

      append(1, '正在输出\n' * 10);

      await tester.binding.setSurfaceSize(const Size(1000, 720));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: Scaffold(
            body: FlintTranscript(session: ctrl, bottomPadding: 140),
          ),
        ),
      );
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));

      // 1. User turn ruler is visible and shows a border-only preview on hover.
      final ruler = find.byKey(const ValueKey('user-turn-ruler'));
      expect(ruler, findsOneWidget);
      final rulerRect = tester.getRect(ruler);
      expect(rulerRect.height, closeTo(110, 1));
      expect(rulerRect.center.dy, closeTo(302, 1));
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      addTearDown(mouse.removePointer);
      await mouse.addPointer(location: Offset.zero);
      final rect = tester.getRect(ruler);
      await mouse.moveTo(Offset(rect.center.dx, rect.top + 4));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 200));
      final preview = find.byKey(const ValueKey('user-turn-ruler-preview'));
      expect(preview, findsOneWidget);
      final previewDec =
          tester.widget<Container>(preview).decoration! as BoxDecoration;
      expect(previewDec.boxShadow, isNull);
      expect(find.text('第 1 轮标题'), findsWidgets);

      // 2. Small upward scroll (< 120px) disengages auto-follow so metrics updates
      //    do not yank the viewport back to the bottom.
      final scrollable = tester.state<ScrollableState>(
        find.byType(Scrollable).first,
      );
      final pos = scrollable.position;
      expect(pos.extentAfter, 0);
      final point = tester.getCenter(find.byType(ListView).first);
      await mouse.moveTo(point);
      await tester.pumpAndSettle();
      await tester.sendEventToBinding(
        PointerScrollEvent(
          kind: PointerDeviceKind.mouse,
          position: point,
          scrollDelta: const Offset(0, -1),
        ),
      );

      await tester.pump();
      expect(pos.extentAfter, 1);
      final before = pos.maxScrollExtent;
      final heldAt = pos.pixels;
      append(2, '新输出\n');
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 250));
      await tester.pump();
      expect(pos.maxScrollExtent, greaterThan(before));
      expect(pos.pixels, heldAt);
      expect(pos.extentAfter, inInclusiveRange(2, 120));
      final unread = find.bySemanticsLabel('有新消息');
      expect(unread, findsOneWidget);
      pos.jumpTo(pos.maxScrollExtent - 2);
      await tester.pump();
      expect(unread, findsOneWidget);
      pos.jumpTo(pos.maxScrollExtent);
      await tester.pump();
      expect(unread, findsNothing);
      append(3, '继续输出\n');
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 250));
      expect(pos.extentAfter, 0);
    },
  );
}
