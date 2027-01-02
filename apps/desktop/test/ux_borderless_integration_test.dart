import 'dart:async';

import 'package:flint/generated/protocol.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/inspector.dart';
import 'package:flint/ui/markdown.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/search_palette.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shortcuts_overlay.dart';
import 'package:flint/ui/sidebar.dart';
import 'package:flint/ui/status_bar.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/rendering.dart' show RenderRepaintBoundary;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'desktop_cursors.dart';
import 'desktop_fixture.dart';

const _reply = '结果如下\n\n```dart lib/answer.dart\nfinal result = 42;\n```';
const _patch =
    'diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -2 +3 @@\n-old\n+new\n';

class _Project extends DesktopFixture {
  Completer<DesktopReply>? delayedStatus;

  @override
  Future<DesktopReply> command(DesktopCommand cmd) async => switch (cmd) {
    DesktopCommandWorkspaceStatus() when delayedStatus != null =>
      delayedStatus!.future,
    DesktopCommandChanges() => const DesktopReplyChanges(files: []),
    DesktopCommandGitBranches() => DesktopReplyGitBranches(
      branches: [
        GitBranch(
          name: branch,
          current: true,
          remote: false,
          ahead: 1,
          behind: 0,
        ),
      ],
    ),
    DesktopCommandGitRemotes() => const DesktopReplyGitRemotes(remotes: []),
    DesktopCommandMcpServers() => const DesktopReplyMcpServers(servers: []),
    DesktopCommandGetWorkspaceRuntimeEnv(:final workspaceId) =>
      DesktopReplyWorkspaceRuntimeEnv(
        workspaceId: workspaceId,
        env: const WorkspaceRuntimeEnvNative(),
      ),
    DesktopCommandGetStopHook() => const DesktopReplyStopHook(
      verifierRegistered: false,
    ),
    DesktopCommandGetPriceCatalog() => const DesktopReplyPriceCatalog(
      entries: [],
    ),
    DesktopCommandReadTerminal() => DesktopReplyTerminalPage(
      text: '',
      next: cmd.after,
      dropped: WireU64('0'),
      more: false,
    ),
    DesktopCommandListSessionSnapshots(:final sessionId) =>
      DesktopReplySessionSnapshots(
        snapshots: [
          SnapshotEntry(
            snapshotId: 'first',
            sessionId: sessionId,
            turnId: 'turn',
            relativePath: 'lib/answer.dart',
            createdAtMs: WireU64('1000'),
            existedBefore: true,
            sizeBytes: WireU64('128'),
          ),
        ],
        truncated: false,
      ),
    DesktopCommandPreviewSnapshotDiff(:final snapshotId) =>
      DesktopReplySnapshotDiff(
        preview: SnapshotDiffPreview(
          snapshotId: snapshotId,
          relativePath: 'lib/answer.dart',
          unifiedDiff: _patch,
          hasConflictsOrDrifted: true,
          currentExists: true,
        ),
      ),
    _ => super.command(cmd),
  };
}

Finder _key(String id) => find.byKey(ValueKey(id));
Finder _inside(Type type, Finder finder) =>
    find.descendant(of: find.byType(type), matching: finder);
Finder _status(String label) =>
    _inside(FlintStatusBar, find.textContaining(label));
FlintComposer _composer(WidgetTester tester) =>
    tester.widget<FlintComposer>(find.byType(FlintComposer));

SessionController _load(WidgetTester tester, {bool streaming = false}) {
  final session = _composer(tester).session!;
  session.synchronize(
    HistoryPage(
      sessionId: session.feed.cursor.sessionId,
      turns: [
        HistoryTurn(
          number: 1,
          taskId: 'task',
          turnId: 'turn',
          userText: '给出示例',
          assistantText: streaming ? '' : _reply,
          askState: streaming ? AskState.streaming : AskState.answered,
          artifacts: const [],
        ),
      ],
    ),
  );
  session.setCaughtUp(true);
  return session;
}

void _emit(SessionController session, int seq, Payload payload) =>
    session.accept(
      EventDelta(
        eventId: 'event-$seq',
        sessionId: session.feed.cursor.sessionId,
        taskId: 'task',
        turnId: 'turn',
        sequence: WireU64('$seq'),
        timestamp: WireU64('$seq'),
        payload: payload,
      ),
    );

Future<void> _tap(WidgetTester tester, Finder item) async {
  await tester.tap(item, kind: PointerDeviceKind.mouse);
  await tester.pumpAndSettle();
  expect(tester.takeException(), isNull);
}

Future<void> _menu(WidgetTester tester, Finder target, String action) async {
  await tester.tap(
    target,
    kind: PointerDeviceKind.mouse,
    buttons: kSecondaryMouseButton,
  );
  await tester.pump();
  final menu = _key('flint-context-menu');
  expect(menu, findsOneWidget, reason: action);
  final row = find.descendant(of: menu, matching: find.text(action));
  expect(row.hitTestable(), findsOneWidget, reason: action);
  await _tap(tester, row);
  expect(menu, findsNothing);
}

Future<void> _escape(WidgetTester tester) async {
  await tester.sendKeyEvent(LogicalKeyboardKey.escape);
  await tester.pumpAndSettle();
}

Finder _edgeOf(Finder child) =>
    find.ancestor(of: child, matching: find.byType(FlintHairline)).first;

void _expectEdge(
  WidgetTester tester,
  Finder target,
  double radius,
  Color color,
) {
  final frame = _edgeOf(target);
  expect(tester.widget<FlintHairline>(frame).radius, radius);
  final paint = tester.widget<DecoratedBox>(
    find.descendant(of: frame, matching: find.byType(DecoratedBox)).first,
  );
  expect(paint.position, DecorationPosition.foreground);
  final decoration = paint.decoration as BoxDecoration;
  expect(decoration.border, Border.all(color: color));
  expect(decoration.borderRadius, BorderRadius.circular(radius));
}

// Read a straight edge, away from glyphs and the antialiased corner. This
// catches a border hidden behind the toolbar or painted twice.
Future<void> _checkPixels(WidgetTester tester, Color edge, Color fill) async {
  final card = _key('composer-card');
  final boundary = find
      .ancestor(of: card, matching: find.byType(RepaintBoundary))
      .first;
  final layer = tester.renderObject<RenderRepaintBoundary>(boundary);
  final origin = tester.getTopLeft(boundary);
  final rect = tester.getRect(card).shift(-origin);
  final width = layer.size.width.ceil();
  final pixels = await tester.runAsync(() async {
    final image = await layer.toImage();
    try {
      return (await image.toByteData())!.buffer.asUint8List();
    } finally {
      image.dispose();
    }
  });
  for (final y in [rect.top + 26, rect.bottom - 26]) {
    final base = (y.floor() * width + rect.left.round()) * 4;
    final background = y < rect.center.dy
        ? fill
        : FlintPalette.of(tester.element(card)).surface;
    for (final (x, expected) in [
      Color.alphaBlend(edge, background),
      background,
    ].indexed) {
      final pixel = base + x * 4;
      expect(pixels![pixel], closeTo(expected.r * 255, 1.5));
      expect(pixels[pixel + 1], pixels[pixel]);
      expect(pixels[pixel + 2], pixels[pixel]);
      expect(pixels[pixel + 3], 255);
    }
  }
}

void _checkSurface(WidgetTester tester) {
  expect(tester.takeException(), isNull);
  for (final element in find.byType(DecoratedBox).evaluate()) {
    final box = element.widget as DecoratedBox;
    if (box.decoration case final BoxDecoration d) {
      expect(d.boxShadow, isNull);
      expect(d.gradient, isNull);
      if (d.color case final color?) {
        expect(color.r, color.g);
        expect(color.g, color.b);
      }
      if (d.border case final border?) {
        expect(box.position, DecorationPosition.foreground);
        expect(border.isUniform, isTrue);
        expect(border.top.width, 1);
        final edge = element.findAncestorWidgetOfExactType<FlintHairline>();
        if (identical(edge?.child, box.child) && edge != null) {
          final palette = FlintPalette.of(element);
          expect(
            border.top.color,
            isIn([palette.hairline, palette.hairlineFocused]),
          );
          expect(d.borderRadius, BorderRadius.circular(edge.radius));
        } else {
          expect(
            element.findAncestorWidgetOfExactType<FlintFocusRing>(),
            isNotNull,
          );
        }
      }
    } else if (box.decoration case final ShapeDecoration d) {
      expect(d.shadows ?? [], isEmpty);
      expect(d.gradient, isNull);
    }
  }
  for (final material in tester.widgetList<Material>(find.byType(Material))) {
    expect(material.elevation, 0);
  }
  for (final region in tester.widgetList<MouseRegion>(
    find.byType(MouseRegion),
  )) {
    expect(region.cursor, isIn(allowedDesktopCursors));
  }
}

void main() {
  testWidgets('同一右键菜单贯穿工作区、线程、标题、提问、回复和代码，操作命中原始内容', (tester) async {
    final project = _Project();
    await project.mount(tester, size: const Size(1600, 960));
    await _menu(tester, _inside(FlintSidebar, find.text('工作台')), '在此项目新建对话');
    expect(_composer(tester).selectedWorkspace?.workspaceId, 7);
    await _menu(tester, _key('session-row-b'), '重命名');
    expect(_composer(tester).session, isNull);
    await _escape(tester);
    await project.select(tester, 'a');
    _load(tester);
    await tester.pumpAndSettle();
    final user = find.text('给出示例');
    final answer = find.text('结果如下');
    expect(tester.getTopLeft(user).dx, tester.getTopLeft(answer).dx);
    final prompt = tester.getRect(_key('prompt-1'));
    final card = tester.getRect(_key('composer-card'));
    expect(prompt.width, 800);
    expect(card.left, prompt.left);
    expect(card.right, prompt.right);
    final title = find.descendant(
      of: _key('top-bar-menu'),
      matching: find.text('会话 a'),
    );
    await _menu(tester, title, '重命名会话');
    expect(
      tester.widget<TextField>(_key('top-title-editor')).focusNode!.hasFocus,
      isTrue,
    );
    await _escape(tester);
    expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
    await _menu(tester, user, '引用');
    expect(_composer(tester).attachedQuotes.single.text, '给出示例');
    await _menu(tester, answer, '引用回复');
    expect(_composer(tester).attachedQuotes.last.text, _reply);
    await _menu(tester, find.text('final result = 42;'), '在检查器中打开');
    final inspector = tester.widget<FlintInspector>(
      find.byType(FlintInspector),
    );
    expect(inspector.openedFiles.single.text, 'final result = 42;');
    expect(inspector.tab, 5);
    _checkSurface(tester);
  });

  testWidgets('状态带拒收乱序分支，跟随当前会话的权限、连接、用量和费用', (tester) async {
    final project = _Project();
    await project.mount(tester);
    final slow = project.delayedStatus = Completer<DesktopReply>();
    await project.select(tester, 'a');
    project.delayedStatus = null;
    project.branch = 'release';
    await _menu(tester, _key('top-bar-menu'), '刷新工作区分支');
    slow.complete(const DesktopReplyWorkspaceStatus(branch: 'stale'));
    await tester.pumpAndSettle();
    expect(_status('工作台  /  release'), findsOneWidget);
    expect(_inside(FlintComposer, find.text('release')), findsNothing);
    expect(_status('stale'), findsNothing);
    await _tap(tester, _key('approval-mode-picker'));
    await _tap(tester, find.textContaining('自主执行 ·'));
    expect(_status('自主执行'), findsOneWidget);
    expect(_composer(tester).approvalMode, AgentMode.fullAuto);
    expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
    final session = _load(tester, streaming: true);
    _emit(
      session,
      1,
      const PayloadUsageUpdated(
        usage: Usage(
          requestId: 'req',
          provider: 'local',
          model: 'one',
          role: ModelRole.executor,
          confidence: Confidence.reported,
          contextUsed: 24000,
          contextLimit: 64000,
        ),
      ),
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 55));
    expect(_status('服务在线'), findsOneWidget);
    expect(_status('USD 0.037'), findsOneWidget);
    expect(_status('37.5%'), findsOneWidget);
    session.disconnected();
    await tester.pump();
    expect(_status('服务重连中'), findsOneWidget);
    expect(_status('USD 0.037'), findsNothing);
    await tester.tap(_key('session-row-b'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 55));
    expect(_composer(tester).session!.feed.cursor.sessionId, 'b');
    expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
    expect(_status('37.5%'), findsNothing);
    expect(_status('受控审批'), findsOneWidget);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('紧凑工作台首帧打开搜索，审批到达时锁定已打开的标题菜单', (tester) async {
    final project = _Project();
    await project.mount(tester, size: const Size(960, 640), textScale: 1.4);
    await project.select(tester, 'a');
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyK);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pump();
    expect(_key('search-palette-input').hitTestable(), findsOneWidget);
    await _escape(tester);
    expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
    await _tap(tester, _key('composer-model'));
    await _tap(tester, find.text('本地 · two'));
    expect(_composer(tester).selectedModel?.modelId, 'two');
    expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
    await _tap(tester, _key('inspector-toggle'));
    await _tap(tester, _key('inspector-tab-2'));
    await tester.tap(
      _key('top-bar-menu'),
      kind: PointerDeviceKind.mouse,
      buttons: kSecondaryMouseButton,
    );
    await tester.pump();
    expect(find.text('导出会话'), findsOneWidget);
    final session = _load(tester, streaming: true);
    _emit(
      session,
      1,
      const PayloadTaskStateChanged(state: TaskState.awaitingApproval),
    );
    _emit(
      session,
      2,
      const PayloadApprovalRequested(
        requestId: 'review',
        callId: 'change',
        operation: 'write_file',
        target: 'lib/answer.dart',
        arguments: [],
        impact: '更新工作区文件',
        risk: 'L3：将覆盖原文件',
      ),
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 55));
    final export = tester.widget<FlintButton>(
      find.widgetWithText(FlintButton, '导出会话'),
    );
    expect(export.onPressed, isNull);
    expect(export.disabledTooltip, isNotEmpty);
    _checkSurface(tester);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(_key('flint-context-menu'), findsNothing);
    expect(find.byType(FlintApprovalCard), findsNWidgets(2));
    expect(find.text('将覆盖原文件'), findsNWidgets(2));
    expect(find.textContaining(RegExp(r'\bL[1-3]\b')), findsNothing);
    expect(
      tester.widget<FlintPopoverMenu>(_key('approval-mode-picker')).onSelected,
      isNull,
    );
    _checkSurface(tester);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('工作台流式输出时，滚轮向上 1px 后不再跟随增量', (tester) async {
    final project = _Project();
    await project.mount(tester);
    await project.select(tester, 'a');
    final session = _load(tester, streaming: true);
    _emit(session, 1, PayloadTextDelta(text: '内容\n' * 80));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 100));
    await tester.pump();
    final list = _inside(FlintTranscript, find.byType(ListView)).first;
    final position = tester.widget<ListView>(list).controller!.position;
    expect(position.extentAfter, 0);
    await tester.sendEventToBinding(
      PointerScrollEvent(
        kind: PointerDeviceKind.mouse,
        position: tester.getCenter(list),
        scrollDelta: const Offset(0, -1),
      ),
    );
    await tester.pump();
    expect(position.extentAfter, closeTo(1, .01));
    final held = position.pixels;
    _emit(session, 2, PayloadTextDelta(text: '新增输出\n' * 12));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 100));
    expect(position.pixels, held);
    expect(position.extentAfter, greaterThan(100));
    expect(_key('transcript-jump'), findsOneWidget);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  for (final brightness in Brightness.values) {
    testWidgets('光缘只在独立交互面上绘制，聚焦不挤压布局 $brightness', (tester) async {
      final project = _Project();
      await project.mount(tester, brightness: brightness);
      await project.select(tester, 'a');
      _load(tester);
      await tester.pumpAndSettle();
      final card = _key('composer-card');
      final bounds = tester.getRect(card);
      final p = FlintPalette.of(tester.element(card));
      final dark = brightness == Brightness.dark;
      final channel = dark ? 255 : 0;
      expect(
        p.hairline,
        Color.fromRGBO(channel, channel, channel, dark ? 0.08 : 0.07),
      );
      expect(
        p.hairlineFocused,
        Color.fromRGBO(channel, channel, channel, dark ? 0.16 : 0.14),
      );
      expect(find.byType(FlintHairline), findsNWidgets(2));
      _expectEdge(tester, _key('code-toolbar'), 10, p.hairline);
      _expectEdge(tester, _key('code-body'), 10, p.hairline);
      final field = _composer(tester).focusNode;
      field.unfocus();
      await tester.pumpAndSettle();
      _expectEdge(tester, card, 16, p.hairline);
      await _checkPixels(tester, p.hairline, p.surface);
      field.requestFocus();
      await tester.pumpAndSettle();
      expect(tester.getRect(card), bounds);
      _expectEdge(tester, card, 16, p.hairlineFocused);
      await _checkPixels(tester, p.hairlineFocused, p.elevated);

      await _tap(tester, _key('composer-model'));
      final option = find.text('本地 · two');
      _expectEdge(tester, option, 12, p.hairlineFocused);
      final list = find
          .ancestor(of: option, matching: find.byType(ListView))
          .first;
      final frame = tester.getRect(_edgeOf(option));
      expect(tester.getRect(list).left - frame.left, 6);
      expect(tester.getRect(list).top - frame.top, 6);
      await _escape(tester);
      expect(field.hasPrimaryFocus, isTrue);
      await _tap(tester, find.byType(FlintUsageButton));
      _expectEdge(tester, _key('context-popover'), 14, p.hairlineFocused);
      await _escape(tester);
      expect(field.hasPrimaryFocus, isTrue);
      await _tap(tester, _key('global-search-toggle'));
      final input = _key('search-palette-input');
      _expectEdge(tester, input, 12, p.hairlineFocused);
      final palette = tester.getRect(_edgeOf(input));
      final close = tester.getRect(find.byTooltip('关闭 (Esc)'));
      expect(palette.right - close.right, 6);
      expect(close.top - palette.top, 6);
      expect(tester.getRect(_key('palette-row-0')).left - palette.left, 6);
      await _escape(tester);
      expect(field.hasPrimaryFocus, isTrue);
      _checkSurface(tester);
    });

    for (final size in const [
      Size(960, 640),
      Size(1280, 800),
      Size(1600, 960),
    ]) {
      for (final scale in [1.0, 1.4]) {
        testWidgets('四阶面块、全工作台和设置 $brightness $size 文字 $scale', (tester) async {
          final project = _Project();
          await project.mount(
            tester,
            brightness: brightness,
            size: size,
            textScale: scale,
          );
          final bar = find.byType(FlintStatusBar);
          final p = FlintPalette.of(tester.element(bar));
          final planes = [p.bg, p.sidebar, p.surface, p.elevated];
          for (final color in planes) {
            expect(color.a, 1);
            expect(color.r, color.g);
            expect(color.g, color.b);
          }
          for (var i = 1; i < planes.length; i++) {
            final delta = (planes[i].r - planes[i - 1].r) * 255;
            expect(
              delta,
              closeTo(brightness == Brightness.dark ? 12 : -12, .01),
            );
          }
          expect(
            tester.getRect(bar),
            Rect.fromLTWH(0, size.height - 26, size.width, 26),
          );
          _checkSurface(tester);
          await project.select(tester, 'a');
          _load(tester);
          await tester.pumpAndSettle();
          await _tap(tester, _key('global-search-toggle'));
          expect(find.byType(FlintSearchPalette), findsOneWidget);
          _checkSurface(tester);
          await _escape(tester);
          await _tap(tester, _key('top-shortcuts-toggle'));
          expect(find.byType(FlintShortcutsOverlay), findsOneWidget);
          _checkSurface(tester);
          await _escape(tester);
          expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
          await _tap(tester, _key('inspector-toggle'));
          for (final i in [0, 1, 2, 3, 4, 5, snapshotTab]) {
            final tab = _key('inspector-tab-$i');
            expect(tester.getSize(tab), const Size.square(32));
            await _tap(tester, tab);
            expect(
              tester.widget<FlintInspector>(find.byType(FlintInspector)).tab,
              i,
            );
            _checkSurface(tester);
          }
          await _tap(tester, _key('snapshot-first'));
          expect(_inside(FlintDiffView, find.text('--- a/x')), findsOneWidget);
          expect(_inside(FlintDiffView, find.text('+++ b/x')), findsOneWidget);
          _checkSurface(tester);
          await _tap(tester, find.text('设置'));
          expect(find.byType(FlintSettings), findsOneWidget);
          _checkSurface(tester);
          for (final label in [
            '模型与费率',
            '编排与路由',
            'MCP 服务',
            '常规与快捷键',
            '工作区运行环境',
            '预算与上下文',
            '项目验证',
            '常用提示模板',
          ]) {
            final target = _inside(FlintPillTabs, find.text(label));
            await tester.ensureVisible(target);
            await _tap(tester, target);
            _checkSurface(tester);
          }
          await _tap(tester, find.widgetWithText(FlintButton, '应用更新'));
          _checkSurface(tester);
          await _escape(tester);
          expect(_composer(tester).focusNode.hasPrimaryFocus, isTrue);
        });
      }
    }
  }
}
