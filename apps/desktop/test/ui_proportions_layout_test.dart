import 'dart:async';

import 'package:flint/budget_monitor.dart';
import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/ui/budget_banner.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/git_panel.dart';
import 'package:flint/ui/inspector.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/prompt_snippets.dart';
import 'package:flint/ui/session_export.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flint/usage_summary.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'visual_matchers.dart';

class _TestStore extends PromptSnippetStore {
  @override
  Future<PromptSnippets> load() async => PromptSnippets.defaults;
}

const _modelName = '本地工作区的超长模型名称 long-model-name-for-layout-2027';
const _branch = 'feature/very-long-branch-name-for-layout-coverage';
const _model = ModelRef(providerId: 'local', modelId: 'model');
const _settings = DesktopSettings(
  providers: [
    ProviderConfig(
      id: 'local',
      name: '本地模型厂商 local-provider-with-a-long-display-name',
      enabled: true,
      format: ByokFormat.openAiCompatible,
      baseUrl: '',
    ),
  ],
  models: [
    ModelConfig(
      providerId: 'local',
      modelId: 'model',
      displayName: _modelName,
      enabled: true,
      supportsReasoning: true,
      contextLimit: 64000,
      multiplier: '1',
    ),
  ],
  routing: RoleRouting(executor: _model, planner: _model),
  leftWidth: 268,
  rightWidth: 380,
);

Future<DesktopReply> _command(DesktopCommand command) async =>
    switch (command) {
      DesktopCommandSessions() => DesktopReplySessions(
        settings: _settings,
        workspaces: const [
          Workspace(workspaceId: 1, name: '布局示例项目', rootPath: 'project'),
        ],
        sessions: [
          ChatSession(
            sessionId: 'a',
            label: '示例会话',
            workspaceId: 1,
            after: WireU64('0'),
            model: _model,
            planner: true,
          ),
        ],
      ),
      DesktopCommandGitBranches() => const DesktopReplyGitBranches(
        branches: [
          GitBranch(
            name: _branch,
            current: true,
            remote: false,
            ahead: 1,
            behind: 2,
          ),
        ],
      ),
      DesktopCommandGitRemotes() => const DesktopReplyGitRemotes(
        remotes: [GitRemote(name: 'origin', url: 'local')],
      ),
      DesktopCommandChanges() => const DesktopReplyChanges(files: []),
      DesktopCommandGetStopHook() => const DesktopReplyStopHook(
        verifierRegistered: false,
      ),
      DesktopCommandDetectStopHookPresets() =>
        const DesktopReplyStopHookPresets(
          presets: [
            StopHookPresetInfo(
              id: 'rust-test',
              stack: 'rust',
              labelZh: 'Rust 测试',
              labelEn: 'Rust tests',
              descriptionZh: '运行测试',
              descriptionEn: 'Run tests',
              program: 'cargo',
              args: ['test'],
              timeoutSecs: 300,
              relativeWorkdir: '.',
            ),
          ],
        ),
      DesktopCommandGetPriceCatalog() => const DesktopReplyPriceCatalog(
        entries: [
          PriceCatalogEntry(
            provider: 'local',
            modelId: 'model',
            inputPrice: '0.1',
            catalogVersion: 'text-usd-2027-01',
          ),
        ],
      ),
      DesktopCommandMcpServers() => const DesktopReplyMcpServers(servers: []),
      DesktopCommandReadTerminal() => DesktopReplyTerminalPage(
        text: '',
        next: command.after,
        dropped: WireU64('0'),
        more: false,
      ),
      DesktopCommandGetBudgetSummary() => DesktopReplyBudgetSummary(
        summary: BudgetSummary(
          dailyUsdMicros: WireU64('123456'),
          sessionUsdMicros: WireU64('0'),
          dailyHasUnknownCost: false,
          sessionHasUnknownCost: false,
        ),
      ),
      _ => const DesktopReplyAccepted(),
    };

Finder _key(String key) => find.byKey(ValueKey(key));
Finder _button(String text) => find.widgetWithText(FlintButton, text);
Finder _inside(Type parent, Finder target) =>
    find.descendant(of: find.byType(parent), matching: target);

Future<void> _tap(WidgetTester tester, Finder target) async {
  await tester.tap(target);
  await tester.pumpAndSettle();
  expect(tester.takeException(), isNull);
}

Future<void> _mount(
  WidgetTester tester,
  Size size,
  Brightness brightness,
) async {
  await tester.binding.setSurfaceSize(size);
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(brightness),
      home: FlintShell(
        dark: brightness == Brightness.dark,
        onToggleTheme: () {},
        command: _command,
        snippetStore: _TestStore(),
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
  expect(tester.takeException(), isNull);
}

// Inspect the Material hit target. A parent can stretch an otherwise
// correctly configured button or shrink it through visual density.
void _checkSurfaces(WidgetTester tester) {
  expect(tester.takeException(), isNull);
  for (final element in find.byType(TextButton).evaluate()) {
    final box = element.renderObject! as RenderBox;
    final style = (element.widget as TextButton).style;
    expect(
      style?.mouseCursor?.resolve({WidgetState.disabled}),
      anyOf(isNull, SystemMouseCursors.basic, SystemMouseCursors.click),
    );
    expect(
      box.size.height,
      greaterThanOrEqualTo(28),
      reason: element.toString(),
    );
    final button = element.findAncestorWidgetOfExactType<FlintButton>();
    if (button == null) continue;
    final size = box.size;
    final name = button.label ?? button.tooltip ?? button.icon.toString();
    expect(size.height, anyOf(28.0, 32.0, 36.0, 38.0), reason: name);
    if (button.label == null) {
      expect(size.width, size.height, reason: '$name ${button.key}');
      if (button.key != const ValueKey('composer-send')) {
        expect(size.height, anyOf(28.0, 32.0), reason: name);
      }
    } else {
      if (size.height >= 36) {
        expect(size.width, inInclusiveRange(72, 320), reason: name);
      }
      expect(size.width / size.height, lessThanOrEqualTo(9), reason: name);
      if (button.expand) {
        expect(size.height, button.primary ? 38 : 36, reason: name);
        expect(size.width, lessThanOrEqualTo(320), reason: name);
      }
    }
  }
  for (final box in tester.widgetList<DecoratedBox>(
    find.byType(DecoratedBox),
  )) {
    final decoration = box.decoration;
    if (decoration is BoxDecoration) {
      if (decoration.border case final Border border) {
        for (final side in [
          border.top,
          border.right,
          border.bottom,
          border.left,
        ]) {
          expect(side.color.r, side.color.g);
          expect(side.color.g, side.color.b);
        }
      }
      expect(decoration.boxShadow, anyOf(isNull, isEmpty));
      expect(decoration.gradient, isNull);
      if (decoration.color case final color?) {
        expect(color, isFlintSurface);
      }
    } else if (decoration is ShapeDecoration) {
      expect(decoration.shadows, anyOf(isNull, isEmpty));
      expect(decoration.gradient, isNull);
    }
  }
  for (final material in tester.widgetList<Material>(find.byType(Material))) {
    expect(material.elevation, 0);
  }
  for (final region in tester.widgetList<MouseRegion>(
    find.byType(MouseRegion),
  )) {
    expect(region.cursor, isDesktopCursor);
  }
}

void _checkRow(
  WidgetTester tester,
  List<Finder> targets, {
  double height = 32,
  double gap = 6,
}) {
  Rect? previous;
  for (final target in targets) {
    final rect = tester.getRect(target);
    expect(rect.height, height, reason: target.toString());
    if (previous != null) {
      expect(rect.center.dy, closeTo(previous.center.dy, 0.5));
      expect(rect.left - previous.right, closeTo(gap, 0.5));
    }
    previous = rect;
  }
}

void main() {
  testWidgets(
    'Session switches and transient panels hand focus back to the editor',
    (tester) async {
      await _mount(tester, const Size(1440, 900), Brightness.light);
      final editor = _inside(FlintComposer, find.byType(TextField));
      final input = tester.widget<TextField>(editor);
      final node = input.focusNode!;
      await tester.enterText(editor, '保留草稿');
      await _tap(tester, find.text('示例会话'));
      expect(node.hasPrimaryFocus, isTrue);
      expect(input.controller!.text, isEmpty);
      for (final trigger in [
        _key('composer-model'),
        find.byTooltip('本轮用量与费用'),
        _key('global-search-toggle'),
        _key('top-shortcuts-toggle'),
      ]) {
        await _tap(tester, trigger);
        expect(node.hasFocus, isFalse);
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(node.hasPrimaryFocus, isTrue, reason: trigger.toString());
      }
      await _tap(tester, find.text('新建会话'));
      expect(node.hasPrimaryFocus, isTrue);
      expect(input.controller!.text, '保留草稿');
    },
  );

  testWidgets(
    'Prompt, response and composer align and retry preserves unsent work',
    (tester) async {
      await _mount(tester, const Size(1440, 900), Brightness.dark);
      await _tap(tester, find.text('示例会话'));
      FlintComposer composer() =>
          tester.widget<FlintComposer>(find.byType(FlintComposer));
      const prompt = '修改入口';
      composer().session!.synchronize(
        const HistoryPage(
          sessionId: 'a',
          turns: [
            HistoryTurn(
              number: 1,
              userText: prompt,
              assistantText: '已完成',
              askState: AskState.answered,
              artifacts: [],
            ),
          ],
        ),
      );
      await tester.pumpAndSettle();
      final card = _key('composer-card');
      final bounds = tester.getRect(card);
      final decoration =
          tester.widget<AnimatedContainer>(card).decoration! as BoxDecoration;
      expect(decoration.border, FlintPalette.dark.hairline);
      expect(decoration.borderRadius, BorderRadius.circular(14));
      expect(bounds.width, 780);
      final bubble = tester.getRect(_key('user-bubble-1'));
      expect(bubble.right, bounds.right);
      expect(bubble.width, tester.getSize(find.text(prompt)).width + 28);
      expect(
        tester.getTopLeft(find.text('已完成', findRichText: true)).dx,
        bounds.left,
      );
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer();
      addTearDown(mouse.removePointer);
      await mouse.moveTo(bubble.center);
      await tester.pumpAndSettle();
      expect(tester.getRect(_key('user-bubble-1')), bubble);
      expect(
        tester.getRect(find.byTooltip('重试本轮')).right,
        lessThan(bubble.left),
      );
      expect(find.byTooltip('复制提示词'), findsOneWidget);
      await _tap(tester, find.byTooltip('引用提示词'));
      expect(composer().attachedQuotes.single.text, prompt);
      expect(composer().focusNode.hasPrimaryFocus, isTrue);
      await tester.enterText(
        _inside(FlintComposer, find.byType(TextField)),
        '继续检查',
      );
      await _tap(tester, find.byTooltip('重试本轮'));
      expect(composer().controller.text, '继续检查');
      expect(composer().attachedQuotes.single.text, prompt);
      expect(find.textContaining('请先处理输入框'), findsOneWidget);
    },
  );

  for (final brightness in Brightness.values) {
    testWidgets(
      'Control scale, expanded primary, and budget actions in $brightness',
      (tester) async {
        await tester.pumpWidget(
          MaterialApp(
            theme: buildFlintTheme(brightness),
            home: Scaffold(
              body: Column(
                children: [
                  for (final size in FlintButtonSize.values)
                    FlintButton(size: size, label: size.name, onPressed: () {}),
                  const FlintButton(
                    icon: FlintGlyph.copy,
                    tooltip: '复制',
                    height: 22,
                    onPressed: null,
                  ),
                  const FlintButton(
                    label: '确认',
                    primary: true,
                    height: 28,
                    expand: true,
                    onPressed: null,
                  ),
                  FlintBudgetBanner(
                    alert: evaluateBudgetAlert(
                      meter: const ContextMeter(used: 100, limit: 100),
                    ),
                    onCompact: () {},
                    onDismiss: () {},
                  ),
                ],
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
        _checkSurfaces(tester);
        for (final (name, height, inset) in [
          ('standard', 36, 14),
          ('toolbar', 32, 10),
          ('compact', 28, 10),
        ]) {
          expect(tester.getSize(_button(name)).height, height);
          final label = tester.getRect(find.text(name));
          final bounds = tester.getRect(_button(name));
          expect(label.left - bounds.left, greaterThanOrEqualTo(inset));
          expect(bounds.right - label.right, greaterThanOrEqualTo(inset));
        }
        expect(
          tester.getSize(find.widgetWithText(TextButton, '确认')),
          const Size(320, 38),
        );
        expect(
          tester.getSize(
            find.byWidgetPredicate(
              (widget) =>
                  widget is FlintButton && widget.icon == FlintGlyph.copy,
            ),
          ),
          const Size.square(28),
        );
        _checkRow(
          tester,
          [_button('立即压缩'), find.byTooltip('本轮不再提醒')],
          height: 28,
          gap: 8,
        );
      },
    );

    for (final size in [const Size(1440, 900), const Size(960, 680)]) {
      testWidgets('Desktop toolbars, rails and approval in $size $brightness', (
        tester,
      ) async {
        await _mount(tester, size, brightness);
        _checkSurfaces(tester);
        final search = _key('global-search-toggle');
        final inspector = _key('inspector-toggle');
        final left = find.byWidgetPredicate(
          (w) => w is FlintButton && w.icon == FlintGlyph.sidebarLeft,
        );
        expect(tester.getSize(_key('workspace-top-bar')).height, 44);
        expect(tester.getCenter(left).dy, tester.getCenter(search).dy);
        expect(
          tester.getCenter(search).dx,
          greaterThan(tester.getCenter(_key('workspace-top-bar')).dx),
        );
        _checkRow(tester, [search, _key('top-shortcuts-toggle'), inspector]);
        expect(_key('top-theme-toggle'), findsNothing);
        expect(_key('top-settings-toggle'), findsNothing);
        expect(find.text('设置'), findsOneWidget);
        await _tap(tester, left);
        _checkRow(tester, [
          _key('top-theme-toggle'),
          _key('top-settings-toggle'),
          inspector,
        ]);
        await _tap(tester, left);
        expect(tester.getCenter(search).dy, tester.getCenter(inspector).dy);
        expect(
          tester.getSize(find.widgetWithText(TextButton, '新建会话')).height,
          36,
        );
        expect(
          tester.getSize(find.byTooltip('添加项目工作区')),
          const Size.square(32),
        );
        expect(tester.getSize(_key('composer-send')), const Size.square(36));
        final model = _key('composer-model');
        expect(tester.getSize(model).width, lessThanOrEqualTo(184));
        expect(
          tester
              .widget<Text>(
                find.descendant(of: model, matching: find.byType(Text)),
              )
              .overflow,
          TextOverflow.ellipsis,
        );
        _checkRow(tester, [
          model,
          find.byType(EffortPicker),
          _key('approval-mode-picker'),
        ]);
        final usage = find.byTooltip('本轮用量与费用');
        _checkRow(tester, [_key('composer-add-image'), usage]);
        expect(tester.getCenter(model).dy, tester.getCenter(usage).dy);
        expect(
          tester.getCenter(_key('composer-send')).dy,
          closeTo(tester.getCenter(usage).dy, 0.5),
        );
        expect(_key('composer-snippets'), findsNothing);
        final input = find.descendant(
          of: find.byType(FlintComposer),
          matching: find.byType(TextField),
        );
        await tester.enterText(input, '/代码');
        await tester.pumpAndSettle();
        final snippet = _key('slash-snippet-code-review');
        expect(tester.getSize(snippet).height, 28);
        expect(find.text('提示模板'), findsOneWidget);
        _checkSurfaces(tester);
        await _tap(tester, snippet);
        expect(
          tester.getSize(find.byTooltip('关闭填写模板变量')),
          const Size.square(32),
        );
        _checkSurfaces(tester);
        await _tap(tester, find.byTooltip('关闭填写模板变量'));
        await tester.enterText(input, '');
        await tester.pumpAndSettle();
        await _tap(tester, _key('top-shortcuts-toggle'));
        expect(tester.getSize(_button('自定义快捷键')).height, 36);
        expect(
          tester.getSize(find.byTooltip('关闭快捷键速查')),
          const Size.square(32),
        );
        _checkSurfaces(tester);
        await _tap(tester, find.byTooltip('关闭快捷键速查'));
        unawaited(
          showSessionExportDialog(
            context: tester.element(find.byType(FlintShell)),
            sessionId: 'a',
            pickDirectory: () async => null,
            command: (_) async => const DesktopReplyExported(
              through: 1,
              content: '{"session_id":"a","title":"对话","turns":[{"turn_no":1,"user":"问题","assistant":"回答","tools":[]}]}',
            ),
          ),
        );
        await tester.pumpAndSettle();
        _checkRow(
          tester,
          [_button('保存到文件夹'), _button('复制到剪贴板')],
          height: 36,
          gap: 8,
        );
        expect(tester.getSize(find.byTooltip('关闭导出窗口')), const Size.square(32));
        _checkSurfaces(tester);
        await _tap(tester, find.byTooltip('关闭导出窗口'));
        await _tap(tester, search);
        expect(tester.getSize(_key('search-palette-input')).height, 32);
        _checkSurfaces(tester);
        await _tap(tester, find.byTooltip('关闭 (Esc)'));
        final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
        await mouse.addPointer();
        addTearDown(mouse.removePointer);
        await mouse.moveTo(tester.getCenter(find.text('示例会话')));
        await tester.pumpAndSettle();
        _checkRow(tester, [
          _key('session-quick-archive-a'),
          _key('session-menu-a'),
        ], height: 28);
        expect(tester.getSize(_key('session-menu-a')).width, 28);
        expect(
          tester.getCenter(_key('session-menu-a')).dy,
          closeTo(tester.getCenter(find.text('示例会话')).dy, 1),
        );
        await _tap(tester, find.text('示例会话'));
        await mouse.moveTo(Offset.zero);
        await _tap(tester, inspector);
        expect(
          tester.getSize(_key('composer-card')).width,
          greaterThanOrEqualTo(408),
        );
        final executor = _key('orchestrator-executor-badge');
        _checkRow(tester, [model, executor]);
        _checkRow(tester, [_key('composer-add-image'), usage]);
        final rowOffset =
            tester.getCenter(usage).dy - tester.getCenter(model).dy;
        expect(rowOffset, closeTo(size.width == 960 ? 38 : 0, 0.5));
        expect(
          tester.getCenter(_key('composer-send')).dy,
          closeTo(tester.getCenter(usage).dy, 0.5),
        );
        await _tap(tester, usage);
        expect(tester.getSize(_key('compact-context')).height, 38);
        _checkSurfaces(tester);
        await _tap(tester, usage);
        final picker = _key('inspector-panel-picker');
        expect(tester.getSize(picker).height, 32);
        Future<void> panel(String label) async {
          await _tap(tester, picker);
          await _tap(tester, find.text(label));
          _checkSurfaces(tester);
        }

        await panel('Git · 分支与远端推送');
        expect(
          tester.getSize(_inside(FlintGitPanel, _button(_branch))).height,
          32,
        );
        await _tap(tester, _button('新建分支'));
        expect(tester.getSize(_button('创建并切换')).height, 36);
        await _tap(tester, _button('推送分支'));
        expect(tester.getSize(_button('发起推送审批')).height, 36);
        _checkSurfaces(tester);
        await panel('文件 · 代码侧栏预览');
        await panel('变更 · 文件差异与撤销');
        await panel('终端 · 受控命令输出');
        expect(
          tester
              .getSize(_inside(FlintInspector, find.byType(FlintField)))
              .height,
          32,
        );
        expect(tester.getSize(_button('复制全部')).height, 32);
        await panel('审批 · 操作权限确认');

        final session = tester
            .widget<FlintComposer>(find.byType(FlintComposer))
            .session!;
        session.synchronize(
          const HistoryPage(
            sessionId: 'a',
            turns: [
              HistoryTurn(
                number: 1,
                userText: '检查文件',
                assistantText: '',
                askState: AskState.streaming,
                taskId: 'task',
                turnId: 'turn',
                artifacts: [],
              ),
            ],
          ),
        );
        session.setCaughtUp(true);
        var seq = 0;
        for (final payload in const <Payload>[
          PayloadTaskStateChanged(state: TaskState.awaitingApproval),
          PayloadApprovalRequested(
            requestId: 'req',
            callId: 'one',
            operation: 'run_workspace_command',
            target: 'local',
            arguments: [
              '/tools/cargo',
              'test',
              'timeout_ms=30000',
              'max_output_bytes=4096',
              'program=cargo',
            ],
            impact: '查看内容',
            risk: '需要确认',
          ),
        ]) {
          session.accept(
            EventDelta(
              eventId: 'e${++seq}',
              sessionId: 'a',
              taskId: 'task',
              turnId: 'turn',
              sequence: WireU64('$seq'),
              timestamp: WireU64('1'),
              payload: payload,
            ),
          );
        }
        await tester.pumpAndSettle();
        expect(find.byType(FlintApprovalCard), findsNWidgets(2));
        for (final parent in [FlintTranscript, FlintInspector]) {
          final deny = _inside(parent, _button('拒绝'));
          expect(_inside(parent, find.text('参数列表')), findsOneWidget);
          final allow = _inside(parent, _button('允许本次'));
          _checkRow(tester, [deny, allow], height: 36, gap: 8);
          expect(tester.getSize(deny).width, greaterThanOrEqualTo(72));
          expect(tester.widget<FlintButton>(allow).primary, isTrue);
          expect(tester.widget<FlintButton>(deny).primary, isFalse);
        }
        expect(tester.getSize(find.byTooltip('停止任务')), const Size.square(36));
        _checkSurfaces(tester);
      });

      testWidgets('Settings sections and dialogs in $size $brightness', (
        tester,
      ) async {
        await _mount(tester, size, brightness);
        await _tap(tester, find.text('设置'));
        Future<void> section(String name) async {
          await _tap(tester, find.text(name));
          _checkSurfaces(tester);
        }

        void checkFields() {
          final fields = _inside(FlintSettings, find.byType(FlintField));
          expect(fields, findsAtLeastNWidgets(2));
          for (final field in tester.widgetList<FlintField>(fields)) {
            final frame = find.byWidget(field);
            final dimensions = tester.getSize(frame);
            final text = find.descendant(
              of: frame,
              matching: find.byType(EditableText),
            );
            expect(
              tester.getCenter(text).dy,
              closeTo(tester.getCenter(frame).dy, 1.5),
            );
            expect(dimensions.height, 36);
            expect(dimensions.width, greaterThanOrEqualTo(96));
          }
        }

        Future<void> form(String open, String submit) async {
          final add = _button(open);
          expect(tester.getSize(add).height, 32);
          await _tap(tester, add);
          final save = _button(submit);
          await tester.ensureVisible(save);
          await tester.pumpAndSettle();
          _checkRow(tester, [_button('取消'), save], height: 36, gap: 8);
          checkFields();
          _checkSurfaces(tester);
          await _tap(tester, _button('取消'));
        }

        _checkRow(tester, [_button('导入 / 导出模板'), _button('添加厂商')], gap: 8);
        await _tap(tester, _button('导入 / 导出模板'));
        _checkRow(tester, [_button('关闭'), _button('复制模板')], height: 36, gap: 8);
        await _tap(tester, find.text('导入模板'));
        expect(tester.getSize(_button('从剪贴板读取')).height, 32);
        _checkSurfaces(tester);
        await _tap(tester, _button('关闭'));
        await form('添加厂商', '保存厂商');
        await section('模型选择');
        await form('添加模型', '保存模型');
        await _tap(tester, _button('添加模型'));
        expect(find.text('自定义单价与倍率'), findsNothing);
        final modelId = find.byWidgetPredicate(
          (w) =>
              w is FlintField && (w.hint?.contains('deepseek-chat') ?? false),
        );
        await tester.enterText(
          find.descendant(of: modelId, matching: find.byType(TextField)),
          'model',
        );
        await tester.pumpAndSettle();
        expect(_button('填入参考价'), findsNothing);
        _checkSurfaces(tester);
        await section('本地 CLI 引擎');
        await _tap(tester, _button('添加自定义 CLI'));
        await tester.ensureVisible(_button('保存引擎'));
        await tester.pumpAndSettle();
        checkFields();
        _checkSurfaces(tester);
        await section('工作区');
        await section('项目验证');
        expect(tester.getSize(_button('检测项目验证预设')).height, 36);
        await _tap(tester, _button('检测项目验证预设'));
        expect(tester.getSize(_button('Rust · cargo test')).height, 32);
        await _tap(tester, _button('Rust · cargo test'));
        await tester.ensureVisible(_button('保存验证预设'));
        expect(tester.getSize(_button('保存验证预设')).height, 36);
        _checkSurfaces(tester);
        await section('技能与 MCP');
        await section('提示模板');
        _checkRow(
          tester,
          [_button('新增模板'), _button('导入 JSON'), _button('导出 JSON')],
          height: 36,
          gap: 8,
        );
        _checkRow(
          tester,
          [_button('编辑').first, _button('删除').first],
          height: 36,
          gap: 8,
        );
        await _tap(tester, _button('新增模板'));
        _checkRow(tester, [_button('取消'), _button('保存模板')], height: 36, gap: 8);
        _checkSurfaces(tester);
        await _tap(tester, _button('取消'));
        await section('角色编排');
        expect(find.text('默认执行模型'), findsOneWidget);
        await section('技能与 MCP');
        await section('MCP 服务');
        _checkRow(tester, [
          find.byTooltip('刷新 MCP 列表'),
          _button('预设模板'),
          _button('添加服务'),
        ], gap: 8);
        await _tap(tester, _button('预设模板'));
        expect(tester.getSize(_button('填充到表单')).height, 36);
        _checkSurfaces(tester);
        await _tap(tester, find.byTooltip('关闭模板'));
        await form('添加服务', '发起审批登记');
        await section('通用');
        expect(
          _inside(FlintSettings, find.byType(FlintField)),
          findsNWidgets(6),
        );
        checkFields();
        _checkRow(
          tester,
          [_button('恢复默认'), _button('保存快捷键')],
          height: 36,
          gap: 8,
        );
        expect(_button('保存预算'), findsNothing);
        await _tap(tester, _button('应用更新'));
        expect(tester.getSize(_button('检查更新')).height, 32);
        _checkSurfaces(tester);
      });
    }
  }
}
