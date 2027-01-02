import 'dart:async';
import 'dart:convert';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/budget_banner.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/config_template.dart';
import 'package:flint/ui/mcp_templates.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/sidebar.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'visual_matchers.dart';

const _worker = ModelRef(providerId: 'local', modelId: 'worker');
const _planner = ModelRef(providerId: 'local', modelId: 'plan');
const _configured = DesktopSettings(
  providers: [
    ProviderConfig(
      id: 'local',
      name: '本地回放',
      enabled: true,
      format: ByokFormat.openAiCompatible,
      baseUrl: 'http://127.0.0.1:8080/v1',
    ),
  ],
  models: [
    ModelConfig(
      providerId: 'local',
      modelId: 'worker',
      displayName: '执行模型',
      enabled: true,
      contextLimit: 100,
      multiplier: '1',
      customPricing: true,
      inputPrice: '2',
      outputPrice: '4',
    ),
    ModelConfig(
      providerId: 'local',
      modelId: 'plan',
      displayName: '规划模型',
      enabled: true,
      contextLimit: 200,
      multiplier: '1',
    ),
  ],
  routing: RoleRouting(
    executor: _worker,
    planner: _planner,
    summarizer: _planner,
  ),
  leftWidth: 248,
  rightWidth: 320,
);

Finder _key(String key) => find.byKey(ValueKey(key));
Finder _inside(Type type, Finder child) =>
    find.descendant(of: find.byType(type), matching: child);
Finder _row(String label) => _inside(FlintSidebar, find.text(label));
final _field = _inside(FlintComposer, find.byType(TextField));
FlintComposer _composer(WidgetTester tester) =>
    tester.widget<FlintComposer>(find.byType(FlintComposer));

Future<void> _tap(WidgetTester tester, Finder target) async {
  await tester.tap(target);
  await tester.pumpAndSettle();
}

// An active turn keeps animating. Advance the widget clock until the specific
// transition happens, without waiting for every animation to settle.
Future<void> _pumpUntil(
  WidgetTester tester,
  String description,
  bool Function() ready,
) async {
  final clock = tester.binding.clock;
  final deadline = clock.fromNowBy(const Duration(seconds: 2));
  await tester.pump();
  while (!ready()) {
    if (!clock.now().isBefore(deadline)) fail('等待超时：$description');
    await tester.pump(const Duration(milliseconds: 20));
  }
}

// No pipe or system clipboard. Events enter the controller owned by the shell,
// so switching conversations keeps the real draft and job lifetimes.
class _Desktop {
  _Desktop({this.settings = _configured});
  DesktopSettings settings;
  String? rejectModelOnce;
  final commands = <DesktopCommand>[];
  final unexpected = <Type>[];
  final status = Completer<DesktopReply>();

  Future<DesktopReply> command(DesktopCommand cmd) async {
    commands.add(cmd);
    switch (cmd) {
      case DesktopCommandCheckUpdate():
        return const DesktopReplyUpdateState(
          phase: UpdatePhase.current,
          currentVersion: '0.1.0',
          downloaded: 0,
          total: 0,
        );
      case DesktopCommandListSessionTags():
        return const DesktopReplySessionTags(tags: []);
      case DesktopCommandSessions():
        return DesktopReplySessions(
          settings: settings,
          sessions: [
            ChatSession(
              sessionId: 'a',
              label: '项目甲',
              after: WireU64('0'),
              model: settings.routing.executor,
            ),
            ChatSession(sessionId: 'b', label: '项目乙', after: WireU64('0')),
          ],
        );
      case DesktopCommandPromptTemplates():
        return const DesktopReplyPromptTemplates(templates: []);
      case DesktopCommandListSkills():
        return const DesktopReplySkills(skills: []);
      case DesktopCommandReadUsage():
        return DesktopReplyUsagePage(
          sessionId: cmd.sessionId,
          records: const [],
        );
      case DesktopCommandGetBudgetSummary():
        return DesktopReplyBudgetSummary(
          sessionId: cmd.sessionId,
          summary: BudgetSummary(
            dailyUsdMicros: WireU64('1000001'),
            sessionUsdMicros: WireU64(cmd.sessionId == 'a' ? '1000001' : '0'),
            dailyHasUnknownCost: true,
            sessionHasUnknownCost: false,
          ),
        );
      case DesktopCommandCompactContext():
        return const DesktopReplyContextCompaction(
          state: CompactionState.running,
        );
      case DesktopCommandCompactionStatus():
        return status.future;
      case DesktopCommandUploadImage():
        return DesktopReplyImageProgress(
          nextOffset: cmd.offset + base64Decode(cmd.dataBase64).length,
        );
      case DesktopCommandMcpServers():
        return const DesktopReplyMcpServers(servers: []);
      case DesktopCommandSaveProvider() ||
          DesktopCommandSaveModel() ||
          DesktopCommandSetRouting():
        if (cmd is DesktopCommandSaveModel &&
            cmd.model.modelId == rejectModelOnce) {
          rejectModelOnce = null;
          throw const BackendErrorRejected(reason: '模型暂时无法保存');
        }
        settings = DesktopSettings(
          providers: [
            ...settings.providers,
            if (cmd is DesktopCommandSaveProvider) cmd.provider,
          ],
          models: [
            ...settings.models,
            if (cmd is DesktopCommandSaveModel) cmd.model,
          ],
          routing: cmd is DesktopCommandSetRouting
              ? cmd.routing
              : settings.routing,
          leftWidth: settings.leftWidth,
          rightWidth: settings.rightWidth,
          budget: settings.budget,
          compression: settings.compression,
        );
        return DesktopReplySettings(settings: settings);
      case DesktopCommandSelectPlanner() ||
          DesktopCommandSelectModel() ||
          DesktopCommandSend() ||
          DesktopCommandSendWithImages():
        return const DesktopReplyAccepted();
      default:
        unexpected.add(cmd.runtimeType);
        throw UnsupportedError(cmd.runtimeType.toString());
    }
  }

  Future<void> open(WidgetTester tester, {bool select = true}) async {
    // The shell can handle a failed command internally. Keep the test strict.
    addTearDown(() => expect(unexpected, isEmpty));
    await tester.binding.setSurfaceSize(const Size(1360, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await tester.pumpWidget(
      MaterialApp(
        theme: buildFlintTheme(Brightness.light),
        home: FlintShell(
          dark: false,
          onToggleTheme: () {},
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
    if (select) await _tap(tester, _row('项目甲'));
  }
}

void _history(SessionController session, AskState state) {
  session.synchronize(
    HistoryPage(
      sessionId: 'a',
      turns: [
        HistoryTurn(
          number: 1,
          taskId: 'task',
          turnId: 'turn',
          userText: '核对项目',
          assistantText: state == AskState.answered ? '已核对' : '',
          askState: state,
          artifacts: const [],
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

// Walk the entire tree, including offstage content and overlay entries.
void _checkTree(WidgetTester tester) {
  final widgets = tester.allWidgets.toList();
  final boxes = widgets.whereType<DecoratedBox>();
  final regions = widgets.whereType<MouseRegion>();
  expect(boxes, isNotEmpty);
  expect(regions, isNotEmpty);
  for (final box in boxes) {
    final shadows = switch (box.decoration) {
      BoxDecoration(:final boxShadow) => boxShadow,
      ShapeDecoration(:final shadows) => shadows,
      _ => null,
    };
    expect(shadows, anyOf(isNull, isEmpty), reason: box.toStringShort());
  }
  for (final region in regions) {
    expect(region.cursor, isDesktopCursor);
  }
  for (final button in widgets.whereType<ButtonStyleButton>()) {
    final states = button.enabled ? <WidgetState>{} : {WidgetState.disabled};
    final cursor = button.style?.mouseCursor?.resolve(states);
    if (cursor != null) {
      expect(
        cursor,
        button.enabled ? SystemMouseCursors.click : SystemMouseCursors.basic,
      );
    }
  }
}

Future<void> _hoverLock(
  WidgetTester tester,
  TestGesture mouse,
  Finder root,
  String action,
) async {
  final button = tester.widget<TextButton>(
    find.descendant(of: root, matching: find.byType(TextButton)),
  );
  expect(button.onPressed, isNull);
  const states = {WidgetState.disabled};
  expect(button.style!.mouseCursor!.resolve(states), SystemMouseCursors.basic);
  final color = button.style!.foregroundColor!.resolve(states)!;
  expect(color.a, inExclusiveRange(0, 1));
  expect(
    color,
    FlintPalette.of(tester.element(root)).muted.withValues(alpha: 0.78),
  );
  final hint = '本轮正在执行，停止或等待本轮完成后可$action';
  final tooltip = tester.widget<Tooltip>(
    find.descendant(of: root, matching: find.byType(Tooltip)),
  );
  expect(tooltip.message, hint);
  expect(tooltip.waitDuration, Duration.zero);
  final visible = find.text(hint, findRichText: true);
  expect(visible, findsNothing);
  await mouse.moveTo(tester.getCenter(root));
  await _pumpUntil(tester, hint, () => visible.evaluate().isNotEmpty);
  expect(visible, findsOneWidget);
  _checkTree(tester);
  await mouse.moveTo(Offset.zero);
  await _pumpUntil(tester, '关闭悬浮提示', () => visible.evaluate().isEmpty);
}

void main() {
  final platforms = TargetPlatformVariant.desktop();
  testWidgets('连续切回编排和单独模型，生成时冻结旧菜单并解释原因，完成后解锁', (tester) async {
    final desktop = _Desktop();
    await desktop.open(tester);
    final menu = _key('composer-model');
    final badge = _key('orchestrator-executor-badge');
    final session = _composer(tester).session!;
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: Offset.zero);
    addTearDown(mouse.removePointer);

    Future<void> choose(String label) async {
      await _tap(tester, menu);
      expect(find.text('单独模型'), findsOneWidget);
      _checkTree(tester);
      await _tap(tester, find.text(label));
    }

    for (var cycle = 0; cycle < 2; cycle++) {
      await choose('双模型编排');
      expect(_composer(tester).orchestrating, isTrue);
      expect(find.text('编排 · 规划模型'), findsOneWidget);
      expect(badge, findsOneWidget);
      await choose('本地回放 · 执行模型');
      expect(_composer(tester).orchestrating, isFalse);
      expect(_composer(tester).selectedModel!.modelId, 'worker');
      expect(badge, findsNothing);
    }
    await choose('双模型编排');
    final before = _composer(tester);
    await _tap(tester, menu);
    _history(session, AskState.streaming);
    await _pumpUntil(
      tester,
      '关闭模型菜单',
      () => find.text('单独模型').evaluate().isEmpty,
    );
    expect(find.text('单独模型'), findsNothing);
    expect(find.byTooltip('停止任务'), findsOneWidget);
    await _hoverLock(tester, mouse, menu, '切换模型');
    await _hoverLock(tester, mouse, badge, '调整模型路由');
    await tester.tap(menu);
    before.onSelectModel(_planner);
    before.onToggleOrchestration(false);
    await tester.pump();
    await tester.pump(FlintMotion.menuOpen);
    expect(find.text('单独模型'), findsNothing);
    expect(_composer(tester).orchestrating, isTrue);

    final changes = desktop.commands.where(
      (cmd) =>
          cmd is DesktopCommandSelectPlanner ||
          cmd is DesktopCommandSelectModel,
    );
    const enable = DesktopCommandSelectPlanner(sessionId: 'a', enabled: true);
    const disable = DesktopCommandSelectPlanner(sessionId: 'a', enabled: false);
    const select = DesktopCommandSelectModel(sessionId: 'a', model: _worker);
    const prior = [enable, select, disable, enable, select, disable, enable];
    expect(
      changes.map((cmd) => cmd.toJson()),
      prior.map((cmd) => cmd.toJson()),
    );

    _emit(
      session,
      1,
      const PayloadTaskStateChanged(state: TaskState.completed),
    );
    await tester.pumpAndSettle();
    await choose('本地回放 · 规划模型');
    expect(_composer(tester).selectedModel!.modelId, 'plan');
    expect(_composer(tester).orchestrating, isFalse);
    const plan = DesktopCommandSelectModel(
      sessionId: 'a',
      model: ModelRef(
        providerId: 'local',
        modelId: 'plan',
        reasoningEffort: ReasoningEffort.medium,
      ),
    );
    expect(
      changes.map((cmd) => cmd.toJson()),
      [...prior, plan, disable].map((cmd) => cmd.toJson()),
    );
    _checkTree(tester);
  }, variant: platforms);

  for (final entry in ['立即压缩', '/compact']) {
    testWidgets('上下文已满后执行 $entry，后台完成只更新所属会话的内联提示', (tester) async {
      final desktop = _Desktop();
      await desktop.open(tester);
      final session = _composer(tester).session!;
      _history(session, AskState.answered);
      Future<void> usage(int seq, int used) async {
        _emit(
          session,
          seq,
          PayloadUsageUpdated(
            usage: Usage(
              requestId: 'meter',
              provider: 'local',
              model: 'worker',
              role: ModelRole.executor,
              confidence: Confidence.reported,
              contextUsed: used,
              contextLimit: 100,
            ),
          ),
        );
        await tester.pumpAndSettle();
      }

      final banner = find.byType(FlintBudgetBanner);
      final running = _inside(FlintTranscript, find.text('正在压缩上下文…'));
      final done = _inside(FlintTranscript, find.text('已压缩上下文，保留历史原文'));
      await usage(1, 79);
      expect(banner, findsNothing);
      await usage(2, 80);
      expect(tester.getSize(banner).height, 0);
      await usage(3, 100);
      expect(find.textContaining('上下文已用 100%'), findsOneWidget);
      expect(find.text('立即压缩'), findsOneWidget);
      final slash = entry == '/compact';
      await tester.enterText(_field, slash ? entry : '甲的草稿');
      await tester.pumpAndSettle();
      // Opening slash completion consults the user catalog once. This chat
      // has no workspace and the banner action needs no catalog lookup.
      expect(
        desktop.commands.whereType<DesktopCommandListSkills>().map(
          (command) => command.workspaceId,
        ),
        slash ? [null] : isEmpty,
      );
      if (slash) {
        expect(_key('slash-compact'), findsOneWidget);
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      } else {
        await tester.tap(_inside(FlintBudgetBanner, find.text(entry)));
      }
      await _pumpUntil(tester, '显示压缩进度', () => running.evaluate().isNotEmpty);
      expect(_composer(tester).controller.text, slash ? '' : '甲的草稿');
      expect(running, findsOneWidget);
      expect(session.compacting, isTrue);
      expect(
        tester.widget<FlintPopoverMenu>(_key('composer-model')).onSelected,
        isNull,
      );
      _checkTree(tester);

      await tester.enterText(_field, '甲的下一轮');
      await tester.pump();
      expect(
        tester.widget<FlintButton>(_key('composer-send')).onPressed,
        isNull,
      );
      await tester.tap(_row('项目乙'));
      await _pumpUntil(
        tester,
        '切至项目乙',
        () => _composer(tester).session?.feed.cursor.sessionId == 'b',
      );
      final other = _composer(tester).session!;
      expect(other, isNot(same(session)));
      expect(running, findsNothing);
      expect(banner, findsNothing);
      expect(_composer(tester).controller.text, isEmpty);
      await tester.enterText(_field, '乙的草稿');
      final polls = desktop.commands
          .whereType<DesktopCommandCompactionStatus>();
      await _pumpUntil(tester, '后台压缩状态查询', () => polls.isNotEmpty);
      expect(polls.single.sessionId, 'a');
      expect(session.compacting, isTrue);
      desktop.status.complete(
        const DesktopReplyContextCompaction(state: CompactionState.completed),
      );
      await tester.pumpAndSettle();
      expect(polls, hasLength(1));
      expect(
        session.compactionFeedback.value?.state,
        CompactionState.completed,
      );
      expect(other.compactionFeedback.value, isNull);
      expect(done, findsNothing);
      expect(_composer(tester).controller.text, '乙的草稿');
      await _tap(tester, _row('项目甲'));
      expect(_composer(tester).session, same(session));
      expect(_composer(tester).controller.text, '甲的下一轮');
      expect(done, findsOneWidget);
      expect(running, findsNothing);
      expect(banner, findsNothing);
      expect(
        tester.widget<FlintButton>(_key('composer-send')).onPressed,
        isNotNull,
      );
      expect(
        desktop.commands
            .whereType<DesktopCommandCompactContext>()
            .single
            .sessionId,
        'a',
      );
      expect(desktop.commands.whereType<DesktopCommandSend>(), isEmpty);
      expect(
        desktop.commands.whereType<DesktopCommandSendWithImages>(),
        isEmpty,
      );
      _checkTree(tester);
    }, variant: platforms);
  }

  testWidgets('预算超额时取消保留选区、引用和图片，确认后才上传并发送一次', (tester) async {
    final desktop = _Desktop(
      settings: DesktopSettings(
        budget: BudgetConfig(sessionBudgetUsdMicros: WireU64('1000000')),
        providers: _configured.providers,
        models: _configured.models,
        routing: _configured.routing,
        leftWidth: _configured.leftWidth,
        rightWidth: _configured.rightWidth,
      ),
    );
    // Transparent 1x1 PNG supplied entirely in memory.
    final png = base64Decode(
      'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJ'
      'AAAACklEQVR4nGMAAQAABQABDQottAAAAABJRU5ErkJggg==',
    );
    const channel = MethodChannel('flint/window');
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(
      channel,
      (call) async => call.method == 'readClipboardImage'
          ? {'bytes': png, 'mime': 'image/png'}
          : null,
    );
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    await desktop.open(tester);
    _history(_composer(tester).session!, AskState.answered);
    await tester.pumpAndSettle();
    tester
        .widget<FlintTranscript>(find.byType(FlintTranscript))
        .onQuoteSelection!('核对原文');
    await tester.pumpAndSettle();
    await tester.tap(_field);
    const draft = TextEditingValue(
      text: '  核对截图🚀\n请回复  ',
      selection: TextSelection(baseOffset: 8, extentOffset: 2),
    );
    _composer(tester).controller.value = draft;
    await tester.pump();
    final modifier =
        Theme.of(tester.element(_field)).platform == TargetPlatform.macOS
        ? LogicalKeyboardKey.metaLeft
        : LogicalKeyboardKey.controlLeft;
    await tester.sendKeyDownEvent(modifier);
    try {
      await tester.sendKeyEvent(LogicalKeyboardKey.keyV);
    } finally {
      await tester.sendKeyUpEvent(modifier);
    }
    await tester.pumpAndSettle();
    final image = _composer(tester).attachedImages.single;
    expect(image.bytes, png);
    expect(_composer(tester).controller.value, draft);
    final sends = desktop.commands.whereType<DesktopCommandSendWithImages>();
    final uploads = desktop.commands.whereType<DesktopCommandUploadImage>();
    final dialog = find.byType(FlintNextTurnBudgetDialog);
    for (final choice in ['取消', '继续发送']) {
      final before = desktop.commands.length;
      await _tap(tester, _key('composer-send'));
      expect(dialog, findsOneWidget);
      expect(
        _inside(FlintNextTurnBudgetDialog, find.text('本次会话费用已超过上限')),
        findsOneWidget,
      );
      expect(
        desktop.commands
            .skip(before)
            .whereType<DesktopCommandGetBudgetSummary>()
            .single
            .sessionId,
        'a',
      );
      expect(uploads, isEmpty);
      expect(sends, isEmpty);
      _checkTree(tester);
      await _tap(tester, _inside(FlintNextTurnBudgetDialog, find.text(choice)));
      expect(dialog, findsNothing);
      if (choice == '取消') {
        final composer = _composer(tester);
        expect(composer.controller.value, draft);
        expect(composer.attachedQuotes.single.text, '核对原文');
        expect(composer.attachedImages.single.id, image.id);
        expect(composer.attachedImages.single.bytes, png);
        expect(uploads, isEmpty);
        expect(sends, isEmpty);
      }
    }
    expect(desktop.commands.whereType<DesktopCommandSend>(), isEmpty);
    final upload = uploads.single;
    final send = sends.single;
    expect(
      desktop.commands.indexOf(upload),
      lessThan(desktop.commands.indexOf(send)),
    );
    expect(upload.imageId, image.id);
    expect(upload.sessionId, 'a');
    expect(upload.turnId, send.turnId);
    expect(upload.mimeType, 'image/png');
    expect(upload.offset, 0);
    expect(upload.totalBytes, png.length);
    expect(base64Decode(upload.dataBase64), png);
    expect(send.sessionId, 'a');
    expect(send.imageIds, [image.id]);
    expect(send.prompt, '[引用]\n核对原文\n\n核对截图🚀\n请回复');
    expect(send.role, ModelRole.executor);
    expect(_composer(tester).controller.text, isEmpty);
    expect(_composer(tester).attachedImages, isEmpty);
    expect(_composer(tester).attachedQuotes, isEmpty);
  }, variant: platforms);

  testWidgets('MCP 草稿不自动登记，缺失厂商补填后续接模板并刷新会话模型菜单', (tester) async {
    final desktop = _Desktop(
      settings: const DesktopSettings(
        providers: [],
        models: [],
        routing: RoleRouting(),
        leftWidth: 248,
        rightWidth: 320,
      ),
    );
    await desktop.open(tester, select: false);
    Future<void> tap(String text) => _tap(tester, find.text(text));
    await tap('设置');
    await tap('技能与 MCP');
    await tap('MCP 服务');
    final preset = kFlintMcpTemplates.firstWhere((t) => t.useSse);
    await tap('预设模板');
    await tap(preset.category);
    await tap('填充到表单');
    expect(find.text(preset.id), findsOneWidget);
    expect(find.text(preset.endpoint), findsOneWidget);
    expect(find.text('发起审批登记'), findsOneWidget);
    expect(desktop.commands.whereType<DesktopCommandRegisterMcp>(), isEmpty);
    await tap('模型与厂商');
    await tap('导入 / 导出模板');
    await tap('导入模板');
    final template = FlintConfigTemplate.exportJson(_configured);
    await tester.enterText(
      find.descendant(
        of: _key('template-json'),
        matching: find.byType(TextField),
      ),
      template,
    );
    await tester.pumpAndSettle();
    expect(find.textContaining('新增厂商 · 本地回放'), findsOneWidget);
    final writes = desktop.commands.where(
      (cmd) =>
          cmd is DesktopCommandSaveProvider ||
          cmd is DesktopCommandSaveModel ||
          cmd is DesktopCommandSetRouting,
    );
    await tap('去补填密钥');
    expect(find.byType(FlintConfigTemplateDialog), findsNothing);
    expect(find.text(_configured.providers.single.name), findsOneWidget);
    expect(find.text(_configured.providers.single.baseUrl), findsOneWidget);
    final input = find.byWidgetPredicate(
      (w) => w is TextField && w.obscureText,
    );
    final field = tester.widget<TextField>(input);
    expect(field.controller!.text, isEmpty);
    expect(field.focusNode!.hasFocus, isTrue);
    await tap('保存厂商');
    expect(find.text('请先填写厂商密钥，再继续导入模板'), findsOneWidget);
    expect(writes, isEmpty);
    final value = UniqueKey().hashCode.toRadixString(36);
    await tester.enterText(input, value);
    await tap('保存厂商');
    final save = writes.single as DesktopCommandSaveProvider;
    expect(save.credential == value, isTrue);
    expect(field.controller!.text, isEmpty);
    expect(save.provider.id, isNot(_worker.providerId));
    // Fail after the first model was saved. Re-previewing against the updated
    // catalog must skip that model and defer routing until both are present.
    desktop.rejectModelOnce = _planner.modelId;
    const resume = '模板已就绪，点击继续导入模型与路由';
    await tap(resume);
    expect(find.text('模型暂时无法保存'), findsOneWidget);
    expect(desktop.settings.models.single.modelId, _worker.modelId);
    expect(writes.whereType<DesktopCommandSetRouting>(), isEmpty);
    expect(find.text('已导入配置模板'), findsNothing);
    await tap(resume);
    expect(find.text('已导入配置模板'), findsOneWidget);
    expect(find.text(resume), findsNothing);
    expect(writes.map((cmd) => cmd.runtimeType), [
      DesktopCommandSaveProvider,
      DesktopCommandSaveModel,
      DesktopCommandSaveModel,
      DesktopCommandSaveModel,
      DesktopCommandSetRouting,
    ]);
    expect(
      writes.whereType<DesktopCommandSaveModel>().map(
        (cmd) => cmd.model.modelId,
      ),
      ['worker', 'plan', 'plan'],
    );
    final imported = desktop.settings;
    expect(
      imported.models.map((m) => m.providerId),
      everyElement(save.provider.id),
    );
    expect(imported.routing.executor!.providerId, save.provider.id);
    expect(imported.routing.planner!.providerId, save.provider.id);
    expect(imported.routing.summarizer!.providerId, save.provider.id);
    expect(FlintConfigTemplate.exportJson(imported), template);
    await tap('返回应用');
    await _tap(tester, _key('composer-model'));
    expect(find.text('本地回放 · 执行模型'), findsOneWidget);
    expect(find.text('本地回放 · 规划模型'), findsOneWidget);
    expect(desktop.commands.whereType<DesktopCommandRegisterMcp>(), isEmpty);
    expect(desktop.commands.whereType<DesktopCommandResolveMcp>(), isEmpty);
  }, variant: platforms);
}
