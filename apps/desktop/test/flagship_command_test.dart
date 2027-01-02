import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/inspector.dart';
import 'package:flint/ui/line_delta.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/prompt_snippets.dart';
import 'package:flint/ui/session_search_dialog.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/sidebar.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/rendering.dart'
    show RenderParagraph, RenderRepaintBoundary;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _planner = ModelRef(providerId: 'local', modelId: 'atlas');
const _executor = ModelRef(providerId: 'local', modelId: 'core');
const _settings = DesktopSettings(
  providers: [
    ProviderConfig(
      id: 'local',
      name: '本地',
      enabled: true,
      format: ByokFormat.openAiCompatible,
      baseUrl: '',
    ),
  ],
  models: [
    ModelConfig(
      providerId: 'local',
      modelId: 'atlas',
      displayName: '本地 Atlas Pro',
      enabled: true,
      supportsReasoning: false,
      contextLimit: 128000,
      multiplier: '1',
    ),
    ModelConfig(
      providerId: 'local',
      modelId: 'core',
      displayName: 'Core 3.2',
      enabled: true,
      supportsReasoning: false,
      contextLimit: 64000,
      multiplier: '1',
    ),
  ],
  routing: RoleRouting(executor: _executor, planner: _planner),
  leftWidth: 268,
  rightWidth: 380,
);

class _Snippets extends PromptSnippetStore {
  @override
  Future<PromptSnippets> load() async => PromptSnippets.defaults;
}

const _titles = [
  '优化请求重试策略',
  '迁移缓存索引',
  '异步队列压测',
  '清理过期配置',
  '对齐导航栏间距',
  '导出面板布局',
  '检查通知权限',
];

FileChange _change(String path, String patch) => FileChange(
  path: path,
  turnId: 'edit',
  number: 1,
  undone: false,
  diff: HistoryArtifact(
    callId: path,
    kind: ArtifactKind.diff,
    body: HistoryBodyInline(
      text: InlineText('--- a/$path\n+++ b/$path\n$patch'),
    ),
  ),
);

final _files = [
  _change('lib/network/retry_policy.dart', '''@@ -18,4 +18,9 @@
-  return attempt < 5;
+  if (attempt >= maxRetries) return false;
+  return status == 429 || status == 503;
 }
-const delay = Duration(seconds: 1);
+
+Duration nextDelay(int attempt) {
+  final seconds = min(1 << attempt, 8);
+  return Duration(seconds: seconds);
+}
'''),
  _change('lib/network/client.dart', '''@@ -42,2 +42,5 @@
-  await wait(delay);
-  return send(request);
+  if (!policy.canRetry(response, attempt)) {
+    return response;
+  }
+  await wait(nextDelay(attempt));
+  return send(request, attempt + 1);'''),
  _change('test/network/retry_policy_test.dart', '''@@ -24,1 +24,6 @@
-  expect(attempts, 5);
+  expect(attempts, 3);
+  expect(nextDelay(0).inSeconds, 1);
+  expect(nextDelay(1).inSeconds, 2);
+  expect(nextDelay(2).inSeconds, 4);
+  expect(nextDelay(3).inSeconds, 8);
+  expect(nextDelay(4).inSeconds, 8);'''),
  _change(
    'lib/network/limits.dart',
    '@@ -1 +1 @@\n-const maxRetries = 5;\n+const maxRetries = 3;',
  ),
  _change('docs/network.md', '@@ -1 +1 @@\n-立即重试\n+指数退避'),
];

const _boundary = ValueKey('workbench-render');
Finder _row(int index) => find.descendant(
  of: find.byType(FlintSidebar),
  matching: find.text(_titles[index]),
);
FlintComposer _composer(WidgetTester tester) =>
    tester.widget<FlintComposer>(find.byType(FlintComposer));
ScrollPosition _position(WidgetTester tester) => tester
    .widget<ListView>(
      find
          .descendant(
            of: find.byType(FlintTranscript),
            matching: find.byType(ListView),
          )
          .first,
    )
    .controller!
    .position;

Future<void> _settle(WidgetTester tester) async {
  await tester.pump();
  for (var i = 0; i < 5; i++) {
    await tester.pump(const Duration(milliseconds: 100));
  }
  expect(tester.takeException(), isNull);
}

Future<void> _mount(
  WidgetTester tester,
  List<DesktopCommand> sent, {
  Brightness tone = Brightness.light,
  Map<int, List<String>> tags = const {},
}) async {
  final queues = <String, List<QueuedFollowUp>>{};
  var serial = 0;
  DesktopReplyFollowUpQueue snapshot(String id, [String? queueId]) =>
      DesktopReplyFollowUpQueue(
        queueId: queueId,
        queue: FollowUpQueueSnapshot(
          sessionId: id,
          entries: List.unmodifiable(queues[id] ?? const <QueuedFollowUp>[]),
        ),
      );
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = const Size(1440, 900);
  addTearDown(tester.view.reset);
  await tester.pumpWidget(
    RepaintBoundary(
      key: _boundary,
      child: MaterialApp(
        theme: buildFlintTheme(tone),
        home: FlintShell(
          dark: tone == Brightness.dark,
          onToggleTheme: () {},
          snippetStore: _Snippets(),
          feedFactory: (meta) {
            final feed = SessionFeed(
              '',
              SessionCursor(sessionId: meta.sessionId),
            );
            unawaited(feed.close());
            return feed;
          },
          command: (cmd) async {
            sent.add(cmd);
            switch (cmd) {
              case DesktopCommandCreate(:final workspaceId) ||
                  DesktopCommandCreateWorktreeSession(
                    workspaceId: final int? workspaceId,
                  ):
                return DesktopReplyCreated(
                  session: ChatSession(
                    sessionId: 'created',
                    label: '新任务',
                    workspaceId: workspaceId,
                    after: WireU64('0'),
                    model: _executor,
                  ),
                );
              case DesktopCommandQueueFollowUp(:final sessionId, :final prompt):
                final queue = queues.putIfAbsent(sessionId, () => []);
                final id = 'queued-${++serial}';
                queue.add(
                  QueuedFollowUp(
                    queueId: id,
                    position: queue.length + 1,
                    preview: prompt,
                    createdAtMs: WireU64('0'),
                  ),
                );
                return snapshot(sessionId, id);
              case DesktopCommandGetFollowUpQueue(:final sessionId):
                return snapshot(sessionId);
              case DesktopCommandCancelQueuedFollowUp(
                :final sessionId,
                :final queueId,
              ):
                queues[sessionId]?.removeWhere(
                  (entry) => entry.queueId == queueId,
                );
                return snapshot(sessionId);
              case DesktopCommandClearFollowUpQueue(:final sessionId):
                queues[sessionId]?.clear();
                return snapshot(sessionId);
              case DesktopCommandForkSession(
                :final sessionId,
                :final upToTurnNumber,
              ):
                return DesktopReplyCreated(
                  session: ChatSession(
                    sessionId: 'branch',
                    label: '重试策略分支',
                    workspaceId: 1,
                    parentSessionId: sessionId,
                    forkedFromTurn: upToTurnNumber,
                    after: WireU64('0'),
                    model: _executor,
                  ),
                );
              default:
                break;
            }
            return switch (cmd) {
              DesktopCommandSessions() => DesktopReplySessions(
                settings: _settings,
                workspaces: const [
                  Workspace(
                    workspaceId: 1,
                    name: 'Atlas SDK',
                    rootPath: 'atlas',
                  ),
                  Workspace(
                    workspaceId: 2,
                    name: 'Flint Desktop',
                    rootPath: 'desktop',
                  ),
                ],
                sessions: [
                  for (final (i, title) in _titles.indexed)
                    ChatSession(
                      sessionId: 's$i',
                      label: title,
                      workspaceId: i < 4 ? 1 : 2,
                      after: WireU64('0'),
                      model: _executor,
                      planner: i == 0,
                      pinned: i == 0,
                      tags: tags[i],
                    ),
                ],
              ),
              DesktopCommandListSessionTags() when tags.isNotEmpty =>
                DesktopReplySessionTags(
                  tags: tags.values.expand((t) => t).toSet().toList(),
                ),
              DesktopCommandWorkspaceStatus() =>
                const DesktopReplyWorkspaceStatus(branch: 'feat/retry-policy'),
              DesktopCommandChanges() => DesktopReplyChanges(files: _files),
              DesktopCommandExportSession(sessionId: 's0') =>
                DesktopReplyExported(
                  through: 1,
                  content: jsonEncode({
                    'session_id': 's0',
                    'title': _titles.first,
                    'turns': [
                      {
                        'turn_no': 1,
                        'user': '把网络层的固定间隔重试改成指数退避，补齐边界测试。',
                        'assistant':
                            '已更新 `RetryPolicy`，并补齐边界测试。\n\n'
                            '只对 429 和 503 响应重试，最多重试 3 次。\n'
                            '每次等待时间翻倍，最长等待 8 秒。\n\n'
                            '```dart\nfinal seconds = min(1 << attempt, 8);\n```',
                        'tools': [],
                      },
                    ],
                  }),
                ),
              _ => const DesktopReplyAccepted(),
            };
          },
        ),
      ),
    ),
  );
  await _settle(tester);
}

Future<SessionController> _select(WidgetTester tester, int i) async {
  await tester.tap(_row(i));
  await _settle(tester);
  return _composer(tester).session!;
}

void _seed(
  SessionController session, {
  bool running = false,
  int count = 5,
  String tail = '',
}) {
  session.synchronize(
    HistoryPage(
      sessionId: session.feed.cursor.sessionId,
      turns: [
        if (running)
          HistoryTurn(
            number: 2,
            userText: '再检查一下并发请求，避免多个客户端在同一秒重试。',
            assistantText: tail,
            turnId: 'active',
            taskId: 'task',
            askState: AskState.streaming,
            artifacts: const [],
          ),
        HistoryTurn(
          number: 1,
          turnId: 'edit',
          askState: AskState.answered,
          userText: '把网络层的固定间隔重试改成指数退避，补齐边界测试。',
          assistantText:
              '已把重试逻辑收进 `RetryPolicy`，调用方只负责发送请求。\n\n'
              '- **触发条件**   仅对 429 和 503 响应重试，其他错误直接返回。\n'
              '- **等待时间**   从 1 秒开始，每次翻倍，最长等待 8 秒。\n'
              '- **重试上限**   每个请求最多重试 3 次，避免无限排队。\n\n'
              '边界测试已覆盖首轮延迟、间隔上限和重试次数。',
          artifacts: [for (final file in _files.take(count)) file.diff],
        ),
      ],
    ),
  );
  session.setCaughtUp(true);
}

void _emit(SessionController session, int n, Payload payload) {
  session.accept(
    EventDelta(
      eventId: 'e$n',
      sessionId: session.feed.cursor.sessionId,
      taskId: 'task',
      turnId: 'active',
      sequence: WireU64('$n'),
      timestamp: WireU64('${n * 1000}'),
      payload: payload,
    ),
  );
}

void _request(SessionController session) {
  _emit(session, 1, const PayloadTaskStateChanged(state: TaskState.running));
  _emit(
    session,
    2,
    const PayloadApprovalRequested(
      requestId: 'once',
      callId: 'edit',
      operation: 'write_file',
      target: 'lib/index.dart',
      arguments: [],
      impact: '更新索引',
      risk: '写入文件',
    ),
  );
  _emit(
    session,
    3,
    const PayloadTaskStateChanged(state: TaskState.awaitingApproval),
  );
}

const _previewStudio = bool.fromEnvironment('FLINT_STUDIO_PREVIEW');

Future<void> _capture(
  WidgetTester tester,
  String name, {
  RenderParagraph? preview,
}) async {
  final boundary = tester.renderObject<RenderRepaintBoundary>(
    find.byKey(_boundary),
  );
  await tester.runAsync(() async {
    final image = await boundary.toImage();
    expect(image.width, 1440);
    expect(image.height, 900);
    if (preview != null) {
      // Ahem draws solid squares even when Text.data is correct. Sample
      // the actual glyphs at 1x so a partial CJK font fails the render.
      final pixels = (await image.toByteData())!;
      final text = preview.text.toPlainText();
      for (final char in ['试', '测']) {
        final start = text.indexOf(char);
        final box = preview
            .getBoxesForSelection(
              TextSelection(baseOffset: start, extentOffset: start + 1),
            )
            .single
            .toRect()
            .shift(preview.localToGlobal(Offset.zero));
        final shades = {
          for (int y = box.top.ceil(); y < box.bottom.floor(); y++)
            for (int x = box.left.ceil(); x < box.right.floor(); x++)
              pixels.getUint8((y * image.width + x) * 4),
        };
        expect(shades.length, greaterThan(8), reason: '缺少字形 $char');
      }
    }
    final data = await image.toByteData(format: ui.ImageByteFormat.png);
    image.dispose();
    final png = File('../../TMP/ui_preview_shots/$name.png');
    await png.parent.create(recursive: true);
    await png.writeAsBytes(data!.buffer.asUint8List());
  });
}

void _streamRetry(SessionController session, {String prompt = '继续'}) {
  session.synchronize(
    HistoryPage(
      sessionId: session.feed.cursor.sessionId,
      turns: [
        const HistoryTurn(
          number: 2,
          userText: '再验证一下并发请求，避免多个客户端在同一秒重试。',
          assistantText: '',
          turnId: 'active',
          taskId: 'task',
          askState: AskState.streaming,
          artifacts: [],
        ),
        HistoryTurn(
          number: 1,
          turnId: 'edit',
          askState: AskState.answered,
          userText: prompt,
          assistantText:
              '已将固定间隔改为**指数退避**，仅在收到 429 或 503 时重试。\n\n'
              '每次请求最多重试 3 次，等待时间从 1 秒递增到 4 秒。边界测试已通过。',
          artifacts: [for (final file in _files.take(3)) file.diff],
        ),
      ],
    ),
  );
  session.setCaughtUp(true);
  _emit(session, 1, const PayloadTaskStateChanged(state: TaskState.running));
  _emit(
    session,
    2,
    const PayloadToolStarted(
      callId: 'read',
      tool: 'read_file',
      detail: 'lib/network/retry_policy.dart',
    ),
  );
  _emit(session, 3, const PayloadToolCompleted(callId: 'read', success: true));
  _emit(
    session,
    4,
    const PayloadToolStarted(
      callId: 'test',
      tool: 'run_workspace_command',
      detail: 'dart test test/network',
    ),
  );
}

void main() {
  testWidgets('最后一个任务结束后退出筛选，恢复全部会话并隐藏胶囊', (tester) async {
    await _mount(tester, []);
    final first = await _select(tester, 0);
    _seed(first, running: true);
    final second = await _select(tester, 1);
    _seed(second, running: true, count: 0);
    _request(second);
    await _settle(tester);
    final rail = find.byType(FlintSidebar);
    Finder inside(Finder finder) => find.descendant(of: rail, matching: finder);
    expect(inside(find.byType(FlintPulseDot)), findsOneWidget);
    expect(inside(find.byType(LineDeltaLabel)), findsOneWidget);
    final amber = tester.widget<Text>(inside(find.text('待审批')));
    expect(amber.style?.color, const Color(0xFF955100));
    await tester.tap(find.byKey(const ValueKey('filter-pending')));
    await _settle(tester);
    expect(_row(0), findsNothing);
    _seed(first);
    _seed(second);
    await _settle(tester);
    expect(find.byKey(const ValueKey('filter-all')), findsNothing);
    expect(_row(0), findsOneWidget);
    expect(_row(1), findsOneWidget);
  });

  testWidgets('标签与任务状态取交集，右键菜单仍可编辑待审批会话的标签', (tester) async {
    await _mount(
      tester,
      [],
      tags: const {
        0: ['网络'],
        1: ['网络'],
        3: ['网络'],
      },
    );
    _seed(await _select(tester, 0), running: true);
    _seed(await _select(tester, 2), running: true);
    final waiting = await _select(tester, 1);
    _seed(waiting, running: true);
    _request(waiting);
    await _settle(tester);

    await tester.tap(find.text('全部标签'));
    await _settle(tester);
    await tester.tap(find.text('网络'));
    await _settle(tester);
    expect(_row(2), findsNothing);
    expect(_row(3), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('filter-running')));
    await _settle(tester);
    expect(_row(0), findsOneWidget);
    expect(_row(1), findsNothing);
    expect(_row(2), findsNothing);
    expect(_row(3), findsNothing);
    await tester.tap(find.byKey(const ValueKey('filter-pending')));
    await _settle(tester);
    expect(_row(0), findsNothing);
    expect(_row(1), findsOneWidget);
    expect(find.text('#网络'), findsOneWidget);

    await tester.tap(
      _row(1),
      kind: PointerDeviceKind.mouse,
      buttons: kSecondaryMouseButton,
    );
    await _settle(tester);
    expect(find.text('编辑标签'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyT);
    await _settle(tester);
    expect(find.text('会话标签'), findsOneWidget);
    expect(find.byType(InputChip), findsOneWidget);
  });

  testWidgets('用量浮层打开和关闭动画期间，审批键不穿透', (tester) async {
    final sent = <DesktopCommand>[];
    await _mount(tester, sent);
    final session = await _select(tester, 1);
    _seed(session, running: true, count: 0);
    _request(session);
    await _settle(tester);
    await tester.tap(find.byType(FlintUsageButton));
    await _settle(tester);
    expect(find.byKey(const ValueKey('context-popover')), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(sent.whereType<DesktopCommandControl>(), isEmpty);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.numpadEnter);
    await _settle(tester);
    expect(sent.whereType<DesktopCommandControl>(), isEmpty);
    expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    expect(sent.whereType<DesktopCommandControl>(), hasLength(1));
  });

  testWidgets('模型下拉退出期间拦截回车，保留输入框草稿', (tester) async {
    final sent = <DesktopCommand>[];
    await _mount(tester, sent);
    final session = await _select(tester, 1);
    _seed(session);
    await _settle(tester);
    final composer = _composer(tester);
    composer.controller.text = '保存草稿  ';
    await tester.tap(find.byKey(const ValueKey('composer-model')));
    await _settle(tester);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await _settle(tester);
    expect(sent.whereType<DesktopCommandSend>(), isEmpty);
    expect(composer.controller.text, '保存草稿  ');
    expect(composer.focusNode.hasPrimaryFocus, isTrue);
    expect(_composer(tester).session, same(session));
  });

  testWidgets('输入法组合中回车、Esc 不审批也不发送或切换', (tester) async {
    final sent = <DesktopCommand>[];
    await _mount(tester, sent);
    final session = await _select(tester, 1);
    _seed(session, running: true, count: 0);
    _request(session);
    await _settle(tester);
    const composing = TextEditingValue(
      text: 'pinyin',
      selection: TextSelection.collapsed(offset: 6),
      composing: TextRange(start: 0, end: 6),
    );
    final editor = _composer(tester).controller;
    editor.value = composing;
    for (final key in [
      LogicalKeyboardKey.enter,
      LogicalKeyboardKey.escape,
      LogicalKeyboardKey.numpadEnter,
    ]) {
      await tester.sendKeyEvent(key);
      await tester.pump();
      expect(editor.value, composing);
      expect(_composer(tester).session, same(session));
    }
    expect(sent.whereType<DesktopCommandControl>(), isEmpty);
    expect(sent.whereType<DesktopCommandSend>(), isEmpty);
  });

  testWidgets('同项目另一会话在确认框期间开始并结束任务，原回退失效', (tester) async {
    final sent = <DesktopCommand>[];
    await _mount(tester, sent);
    final other = await _select(tester, 1);
    _seed(other);
    final session = await _select(tester, 0);
    _seed(session);
    await _settle(tester);
    await tester.tap(find.text('回退本轮'));
    await _settle(tester);
    _seed(other, running: true);
    await tester.pump();
    _seed(other);
    await _settle(tester);
    await tester.tap(find.text('确认回退'));
    await _settle(tester);
    expect(sent.whereType<DesktopCommandUndo>(), isEmpty);
    expect(find.textContaining('未执行回退'), findsOneWidget);
  });

  testWidgets('会话状态筛选互斥，草稿和流式阅读位置独立保留', (tester) async {
    await _mount(tester, []);
    Finder filter(String id) => find.byKey(ValueKey('filter-$id'));
    expect(filter('all'), findsNothing);
    final first = await _select(tester, 0);
    _seed(first, running: true, tail: '继续分析\n' * 52);
    await _settle(tester);
    _composer(tester).controller.value = const TextEditingValue(
      text: '草稿一',
      selection: TextSelection(baseOffset: 0, extentOffset: 2),
    );
    _position(tester).jumpTo(130);
    await _settle(tester);
    final second = await _select(tester, 1);
    _seed(second, running: true, count: 0);
    _request(second);
    _composer(tester).controller.text = '草稿二';
    await _settle(tester);
    await tester.tap(filter('pending'));
    await _settle(tester);
    expect(_row(1), findsOneWidget);
    expect(_row(0), findsNothing);
    await tester.tap(filter('running'));
    await _settle(tester);
    expect(_row(0), findsOneWidget);
    expect(_row(1), findsNothing);
    await _select(tester, 0);
    expect(_composer(tester).controller.text, '草稿一');
    expect(_composer(tester).controller.selection.extentOffset, 2);
    expect(_position(tester).pixels, closeTo(130, 1));
    _emit(first, 1, const PayloadTextDelta(text: '继续输出'));
    await _settle(tester);
    expect(_position(tester).pixels, closeTo(130, 1));
    await tester.tap(find.text('回到最新'));
    await _settle(tester);
    expect(_position(tester).extentAfter, 0);
    await tester.tap(filter('all'));
    await _settle(tester);
    await _select(tester, 1);
    expect(_composer(tester).controller.text, '草稿二');
  });

  testWidgets('滚轮打断平滑回底后保持阅读点，再次回底才恢复流式跟随', (tester) async {
    await _mount(tester, []);
    final session = await _select(tester, 0);
    _seed(session, running: true);
    _emit(session, 1, PayloadTextDelta(text: '流式输出\n' * 64));
    await _settle(tester);
    final position = _position(tester);
    expect(position.extentAfter, 0);
    expect(position.maxScrollExtent, greaterThan(600));
    expect(position.pixels, closeTo(position.maxScrollExtent, 0.1));
    final bottom = position.pixels;
    position.pointerScroll(-600);
    await _settle(tester);
    final start = position.pixels;
    expect(start, closeTo(bottom - 600, 0.1));
    await tester.tap(find.text('回到最新'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 8));
    expect(position.pixels, greaterThan(start));
    expect(position.extentAfter, greaterThan(0));
    position.pointerScroll(-500);
    await tester.pump();
    final heldAt = position.pixels;
    _emit(session, 2, PayloadTextDelta(text: '新消息\n' * 16));
    await _settle(tester);
    expect(position.pixels, closeTo(heldAt, 0.1));
    expect(position.extentAfter, greaterThan(0));
    expect(find.text('回到最新'), findsOneWidget);
    await tester.tap(find.text('回到最新'));
    await _settle(tester);
    final before = position.pixels;
    _emit(session, 3, PayloadTextDelta(text: '继续输出\n' * 6));
    await _settle(tester);
    expect(position.pixels, greaterThan(before));
    expect(position.extentAfter, 0);
    expect(find.text('回到最新'), findsNothing);
  });

  for (final allow in [true, false]) {
    testWidgets('文本编辑和搜索优先，审批键只提交一次 allow=$allow', (tester) async {
      final commands = <DesktopCommand>[];
      await _mount(tester, commands);
      final session = await _select(tester, 1);
      _seed(session, running: true, count: 0);
      _request(session);
      await _settle(tester);
      expect(find.text('Esc'), findsWidgets);
      expect(find.text('Enter'), findsWidgets);
      final key = allow ? LogicalKeyboardKey.enter : LogicalKeyboardKey.escape;
      final composer = _composer(tester);
      composer.controller.text = '正在编辑';
      await tester.sendKeyEvent(key);
      await tester.pump();
      composer.controller.clear();
      final sidebar = tester.widget<FlintSidebar>(find.byType(FlintSidebar));
      sidebar.searchFocus.requestFocus();
      await tester.pump();
      await tester.sendKeyEvent(key);
      await tester.pump();
      final controls = commands.whereType<DesktopCommandControl>();
      expect(controls, isEmpty);
      composer.focusNode.requestFocus();
      await tester.pump();
      await tester.sendKeyEvent(key);
      await tester.sendKeyEvent(key);
      await tester.pump();
      expect((controls.single.command as BackendControlReply).approved, allow);
    });
  }

  testWidgets('文件摘要可展开并定位差异，回退需确认且拒绝过期版本', (tester) async {
    final commands = <DesktopCommand>[];
    await _mount(tester, commands);
    final session = await _select(tester, 0);
    _seed(session);
    await _settle(tester);
    expect(find.text('docs/network.md'), findsNothing);
    expect(find.byType(LineDeltaLabel), findsNWidgets(3));
    expect(find.byKey(const ValueKey('session-delta')), findsOneWidget);
    await tester.tap(find.text('展开其余 1 个文件'));
    await _settle(tester);
    expect(find.text('docs/network.md'), findsOneWidget);
    await tester.tap(find.text(_files.first.path));
    await _settle(tester);
    final inspector = tester.widget<FlintInspector>(
      find.byType(FlintInspector),
    );
    expect(inspector.tab, 1);
    expect(inspector.focusChangePath, _files.first.path);
    for (final action in ['取消', '过期', '确认']) {
      await tester.tap(find.text('回退本轮'));
      await _settle(tester);
      expect(find.textContaining('回退第 1 轮的 5 个文件'), findsOneWidget);
      expect(commands.whereType<DesktopCommandUndo>(), isEmpty);
      if (action == '过期') {
        _seed(session);
        await tester.pump();
      }
      await tester.tap(find.text(action == '取消' ? '取消' : '确认回退'));
      await _settle(tester);
    }
    expect(commands.whereType<DesktopCommandUndo>().single.turnId, 'edit');
  });

  testWidgets('启动台审查在当前工作区创建会话并发出只读提示', (tester) async {
    final commands = <DesktopCommand>[];
    await _mount(tester, commands);
    await tester.tap(find.text('审查未提交改动'));
    await _settle(tester);
    expect(commands.whereType<DesktopCommandCreate>().single.workspaceId, 1);
    final sent = commands.whereType<DesktopCommandSend>().single;
    expect(sent.sessionId, 'created');
    expect(sent.prompt, contains('未提交'));
    expect(sent.prompt, contains('不修改文件'));
  });

  testWidgets('启动台打开历史搜索、工作树面板，并切入新建的隔离会话', (tester) async {
    final commands = <DesktopCommand>[];
    await _mount(tester, commands);
    await tester.tap(find.text('搜索历史会话'));
    await _settle(tester);
    expect(find.byType(FlintSessionSearchDialog), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await _settle(tester);
    await tester.tap(find.text('查看工作树状态'));
    await _settle(tester);
    expect(
      tester.widget<FlintInspector>(find.byType(FlintInspector)).tab,
      worktreeTab,
    );
    await tester.tap(find.text('新建隔离工作树任务'));
    await _settle(tester);
    expect(
      commands
          .whereType<DesktopCommandCreateWorktreeSession>()
          .single
          .workspaceId,
      1,
    );
    expect(_composer(tester).session!.feed.cursor.sessionId, 'created');
    expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
  });

  testWidgets('长消息换行，悬停到外侧操作栏时气泡保持原位', (tester) async {
    await _mount(tester, []);
    final prompt = '核对网络重试次数与并发上限，保留所有检查的结果。' * 5;
    _streamRetry(await _select(tester, 0), prompt: prompt);
    await _settle(tester);
    final bubble = find.byKey(const ValueKey('user-bubble-1'));
    final before = tester.getRect(bubble);
    expect(before.width, lessThanOrEqualTo(620));
    expect(tester.getSize(find.text(prompt)).height, greaterThan(40));
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer();
    addTearDown(mouse.removePointer);
    await mouse.moveTo(before.center);
    await _settle(tester);
    final fork = find.byKey(const ValueKey('fork-turn-1'));
    expect(tester.getRect(fork).right, lessThan(before.left));
    await mouse.moveTo(tester.getCenter(fork));
    await _settle(tester);
    expect(fork.hitTestable(), findsOneWidget);
    expect(tester.getRect(bubble), before);
  });

  testWidgets('排队上限为 8 条，保留第 9 条草稿，取消后可继续排队', (tester) async {
    final commands = <DesktopCommand>[];
    await _mount(tester, commands);
    _streamRetry(await _select(tester, 0));
    await _settle(tester);
    final field = find.descendant(
      of: find.byType(FlintComposer),
      matching: find.byType(TextField),
    );
    for (var n = 1; n <= 9; n++) {
      await tester.enterText(field, '补充要求 $n');
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await _settle(tester);
    }
    final queued = commands.whereType<DesktopCommandQueueFollowUp>();
    expect(queued, hasLength(8));
    expect(find.text('队列已满'), findsOneWidget);
    expect(find.byTooltip('加入队列 (Enter)'), findsNothing);
    expect(_composer(tester).controller.text, '补充要求 9');
    expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
    await tester.tap(find.byTooltip('取消第 1 条排队消息'));
    await _settle(tester);
    await tester.tap(find.byTooltip('加入队列 (Enter)'));
    await _settle(tester);
    expect(queued, hasLength(9));
    expect(queued.last.prompt, '补充要求 9');
    expect(_composer(tester).controller.text, isEmpty);
    expect(commands.whereType<DesktopCommandSend>(), isEmpty);
  });

  for (final tone in Brightness.values) {
    testWidgets('Studio 工作台聚焦、排队、撤销与按轮分叉 ${tone.name}', (tester) async {
      final commands = <DesktopCommand>[];
      await _mount(tester, commands, tone: tone);
      final field = find.descendant(
        of: find.byType(FlintComposer),
        matching: find.byType(TextField),
      );
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer();
      addTearDown(mouse.removePointer);
      Future<void> focusComposer() async {
        final target = tester.getCenter(field);
        await mouse.moveTo(target);
        await tester.pump();
        await tester.pump(FlintMotion.hover);
        await mouse.down(target);
        await mouse.up();
        await _settle(tester);
        expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
        expect(_composer(tester).controller.selection.isCollapsed, isTrue);
      }

      void checkSearchCenter() {
        final search = find.widgetWithText(FlintField, '搜索会话');
        final center = tester.getCenter(search).dy;
        for (final item in [
          find.text('搜索会话'),
          find.descendant(of: search, matching: find.byType(EditableText)),
          find.descendant(of: search, matching: find.byType(FlintIcon)),
        ]) {
          expect(tester.getCenter(item).dy, closeTo(center, 1.5));
        }
      }

      final bar = find.byKey(const ValueKey('workspace-top-bar'));
      Finder inBar(Finder target) => find.descendant(of: bar, matching: target);
      expect(tester.getSize(bar).height, 44);
      expect(inBar(find.text('Atlas SDK')), findsOneWidget);
      expect(inBar(find.text('feat/retry-policy')), findsOneWidget);
      expect(inBar(find.text('Ctrl+K')), findsOneWidget);
      expect(find.text('在 Atlas SDK 中开始工作'), findsOneWidget);
      checkSearchCenter();
      expect(find.text('审查未提交改动'), findsOneWidget);
      expect(find.text('新建隔离工作树任务'), findsOneWidget);
      expect(find.text('搜索历史会话'), findsOneWidget);
      expect(find.text('查看工作树状态'), findsOneWidget);
      await focusComposer();
      if (_previewStudio) {
        await _capture(tester, 'studio_launchpad_${tone.name}');
      }

      final current = await _select(tester, 0);
      _streamRetry(current);
      await _settle(tester);
      expect(find.text('在 Atlas SDK 中开始工作'), findsNothing);
      checkSearchCenter();
      final lines = tester.widget<LineDeltaLabel>(
        inBar(find.byType(LineDeltaLabel)),
      );
      expect(lines.delta, (added: 18, removed: 5));
      final stages = find.textContaining('执行步骤 · ');
      expect(stages, findsOneWidget);
      final expanded = tester.getSize(find.byKey(const ValueKey('wf-group-0')));
      await tester.tap(stages);
      await _settle(tester);
      expect(
        tester.getSize(find.byKey(const ValueKey('wf-group-0'))).height,
        lessThan(expanded.height),
      );
      await tester.tap(stages);
      await _settle(tester);

      for (final prompt in ['补一组 50 个客户端同时请求的测试。', '把退避策略和重试上限同步到文档。']) {
        await tester.enterText(field, prompt);
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
        await _settle(tester);
        expect(_composer(tester).controller.text, isEmpty);
      }
      expect(commands.whereType<DesktopCommandQueueFollowUp>(), hasLength(2));
      expect(commands.whereType<DesktopCommandSend>(), isEmpty);
      expect(find.text('排队中 · 2 条'), findsOneWidget);
      await focusComposer();
      final bubble = find.byKey(const ValueKey('user-bubble-1'));
      final fork = find.byKey(const ValueKey('fork-turn-1'));
      expect(tester.getSize(bubble).width, inInclusiveRange(45, 85));
      expect(find.text('继续'), findsOneWidget);
      expect(find.text('回退本轮'), findsOneWidget);
      expect(find.text('审查'), findsOneWidget);
      expect(find.byKey(const ValueKey('fork-turn-2')), findsNothing);
      await mouse.moveTo(tester.getCenter(bubble));
      await tester.pump();
      await tester.pump(FlintMotion.hover);
      await mouse.moveTo(tester.getCenter(fork));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 150));
      expect(fork.hitTestable(), findsOneWidget);
      expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
      if (_previewStudio) await _capture(tester, 'studio_active_${tone.name}');

      await tester.tap(find.byTooltip('取消第 1 条排队消息'));
      await _settle(tester);
      expect(find.text('排队中 · 1 条'), findsOneWidget);
      expect(
        commands.whereType<DesktopCommandCancelQueuedFollowUp>().single.queueId,
        'queued-1',
      );
      await tester.tap(find.text('清空'));
      await _settle(tester);
      expect(find.textContaining('排队中 ·'), findsNothing);
      expect(
        commands.whereType<DesktopCommandClearFollowUpQueue>(),
        hasLength(1),
      );
      await tester.tap(find.byKey(const ValueKey('session-delta')));
      await _settle(tester);
      expect(tester.widget<FlintInspector>(find.byType(FlintInspector)).tab, 1);
      await tester.tap(find.byKey(const ValueKey('inspector-toggle')));
      await _settle(tester);
      await mouse.moveTo(tester.getCenter(bubble));
      await _settle(tester);
      await tester.tap(fork);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 50));
      final command = commands.whereType<DesktopCommandForkSession>().single;
      expect(command.sessionId, 's0');
      expect(command.upToTurnNumber, 1);
      expect(_composer(tester).session!.feed.cursor.sessionId, 'branch');
      expect(find.text('↳ 分叉自第 1 轮'), findsOneWidget);
      await _settle(tester);
      await tester.tap(find.byKey(const ValueKey('top-title')));
      await _settle(tester);
      final title = find.byKey(const ValueKey('top-title-editor'));
      await tester.enterText(title, '新的分支名称');
      await tester.testTextInput.receiveAction(TextInputAction.done);
      await _settle(tester);
      final rename = commands.whereType<DesktopCommandRenameSession>().single;
      expect(rename.sessionId, 'branch');
      expect(rename.title, '新的分支名称');
      expect(title, findsNothing);
    });
  }

  if (_previewStudio || const bool.fromEnvironment('FLINT_PREVIEW')) {
    setUpAll(() async {
      for (final family in {
        FlintText.ui,
        FlintText.mono,
        ...FlintText.fallback,
        ...FlintText.monoFallback,
      }) {
        final file = File('../../TMP/preview_fonts/$family.ttf');
        if (family != FlintText.ui &&
            family != FlintText.mono &&
            !await file.exists()) {
          continue;
        }
        await (FontLoader(
          family,
        )..addFont(file.readAsBytes().then(ByteData.sublistView))).load();
      }
    });
  }
  if (const bool.fromEnvironment('FLINT_PREVIEW')) {
    for (final tone in Brightness.values) {
      testWidgets('1440 × 900 导出预览 ${tone.name}', (tester) async {
        await _mount(tester, [], tone: tone);
        _seed(await _select(tester, 0));
        await _settle(tester);
        await tester.tap(
          _row(0),
          kind: PointerDeviceKind.mouse,
          buttons: kSecondaryMouseButton,
        );
        await _settle(tester);
        await tester.tap(find.text('导出会话'));
        await _settle(tester);
        final preview = find.byKey(const ValueKey('session-export-preview'));
        expect(tester.widget<Text>(preview).data, contains('重试策略'));
        expect(tester.widget<Text>(preview).data, contains('边界测试'));
        await _capture(
          tester,
          'export_dialog_${tone.name}',
          preview: tester.renderObject<RenderParagraph>(preview),
        );
      });

      testWidgets('1440 × 900 桌面预览 ${tone.name}', (tester) async {
        await _mount(tester, [], tone: tone);
        final waiting = await _select(tester, 1);
        _seed(waiting, running: true, count: 0);
        _request(waiting);
        await _settle(tester);
        final other = await _select(tester, 2);
        _seed(other, running: true, count: 2);
        await _settle(tester);
        final current = await _select(tester, 0);
        _seed(current, running: true, tail: '分析请求分布与等待时间。\n' * 36);
        await _settle(tester);
        _position(tester).jumpTo(0);
        await _settle(tester);
        await tester.tap(find.text(_files.first.path));
        await _settle(tester);
        _emit(current, 1, const PayloadTextDelta(text: '正在验证并发行为。'));
        await _settle(tester);
        expect(find.text('回到最新'), findsOneWidget);
        expect(find.text('回退本轮'), findsOneWidget);
        await _capture(tester, 'flagship_command_${tone.name}');
      });
    }
  }
}
