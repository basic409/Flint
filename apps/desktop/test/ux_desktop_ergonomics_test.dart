import 'dart:async';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/context_menu.dart';
import 'package:flint/ui/inspector.dart';
import 'package:flint/ui/prompt_snippets.dart';
import 'package:flint/ui/search_palette.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/sidebar.dart';
import 'package:flint/ui/shortcuts_overlay.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

class _Snippets extends PromptSnippetStore {
  @override
  Future<PromptSnippets> load() async => PromptSnippets.defaults;
}

const _model = ModelRef(providerId: 'local', modelId: 'core');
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
      modelId: 'core',
      displayName: 'Core',
      enabled: true,
      contextLimit: 64000,
      multiplier: '1',
    ),
    ModelConfig(
      providerId: 'local',
      modelId: 'swift',
      displayName: 'Swift',
      enabled: true,
      contextLimit: 64000,
      multiplier: '1',
    ),
  ],
  routing: RoleRouting(executor: _model),
  leftWidth: 268,
  rightWidth: 380,
);
const _workspace = 'Flint Desktop';
const _title = '调整阅读区的宽度';
const _prompt = '让对话内容始终左对齐，并限制正文的最大宽度。';
const _reply = '可以用 Align 固定左边缘，再用 ConstrainedBox 限制正文宽度。';
const _code = 'const constraints = BoxConstraints(maxWidth: 780);';
const _answer =
    '$_reply\n\n```dart\n$_code\n```\n\n狭窄窗口会跟随可用空间收缩，宽屏下仍然保持舒适的行长。';
final _menu = find.byKey(const ValueKey('flint-context-menu'));
Finder _sidebar(String label) =>
    find.descendant(of: find.byType(FlintSidebar), matching: find.text(label));
Finder _action(String label) =>
    find.descendant(of: _menu, matching: find.text(label));
FlintComposer _composer(WidgetTester tester) =>
    tester.widget<FlintComposer>(find.byType(FlintComposer));

Future<void> _tap(
  WidgetTester tester,
  Finder target, {
  bool right = false,
}) async {
  await tester.tap(
    target,
    kind: PointerDeviceKind.mouse,
    buttons: right ? kSecondaryMouseButton : kPrimaryMouseButton,
  );
  await tester.pumpAndSettle();
  expect(tester.takeException(), isNull);
  if (right) expect(_menu, findsOneWidget);
}

Future<void> _key(WidgetTester tester, LogicalKeyboardKey key) async {
  await tester.sendKeyEvent(key);
  await tester.pumpAndSettle();
}

Future<void> _doubleClick(WidgetTester tester, Finder target) async {
  await tester.tap(target, kind: PointerDeviceKind.mouse);
  await tester.pump(const Duration(milliseconds: 60));
  await tester.tap(target, kind: PointerDeviceKind.mouse);
  await tester.pump();
}

void _size(WidgetTester tester, Size size) {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = size;
  addTearDown(tester.view.reset);
}

Future<void> _mount(
  WidgetTester tester, {
  Brightness brightness = Brightness.light,
  List<DesktopCommand>? commands,
  ValueChanged<String>? onCopy,
}) async {
  _size(tester, const Size(1440, 900));
  final messenger = tester.binding.defaultBinaryMessenger;
  messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
    if (call.method == 'Clipboard.setData') {
      onCopy?.call((call.arguments as Map)['text'] as String);
    }
    return null;
  });
  addTearDown(() {
    messenger.setMockMethodCallHandler(SystemChannels.platform, null);
  });
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(brightness),
      home: FlintShell(
        dark: brightness == Brightness.dark,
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
          commands?.add(cmd);
          return switch (cmd) {
            DesktopCommandSessions() => DesktopReplySessions(
              settings: _settings,
              workspaces: const [
                Workspace(
                  workspaceId: 1,
                  name: _workspace,
                  rootPath: 'desktop',
                ),
              ],
              sessions: [
                for (final (i, label) in [_title, '快捷键与焦点', '检查器文件预览'].indexed)
                  ChatSession(
                    sessionId: 's$i',
                    label: label,
                    workspaceId: 1,
                    after: WireU64('0'),
                    model: _model,
                  ),
              ],
            ),
            DesktopCommandExportSession() => const DesktopReplyExported(
              content: '[]',
              through: 0,
            ),
            DesktopCommandChanges() => const DesktopReplyChanges(files: []),
            DesktopCommandGitBranches() => const DesktopReplyGitBranches(
              branches: [
                GitBranch(
                  name: 'desktop',
                  current: true,
                  remote: false,
                  ahead: 0,
                  behind: 0,
                ),
              ],
            ),
            _ => const DesktopReplyAccepted(),
          };
        },
      ),
    ),
  );
  await tester.pumpAndSettle();
  await _tap(tester, _sidebar(_title));
  _composer(tester).session!.synchronize(
    const HistoryPage(
      sessionId: 's0',
      turns: [
        HistoryTurn(
          number: 1,
          userText: _prompt,
          assistantText: _answer,
          askState: AskState.answered,
          artifacts: [],
        ),
      ],
    ),
  );
  await tester.pumpAndSettle();
  expect(tester.takeException(), isNull);
}

void main() {
  for (final platform in [
    TargetPlatform.windows,
    TargetPlatform.macOS,
    TargetPlatform.linux,
  ]) {
    testWidgets('输入框菜单保留选区并截获 Enter、Esc，复制不发送', (tester) async {
      final commands = <DesktopCommand>[];
      String? copied;
      await _mount(tester, commands: commands, onCopy: (text) => copied = text);
      final composer = _composer(tester);
      const draft = TextEditingValue(
        text: 'KEEP DRAFT',
        selection: TextSelection(baseOffset: 0, extentOffset: 4),
      );
      composer.controller.value = draft;
      await tester.pumpAndSettle();
      final field = find.descendant(
        of: find.byType(FlintComposer),
        matching: find.byType(EditableText),
      );
      final mac = platform == TargetPlatform.macOS;
      final copyHint = find.text(mac ? '⌘C' : 'Ctrl+C');
      Future<void> open() async {
        await tester.tapAt(
          tester.getRect(field).centerLeft + const Offset(12, 0),
          kind: PointerDeviceKind.mouse,
          buttons: kSecondaryMouseButton,
        );
        await tester.pumpAndSettle();
        expect(copyHint, findsOneWidget);
        expect(composer.controller.value, draft);
      }

      await open();
      await _key(tester, LogicalKeyboardKey.escape);
      expect(copyHint, findsNothing);
      await open();
      final modifier = mac
          ? LogicalKeyboardKey.metaLeft
          : LogicalKeyboardKey.controlLeft;
      await tester.sendKeyDownEvent(modifier);
      await _key(tester, LogicalKeyboardKey.keyC);
      await tester.sendKeyUpEvent(modifier);
      expect(copied, 'KEEP');
      expect(copyHint, findsNothing);
      copied = null;
      await open();
      final buttons = find.byType(DesktopTextSelectionToolbarButton);
      final copy = find.ancestor(of: copyHint, matching: buttons);
      final index = buttons.evaluate().toList().indexOf(copy.evaluate().single);
      for (var i = 0; i <= index; i++) {
        await _key(tester, LogicalKeyboardKey.arrowDown);
      }
      await _key(tester, LogicalKeyboardKey.enter);
      expect(copied, 'KEEP');
      expect(copyHint, findsNothing);
      expect(composer.controller.text, draft.text);
      expect(composer.focusNode.hasPrimaryFocus, isTrue);
      expect(commands.whereType<DesktopCommandSend>(), isEmpty);
    }, variant: TargetPlatformVariant.only(platform));
  }

  testWidgets('退出动画不放行 Enter 到另一会话，重试也不覆盖草稿', (tester) async {
    final commands = <DesktopCommand>[];
    await _mount(tester, commands: commands);
    final composer = _composer(tester);
    composer.controller.text = '未发送';
    await tester.pumpAndSettle();
    await tester.tap(
      _sidebar('快捷键与焦点'),
      kind: PointerDeviceKind.mouse,
      buttons: kSecondaryMouseButton,
    );
    // Even before the first overlay frame the source row must not activate.
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(_menu, findsOneWidget);
    expect(_composer(tester).session, same(composer.session));
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 25));
    expect(_menu, findsOneWidget);
    await _key(tester, LogicalKeyboardKey.enter);
    expect(_composer(tester).session, same(composer.session));
    await _tap(tester, find.text(_prompt), right: true);
    await _key(tester, LogicalKeyboardKey.keyR);
    expect(composer.controller.text, '未发送');
    expect(commands.whereType<DesktopCommandSend>(), isEmpty);
    expect(composer.focusNode.hasPrimaryFocus, isTrue);
  });

  testWidgets('关闭重试菜单期间替换消息，取消旧动作并恢复输入焦点', (tester) async {
    final commands = <DesktopCommand>[];
    await _mount(tester, commands: commands);
    final composer = _composer(tester);
    await _tap(tester, find.text(_prompt), right: true);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyR);
    await tester.pump();
    composer.session!.synchronize(
      const HistoryPage(
        sessionId: 's0',
        turns: [
          HistoryTurn(
            number: 2,
            userText: '新消息',
            assistantText: '新回复',
            askState: AskState.answered,
            artifacts: [],
          ),
        ],
      ),
    );
    await tester.pumpAndSettle();
    expect(commands.whereType<DesktopCommandSend>(), isEmpty);
    expect(_menu, findsNothing);
    expect(composer.focusNode.hasPrimaryFocus, isTrue);
  });

  testWidgets('变更文件右键复制路径，按 O 定位检查器，不展开行', (tester) async {
    String? copied;
    await _mount(tester, onCopy: (text) => copied = text);
    const path = 'src/menu item.dart';
    _composer(tester).session!.synchronize(
      HistoryPage(
        sessionId: 's0',
        turns: [
          HistoryTurn(
            number: 2,
            userText: '修改',
            assistantText: '完成',
            askState: AskState.answered,
            artifacts: [
              HistoryArtifact(
                callId: 'edit',
                kind: ArtifactKind.diff,
                body: HistoryBodyInline(
                  text: InlineText(
                    '--- a/$path\n+++ b/$path\n@@ -1,1 +1,1 @@\n-old\n+new',
                  ),
                ),
              ),
            ],
          ),
        ],
      ),
    );
    await tester.pumpAndSettle();
    await _tap(tester, find.text(path), right: true);
    await _tap(tester, _action('复制路径'));
    expect(copied, path);
    await _tap(tester, find.text(path), right: true);
    await _key(tester, LogicalKeyboardKey.keyO);
    final inspector = tester.widget<FlintInspector>(
      find.byType(FlintInspector),
    );
    expect(inspector.tab, 1);
    expect(inspector.focusChangePath, path);
    expect(find.textContaining('@@ -1,1'), findsNothing);
  });

  for (final brightness in Brightness.values) {
    testWidgets('线程与工作区右键菜单、键盘、浮层颜色 $brightness', (tester) async {
      await _mount(tester, brightness: brightness);
      await _tap(tester, _sidebar(_title), right: true);
      for (final label in [
        '置顶会话',
        '重命名',
        '导出会话',
        '归档会话',
        '删除会话',
        'F2',
        'Del',
      ]) {
        expect(_action(label), findsOneWidget);
      }
      final menu = tester.widget<Material>(_menu);
      final light = brightness == Brightness.light;
      expect(menu.color, Color(light ? 0xffffffff : 0xff1e1e22));
      expect(menu.elevation, 0);
      final edge = (menu.shape! as RoundedRectangleBorder).side;
      expect(
        edge.color,
        (light ? FlintPalette.light : FlintPalette.dark).divider,
      );
      expect(
        tester.getRect(_action('F2')).right,
        tester.getRect(_action('Del')).right,
      );
      await _key(tester, LogicalKeyboardKey.escape);
      expect(_menu, findsNothing);
      expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);

      await _tap(tester, _sidebar(_workspace), right: true);
      expect(_action('设置工作区别名'), findsOneWidget);
      expect(_action('解绑工作区'), findsOneWidget);
      expect(_action('在此项目新建对话'), findsOneWidget);
      await _key(tester, LogicalKeyboardKey.arrowDown);
      await _key(tester, LogicalKeyboardKey.arrowUp);
      await _key(tester, LogicalKeyboardKey.enter);
      expect(_composer(tester).session, isNull);
      expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
    });

    testWidgets('消息与代码按右键命中正确动作 $brightness', (tester) async {
      String? copied;
      await _mount(
        tester,
        brightness: brightness,
        onCopy: (text) => copied = text,
      );
      await _tap(tester, find.text(_prompt), right: true);
      expect(_action('重试'), findsOneWidget);
      expect(_action('Ctrl+C'), findsOneWidget);
      await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await _key(tester, LogicalKeyboardKey.keyC);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      expect(copied, _prompt);
      final reply = find.textContaining(_reply, findRichText: true);
      await _tap(tester, reply, right: true);
      await _tap(tester, _action('复制'));
      expect(copied, _answer);
      await _tap(tester, reply, right: true);
      await _key(tester, LogicalKeyboardKey.arrowDown);
      await _key(tester, LogicalKeyboardKey.enter);
      expect(_composer(tester).attachedQuotes.single.text, _answer);
      expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
      await _tap(tester, reply, right: true);
      await _tap(tester, _action('重试'));
      expect(find.textContaining('请先处理输入框'), findsOneWidget);
      expect(_composer(tester).attachedQuotes.single.text, _answer);

      final code = find.textContaining(_code, findRichText: true);
      await _tap(tester, code, right: true);
      expect(_action('重试'), findsNothing);
      await _tap(tester, _action('复制代码'));
      expect(copied, _code);
      await _tap(tester, code, right: true);
      await _key(tester, LogicalKeyboardKey.arrowUp);
      await _key(tester, LogicalKeyboardKey.enter);
      final preview = tester
          .widget<FlintInspector>(find.byType(FlintInspector))
          .openedFiles
          .single;
      expect(preview.text, _code);
      expect(preview.languageHint, 'dart');
      expect(preview.path, isNull);
    }, variant: TargetPlatformVariant.only(TargetPlatform.windows));
  }

  testWidgets('切换、新建、切模型与关闭浮层后回到输入框', (tester) async {
    await _mount(tester);
    void focused() =>
        expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
    focused();
    await _tap(tester, _sidebar('快捷键与焦点'));
    focused();
    await _tap(tester, _sidebar('新建会话'));
    focused();
    await _tap(tester, find.byKey(const ValueKey('composer-model')));
    await _tap(tester, find.text('本地 · Swift'));
    expect(_composer(tester).selectedModel?.modelId, 'swift');
    focused();
    await _tap(tester, _sidebar('设置'));
    await _tap(tester, find.text('返回应用'));
    focused();
    await _tap(tester, find.byTooltip('全局搜索与快捷命令 (Ctrl+K)'));
    expect(find.byType(FlintSearchPalette), findsOneWidget);
    await _key(tester, LogicalKeyboardKey.escape);
    expect(find.byType(FlintSearchPalette), findsNothing);
    focused();
    await _tap(tester, find.byTooltip('快捷键速查 (Ctrl+/)'));
    expect(find.byType(FlintShortcutsOverlay), findsOneWidget);
    await _key(tester, LogicalKeyboardKey.escape);
    focused();
    await _tap(tester, _sidebar(_title), right: true);
    await _key(tester, LogicalKeyboardKey.keyE);
    await _tap(tester, find.byTooltip('关闭导出窗口'));
    focused();
  });

  testWidgets('关闭快捷键速查时保护标题及侧栏的内联编辑', (tester) async {
    await _mount(tester);
    Future<void> check(Finder editor) async {
      await tester.pumpAndSettle();
      final field = tester.widget<TextField>(editor);
      expect(field.focusNode!.hasPrimaryFocus, isTrue);
      await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await _key(tester, LogicalKeyboardKey.slash);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      expect(find.byType(FlintShortcutsOverlay), findsOneWidget);
      await _key(tester, LogicalKeyboardKey.escape);
      expect(field.focusNode!.hasPrimaryFocus, isTrue);
      expect(_composer(tester).focusNode.hasFocus, isFalse);
    }

    await _doubleClick(tester, find.text(_title).last);
    await check(find.byKey(const ValueKey('top-title-editor')));
    await _key(tester, LogicalKeyboardKey.escape);
    expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
    await _doubleClick(tester, find.text(_title).last);
    await tester.pumpAndSettle();
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
    await _tap(tester, _sidebar(_title), right: true);
    await _key(tester, LogicalKeyboardKey.f2);
    await check(
      find
          .descendant(
            of: find.byType(FlintSidebar),
            matching: find.byType(TextField),
          )
          .last,
    );
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
  });

  testWidgets('重命名期间由输入法先处理 Esc，点击空白结束后恢复输入焦点', (tester) async {
    await _mount(tester);
    await _tap(tester, _sidebar(_title), right: true);
    await _key(tester, LogicalKeyboardKey.f2);
    final sidebar = tester.state<FlintSidebarState>(find.byType(FlintSidebar));
    const composing = TextEditingValue(
      text: 'ming',
      selection: TextSelection.collapsed(offset: 4),
      composing: TextRange(start: 0, end: 4),
    );
    tester.testTextInput.updateEditingValue(composing);
    await _key(tester, LogicalKeyboardKey.escape);
    expect(sidebar.renameFocus?.hasPrimaryFocus, isTrue);
    tester.testTextInput.updateEditingValue(
      composing.copyWith(composing: TextRange.empty),
    );
    await _key(tester, LogicalKeyboardKey.escape);
    expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
    for (final title in [true, false]) {
      if (title) {
        await _doubleClick(tester, find.text(_title).last);
        await tester.pumpAndSettle();
      } else {
        await _tap(tester, _sidebar(_title), right: true);
        await _key(tester, LogicalKeyboardKey.f2);
      }
      expect(_composer(tester).focusNode.hasPrimaryFocus, isFalse);
      await tester.tapAt(const Offset(2, 2), kind: PointerDeviceKind.mouse);
      await tester.pumpAndSettle();
      expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
    }
  });

  testWidgets('历史回复重试发送所选原文，生成中不允许重试', (tester) async {
    final commands = <DesktopCommand>[];
    await _mount(tester, commands: commands);
    Future<void> sync(AskState state) async {
      _composer(tester).session!.synchronize(
        HistoryPage(
          sessionId: 's0',
          turns: [
            HistoryTurn(
              number: 2,
              userText: '下一条请求',
              assistantText: '最新回答',
              askState: state,
              taskId: 't2',
              artifacts: const [],
            ),
            const HistoryTurn(
              number: 1,
              userText: '先前的请求',
              assistantText: '先前的回答',
              askState: AskState.answered,
              artifacts: [],
            ),
          ],
        ),
      );
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 260));
    }

    await sync(AskState.answered);
    await tester.pumpAndSettle();
    final reply = find.text('先前的回答', findRichText: true);
    await _tap(tester, reply, right: true);
    await _key(tester, LogicalKeyboardKey.keyR);
    expect(commands.whereType<DesktopCommandSend>().single.prompt, '先前的请求');
    // Streaming keeps the activity indicator ticking.
    await sync(AskState.streaming);
    await tester.tap(
      reply,
      kind: PointerDeviceKind.mouse,
      buttons: kSecondaryMouseButton,
    );
    await tester.pump();
    await tester.pump(FlintMotion.menuOpen);
    expect(_menu, findsOneWidget);
    expect(_action('重试'), findsNothing);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await sync(AskState.answered);
    await tester.pumpAndSettle();
  });

  testWidgets('双击左右分隔条独立平滑复位，只持久化最终宽度', (tester) async {
    final commands = <DesktopCommand>[];
    await _mount(tester, commands: commands);
    await _tap(tester, find.byKey(const ValueKey('inspector-toggle')));
    final handles = find.byWidgetPredicate(
      (w) => w is MouseRegion && w.cursor == SystemMouseCursors.resizeColumn,
    );
    for (final handle in [handles.first, handles.last]) {
      double x() => tester.getCenter(handle).dx;
      final initial = x();
      await tester.drag(handle, const Offset(54, 0));
      await tester.pumpAndSettle();
      final dragged = x();
      expect(dragged, greaterThan(initial));
      commands.clear();
      await _doubleClick(tester, handle);
      await tester.pump(const Duration(milliseconds: 75));
      expect(x(), greaterThan(initial));
      expect(x(), lessThan(dragged));
      expect(commands.whereType<DesktopCommandSetWidths>(), isEmpty);
      await tester.pumpAndSettle();
      expect(x(), initial);
      final saved = commands.whereType<DesktopCommandSetWidths>().single;
      expect((saved.leftWidth, saved.rightWidth), (268, 380));
    }
    final handle = handles.first;
    final original = tester.getCenter(handle).dx;
    await tester.drag(handle, const Offset(68, 0));
    await tester.pumpAndSettle();
    commands.clear();
    await _doubleClick(tester, handle);
    await tester.pump(const Duration(milliseconds: 60));
    await tester.drag(
      handle,
      const Offset(45, 0),
      kind: PointerDeviceKind.mouse,
    );
    await tester.pumpAndSettle();
    final delta = tester.getCenter(handle).dx - original;
    expect(delta, greaterThan(0));
    expect(
      commands.whereType<DesktopCommandSetWidths>().single.leftWidth,
      268 + delta,
    );
  });

  testWidgets('代码局部选区保留尾随空格，右键复制与 Ctrl+C 一致', (tester) async {
    String? copied;
    await _mount(tester, onCopy: (text) => copied = text);
    final code = find.textContaining(_code, findRichText: true);
    final start = tester.getRect(code).centerLeft + const Offset(1, 0);
    final mouse = await tester.startGesture(
      start,
      kind: PointerDeviceKind.mouse,
    );
    await mouse.moveBy(const Offset(80, 0));
    await mouse.up();
    await tester.pumpAndSettle();
    await tester.tapAt(
      start + const Offset(32, 0),
      buttons: kSecondaryMouseButton,
      kind: PointerDeviceKind.mouse,
    );
    await tester.pumpAndSettle();
    expect(_menu, findsNothing);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await _key(tester, LogicalKeyboardKey.keyC);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    expect(copied, 'const ');
    copied = null;
    await _tap(tester, find.text('复制').last);
    expect(copied, 'const ');
  }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

  testWidgets('选中文字时保留精确引用', (tester) async {
    await _mount(tester);
    final rect = tester.getRect(find.text(_prompt));
    final mouse = await tester.startGesture(
      rect.centerLeft + const Offset(1, 0),
      kind: PointerDeviceKind.mouse,
    );
    await mouse.moveBy(const Offset(80, 0));
    await mouse.up();
    await tester.pumpAndSettle();
    await tester.tapAt(
      rect.centerLeft + const Offset(32, 0),
      kind: PointerDeviceKind.mouse,
      buttons: kSecondaryMouseButton,
    );
    await tester.pumpAndSettle();
    expect(_menu, findsNothing);
    await _tap(tester, find.byKey(const ValueKey('selection-quote-btn')));
    final quote = _composer(tester).attachedQuotes.single.text;
    expect(quote, isNotEmpty);
    expect(quote.length, lessThan(_prompt.length));
    expect(_prompt, contains(quote));
  }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

  testWidgets('macOS 菜单支持 ⌘C 与点击空白关闭', (tester) async {
    String? copied;
    await _mount(tester, onCopy: (text) => copied = text);
    await _tap(tester, find.text(_prompt), right: true);
    expect(_action('⌘C'), findsOneWidget);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.metaLeft);
    await _key(tester, LogicalKeyboardKey.keyC);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.metaLeft);
    expect(copied, _prompt);
    await _tap(tester, find.text(_prompt), right: true);
    await tester.tapAt(const Offset(2, 2));
    await tester.pumpAndSettle();
    expect(_menu, findsNothing);
    expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
  }, variant: TargetPlatformVariant.only(TargetPlatform.macOS));

  testWidgets('四角定位、短窗口滚动与减少动态效果', (tester) async {
    _size(tester, const Size(260, 136));
    await tester.pumpWidget(
      MaterialApp(
        theme: buildFlintTheme(Brightness.dark),
        builder: (context, child) => MediaQuery(
          data: MediaQuery.of(context).copyWith(disableAnimations: true),
          child: child!,
        ),
        home: Scaffold(
          body: Builder(
            builder: (context) => GestureDetector(
              behavior: HitTestBehavior.opaque,
              onSecondaryTapUp: (details) => showFlintActionMenu(
                context: context,
                anchor: details.globalPosition,
                items: [
                  for (var i = 0; i < 6; i++)
                    FlintMenuAction.copy('内容', label: '复制 $i'),
                ],
              ),
              child: const SizedBox.expand(),
            ),
          ),
        ),
      ),
    );
    for (final dx in [1.0, 259.0]) {
      for (final dy in [1.0, 135.0]) {
        await tester.tapAt(
          Offset(dx, dy),
          kind: PointerDeviceKind.mouse,
          buttons: kSecondaryMouseButton,
        );
        await tester.pumpAndSettle();
        expect(
          tester.getRect(_menu),
          const Rect.fromLTWH(8, 8, 244, 120).intersect(tester.getRect(_menu)),
        );
        await _key(tester, LogicalKeyboardKey.arrowUp);
        expect(_action('复制 5').hitTestable(), findsOneWidget);
        await _key(tester, LogicalKeyboardKey.escape);
        expect(tester.takeException(), isNull);
      }
    }
  });
}
