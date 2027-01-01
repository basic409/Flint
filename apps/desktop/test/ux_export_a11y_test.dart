import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/session_export.dart';
import 'package:flint/ui/sidebar.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart' hide StepState;

SessionController _session() {
  final session = SessionController(
    '会话',
    SessionFeed(HistoryPipe.desktop, SessionCursor(sessionId: 'sample')),
  );
  addTearDown(session.dispose);
  return session;
}

HistoryTurn _turn(int number) => HistoryTurn(
  number: number,
  userText: '问题 $number',
  assistantText: '回答 $number',
  taskId: 'task-$number',
  turnId: 'turn-$number',
  artifacts: const [],
);

void _event(SessionController session, int number, Payload payload) {
  session.accept(
    EventDelta(
      eventId: 'e',
      sessionId: 'sample',
      taskId: 'task-$number',
      turnId: 'turn-$number',
      sequence: WireU64('1'),
      timestamp: WireU64('1'),
      payload: payload,
    ),
  );
}

DesktopReplyExported _page({String? answer, String title = '计划 👩‍💻'}) =>
    DesktopReplyExported(
      through: 1,
      content: jsonEncode({
        'session_id': 'sample',
        'title': title,
        'usage': {'debug': '隐藏元数据'},
        'turns': [
          {
            'turn_no': 1,
            'user': '如何开始？',
            'assistant':
                answer ?? '## 步骤\n**运行** `示例`\n```dart\n  print(1 < 2);\n```',
            'tools': [
              {'kind': 'Tool', 'summary': '隐藏工具正文'},
              {'kind': 'Diff', 'summary': '隐藏补丁'},
            ],
          },
        ],
      }),
    );

Widget _host(Widget child, Brightness brightness) => MaterialApp(
  theme: buildFlintTheme(brightness),
  builder: (context, child) => MediaQuery(
    data: MediaQuery.of(context).copyWith(disableAnimations: true),
    child: child!,
  ),
  home: Scaffold(body: child),
);

Widget _dialog({
  Future<DesktopReply> Function(DesktopCommand)? command,
  Future<String?> Function()? pickDirectory,
}) => Builder(
  builder: (context) => FlintButton(
    label: '打开',
    onPressed: () => showSessionExportDialog(
      context: context,
      sessionId: 'sample',
      command: command ?? (_) async => _page(),
      pickDirectory: pickDirectory ?? () async => null,
    ),
  ),
);

void _checkControls(WidgetTester tester) {
  for (final button in tester.widgetList<FlintButton>(
    find.byType(FlintButton),
  )) {
    if (button.label != null) continue;
    expect(button.tooltip?.trim(), isNotEmpty);
    final control = find.byWidget(button);
    expect(
      find.descendant(of: control, matching: find.byTooltip(button.tooltip!)),
      findsOneWidget,
    );
    expect(
      tester.getSemantics(
        find.descendant(of: control, matching: find.byType(TextButton)),
      ),
      isSemantics(
        label: button.tooltip,
        isButton: true,
        hasTapAction: button.onPressed != null,
      ),
    );
  }
  for (final box in tester.widgetList<DecoratedBox>(
    find.byType(DecoratedBox),
  )) {
    if (box.decoration case final BoxDecoration decoration) {
      expect(decoration.boxShadow, isNull);
      expect(decoration.gradient, isNull);
    }
  }
  for (final region in tester.widgetList<MouseRegion>(
    find.byType(MouseRegion),
  )) {
    expect(region.cursor, isNot(SystemMouseCursors.forbidden));
  }
}

Finder _ring(Color color) => find.byWidgetPredicate(
  (w) =>
      w is DecoratedBox &&
      w.position == DecorationPosition.foreground &&
      w.decoration is BoxDecoration &&
      (w.decoration as BoxDecoration).border == Border.all(color: color),
);

Future<void> _key(WidgetTester tester, LogicalKeyboardKey key) async {
  await tester.sendKeyEvent(key);
  await tester.pumpAndSettle();
}

void main() {
  test('两种格式和所有摘要组合只使用公开内容，保留代码缩进', () async {
    final session = _session()
      ..synchronize(HistoryPage(sessionId: 'sample', turns: [_turn(1)]));
    _event(session, 1, const PayloadThinkingDelta(text: '思考原文'));
    final exporter = await SessionExporter.load(
      sessionId: 'sample',
      session: session,
      command: (cmd) async {
        expect((cmd as DesktopCommandExportSession).format, ExportFormat.json);
        return _page();
      },
    );
    expect(exporter.format(), startsWith('# 计划 👩‍💻\n\n## 第 1 轮\n\n### 用户'));
    expect(exporter.format(), isNot(contains('摘要')));
    for (final format in SessionExportFormat.values) {
      for (final tools in [false, true]) {
        for (final thinking in [false, true]) {
          final text = exporter.format(
            format: format,
            includeTools: tools,
            includeThinking: thinking,
          );
          final markdown = format == SessionExportFormat.markdown;
          expect(text.contains('工具活动摘要'), tools);
          expect(text.contains('调用工具 1 次，记录文件变更 1 项'), tools);
          expect(text.contains('<details>'), tools && markdown);
          expect(text.contains('</details>'), tools && markdown);
          expect(text.contains('思考过程摘要：1 次思考，共 4 个字符'), thinking);
          expect(text, contains('  print(1 < 2);'));
          expect(text, isNot(contains(RegExp('隐藏|思考原文|sample|task-1|turn-1'))));
          if (markdown) {
            expect(text, contains('### 助手\n\n## 步骤\n**运行** `示例`\n```dart'));
          } else {
            expect(text, contains('助手：\n步骤\n运行 示例'));
            expect(text, isNot(contains(RegExp(r'[#`*]|<details>'))));
          }
        }
      }
    }
  });

  test('标题和正文过滤调试对象、内部状态及控制字符，未闭合的代码块不会吞掉后文', () async {
    final exporter = await SessionExporter.load(
      sessionId: 'sample',
      command: (_) async => _page(
        title: "测试\nInstance of 'HistoryTurn'",
        answer:
            'TaskState.running AskState.failed PayloadError BudgetExceeded\u0000\n'
            'ask_failed ask_timeout error_code=unavailable\n'
            '![图片](example.png) <img>\n```text\n代码',
      ),
    );
    for (final format in SessionExportFormat.values) {
      final text = exporter.format(format: format);
      expect(
        text,
        isNot(
          contains(
            RegExp(
              'Instance|HistoryTurn|TaskState|AskState|PayloadError|BudgetExceeded|ask_|error_code|unavailable|\u0000',
            ),
          ),
        ),
      );
      expect(text, contains('代码'));
    }
    expect(exporter.format(), endsWith('代码\n```\n'));
    expect(exporter.format(), isNot(contains('![')));
    expect(exporter.format(), isNot(contains('<img>')));
  });

  test('空会话与无效分页不会泄露原始回复或输出半份会话', () async {
    final empty = await SessionExporter.load(
      sessionId: 'sample',
      command: (_) async => const DesktopReplyExported(
        through: 0,
        content: '{"session_id":"sample","title":"","turns":[]}',
      ),
    );
    expect(empty.format(), '# 未命名会话\n');
    for (final through in [2, 3]) {
      var calls = 0;
      await expectLater(
        SessionExporter.load(
          sessionId: 'sample',
          command: (cmd) async {
            if (++calls == 1) {
              return const DesktopReplyExported(
                through: 2,
                nextAfter: 1,
                content:
                    '{"session_id":"sample","title":"标题","turns":['
                    '{"turn_no":1,"user":"问题","assistant":"回复","tools":[]}',
              );
            }
            expect((cmd as DesktopCommandContinueExport).after, 1);
            expect(cmd.through, 2);
            return DesktopReplyExported(
              through: through,
              nextAfter: 1,
              content: ',{"turn_no":1,"user":"问题","assistant":"回复","tools":[]}',
            );
          },
        ),
        throwsFormatException,
      );
      expect(calls, 2);
    }
  });

  test('两种格式写入与预览同源的完整文件，重复保存不覆盖', () async {
    final root = await Directory('build').create();
    final directory = await root.createTemp('session-export-');
    addTearDown(() async {
      await for (final entry in directory.list()) {
        await entry.delete();
      }
      await directory.delete();
    });
    final exporter = await SessionExporter.load(
      sessionId: 'sample',
      command: (_) async => _page(title: '计划/进度', answer: '完整答复' * 2000),
    );
    final names = <String>{};
    for (final format in SessionExportFormat.values) {
      for (final tools in [false, true]) {
        final text = exporter.format(format: format, includeTools: tools);
        final name = await format.save(directory, text);
        expect(names.add(name), isTrue);
        expect(
          name,
          endsWith(format == SessionExportFormat.markdown ? '.md' : '.txt'),
        );
        expect(name, isNot(contains('计划')));
        expect(
          await File.fromUri(directory.uri.resolve(name)).readAsString(),
          text,
        );
      }
    }
    expect(await directory.list().length, 4);
  });

  testWidgets('关闭弹窗后不再请求后续页', (tester) async {
    final first = Completer<DesktopReply>();
    var calls = 0;
    await tester.pumpWidget(
      _host(
        _dialog(
          command: (_) {
            calls++;
            return first.future;
          },
        ),
        Brightness.dark,
      ),
    );
    await tester.tap(find.text('打开'));
    await tester.pumpAndSettle();
    expect(find.text('正在读取会话…'), findsOneWidget);
    await _key(tester, LogicalKeyboardKey.escape);
    first.complete(
      const DesktopReplyExported(
        through: 2,
        nextAfter: 1,
        content:
            '{"session_id":"sample","title":"标题","turns":['
            '{"turn_no":1,"user":"问题","assistant":"回复","tools":[]}',
      ),
    );
    await tester.pumpAndSettle();
    expect(calls, 1);
    expect(find.text('导出会话'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('读取失败可重试，长会话只预览开头片段', (tester) async {
    var attempts = 0;
    await tester.pumpWidget(
      _host(
        _dialog(
          command: (_) async {
            if (++attempts == 1) throw const FormatException('PayloadError');
            return _page(answer: '很长的答复' * 1000);
          },
        ),
        Brightness.light,
      ),
    );
    await tester.tap(find.text('打开'));
    await tester.pumpAndSettle();
    expect(find.textContaining('无法读取会话'), findsOneWidget);
    expect(find.textContaining('PayloadError'), findsNothing);
    expect(find.text('复制到剪贴板'), findsNothing);
    await tester.tap(find.text('重试'));
    await tester.pumpAndSettle();
    final preview = tester
        .widget<Text>(find.byKey(const ValueKey('session-export-preview')))
        .data!;
    expect(preview.characters.length, 481);
    expect(preview, endsWith('…'));
    await _key(tester, LogicalKeyboardKey.escape);
    expect(find.text('导出会话'), findsNothing);
  });

  for (final brightness in Brightness.values) {
    final p = brightness == Brightness.light
        ? FlintPalette.light
        : FlintPalette.dark;
    testWidgets('导出弹窗预览、复制、切换及取消保存 $brightness', (tester) async {
      await tester.binding.setSurfaceSize(const Size(360, 720));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      String? clipboard;
      final messenger = tester.binding.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method == 'Clipboard.setData') {
          clipboard = (call.arguments as Map)['text'] as String;
        }
        return null;
      });
      addTearDown(
        () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
      );
      var saves = 0;
      var reads = 0;
      await tester.pumpWidget(
        _host(
          _dialog(
            command: (_) async {
              reads++;
              return _page();
            },
            pickDirectory: () async {
              saves++;
              return null;
            },
          ),
          brightness,
        ),
      );
      await tester.tap(find.text('打开'));
      await tester.pumpAndSettle();
      _checkControls(tester);
      String preview() => tester
          .widget<Text>(find.byKey(const ValueKey('session-export-preview')))
          .data!;
      expect(clipboard, isNull);
      expect(
        find.text('内容预览 · 共 ${preview().characters.length} 个字符'),
        findsOneWidget,
      );
      for (final toggle in tester.widgetList<FlintSwitch>(
        find.byType(FlintSwitch),
      )) {
        expect(toggle.value, isFalse);
      }
      await tester.tap(find.text('复制到剪贴板'));
      await tester.pumpAndSettle();
      expect(clipboard, preview());
      expect(find.text('已复制 Markdown'), findsOneWidget);
      await tester.tap(find.text('纯文本'));
      await tester.pumpAndSettle();
      expect(find.text('已复制 Markdown'), findsNothing);
      expect(preview(), isNot(contains('```')));
      await tester.tap(find.text('包含工具活动摘要'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('包含思考过程摘要'));
      await tester.pumpAndSettle();
      expect(find.textContaining('没有可统计的思考记录'), findsOneWidget);
      expect(preview(), contains('工具活动摘要'));
      expect(
        find.text('内容预览 · 共 ${preview().characters.length} 个字符'),
        findsOneWidget,
      );
      await tester.tap(find.text('复制到剪贴板'));
      await tester.pumpAndSettle();
      expect(clipboard, preview());
      expect(find.text('已复制纯文本'), findsOneWidget);
      await tester.tap(find.text('保存到文件夹'));
      await tester.pumpAndSettle();
      expect(saves, 1);
      expect(reads, 1);
      expect(find.textContaining('已保存为'), findsNothing);
      expect(tester.takeException(), isNull);
    });

    testWidgets('按钮和输入框只在键盘导航时显示 1px 焦点框 $brightness', (tester) async {
      final input = TextEditingController();
      final focus = FocusNode();
      addTearDown(input.dispose);
      addTearDown(focus.dispose);
      await tester.pumpWidget(
        _host(
          Column(
            children: [
              FlintButton(
                icon: FlintGlyph.copy,
                tooltip: '复制内容',
                onPressed: () {},
              ),
              FlintField(
                controller: input,
                focusNode: focus,
                hint: '搜索',
                clearable: true,
              ),
              const FlintButton(
                icon: FlintGlyph.close,
                tooltip: '关闭',
                onPressed: null,
              ),
            ],
          ),
          brightness,
        ),
      );
      _checkControls(tester);
      final ring = _ring(p.fg);
      expect(ring, findsNothing);
      await _key(tester, LogicalKeyboardKey.tab);
      expect(
        find.descendant(of: find.byType(FlintButton).first, matching: ring),
        findsOneWidget,
      );
      final field = find.byType(FlintField);
      final bounds = tester.getRect(field);
      await _key(tester, LogicalKeyboardKey.tab);
      expect(focus.hasFocus, isTrue);
      expect(find.descendant(of: field, matching: ring), findsOneWidget);
      expect(tester.getRect(field), bounds);
      await tester.tap(field, kind: PointerDeviceKind.mouse);
      await tester.pumpAndSettle();
      expect(focus.hasFocus, isTrue);
      expect(ring, findsNothing);
      await tester.enterText(field, '测试');
      await tester.pumpAndSettle();
      _checkControls(tester);
      await _key(tester, LogicalKeyboardKey.tab);
      expect(ring, findsOneWidget);
      expect(
        find.ancestor(of: find.byTooltip('清空搜索'), matching: ring),
        findsOneWidget,
      );
      await _key(tester, LogicalKeyboardKey.enter);
      expect(input.text, isEmpty);
      expect(focus.hasPrimaryFocus, isTrue);
      await tester.tap(find.byTooltip('复制内容'), kind: PointerDeviceKind.mouse);
      await tester.pumpAndSettle();
      expect(ring, findsNothing);
    }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

    testWidgets('会话列表键盘选择、方向键与操作菜单 $brightness', (tester) async {
      final search = TextEditingController();
      final focus = FocusNode();
      addTearDown(search.dispose);
      addTearDown(focus.dispose);
      ChatSession? selected;
      ChatSession? exported;
      final sessions = [
        for (var n = 1; n <= 2; n++)
          ChatSession(sessionId: '$n', label: '会话 $n', after: WireU64('0')),
      ];
      await tester.pumpWidget(
        _host(
          SizedBox(
            width: 250,
            child: FlintSidebar(
              workspaces: const [],
              sessions: sessions,
              selectedSessionId: '1',
              pendingSessionIds: const {},
              searchController: search,
              searchFocus: focus,
              hasMoreSessions: false,
              loadingMore: false,
              dark: brightness == Brightness.dark,
              onNewSession: () {},
              onSelectSession: (s) => selected = s,
              onAddWorkspace: () {},
              onLoadMore: () {},
              onOpenSettings: () {},
              onToggleTheme: () {},
              onPinSession: (_, _) {},
              onExportSession: (s) => exported = s,
            ),
          ),
          brightness,
        ),
      );
      await tester.pumpAndSettle();
      _checkControls(tester);
      focus.requestFocus();
      await tester.pumpAndSettle();
      await _key(tester, LogicalKeyboardKey.tab);
      expect(
        find.ancestor(of: find.text('自由对话'), matching: _ring(p.fg)),
        findsOneWidget,
      );
      await _key(tester, LogicalKeyboardKey.arrowLeft);
      expect(find.text('会话 1'), findsNothing);
      await _key(tester, LogicalKeyboardKey.arrowRight);
      await _key(tester, LogicalKeyboardKey.tab);
      expect(
        find.ancestor(of: find.text('会话 1'), matching: _ring(p.fg)),
        findsOneWidget,
      );
      await _key(tester, LogicalKeyboardKey.arrowDown);
      expect(
        find.ancestor(of: find.text('会话 2'), matching: _ring(p.fg)),
        findsOneWidget,
      );
      await _key(tester, LogicalKeyboardKey.enter);
      expect(selected, sessions.last);
      await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
      await _key(tester, LogicalKeyboardKey.f10);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
      expect(find.text('导出会话'), findsOneWidget);
      await _key(tester, LogicalKeyboardKey.arrowDown);
      expect(
        find.ancestor(of: find.text('导出会话'), matching: _ring(p.fg)),
        findsOneWidget,
      );
      await _key(tester, LogicalKeyboardKey.escape);
      expect(find.text('导出会话'), findsNothing);
      expect(
        find.ancestor(of: find.text('会话 2'), matching: _ring(p.fg)),
        findsOneWidget,
      );
      await _key(tester, LogicalKeyboardKey.contextMenu);
      await _key(tester, LogicalKeyboardKey.arrowDown);
      await _key(tester, LogicalKeyboardKey.enter);
      expect(exported, sessions.last);
      await tester.tap(find.text('会话 1'), kind: PointerDeviceKind.mouse);
      await tester.pumpAndSettle();
      expect(_ring(p.fg), findsNothing);
      expect(selected, sessions.first);
    }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

    testWidgets('窄屏断连、加载失败与减少动画下的未读跳转 $brightness', (tester) async {
      final session = _session();
      var retries = 0;
      await tester.pumpWidget(
        _host(
          SizedBox(
            width: 170,
            height: 360,
            child: FlintTranscript(
              session: session,
              bottomPadding: 0,
              onReload: () => retries++,
            ),
          ),
          brightness,
        ),
      );
      expect(find.text('正在加载会话…'), findsOneWidget);
      session.disconnected();
      await tester.pumpAndSettle();
      expect(find.textContaining('正在重新连接'), findsOneWidget);
      session.status = SessionStatus.failed;
      await tester.pumpWidget(
        _host(
          SizedBox(
            width: 170,
            height: 360,
            child: FlintTranscript(
              session: session,
              bottomPadding: 0,
              onReload: () => retries++,
            ),
          ),
          brightness,
        ),
      );
      await tester.tap(find.text('重试'));
      expect(retries, 1);
      session.synchronize(
        HistoryPage(
          sessionId: 'sample',
          turns: [for (var i = 30; i > 0; i--) _turn(i)],
        ),
      );
      session.pageFailed = true;
      await tester.pumpAndSettle();
      final position = tester
          .widget<ListView>(find.byType(ListView).first)
          .controller!
          .position;
      position.jumpTo(0);
      await tester.pumpAndSettle();
      final error = find.text('历史记录加载失败');
      expect(tester.widget<Text>(error).style!.color, p.fg);
      expect(find.byTooltip('回到底部'), findsOneWidget);
      _event(session, 30, const PayloadTextDelta(text: '新内容'));
      await tester.pumpAndSettle();
      expect(find.bySemanticsLabel('有新消息'), findsOneWidget);
      _checkControls(tester);
      final contrast =
          (p.muted.computeLuminance() + .05) /
          (p.elevated.computeLuminance() + .05);
      expect(contrast > 1 ? contrast : 1 / contrast, greaterThanOrEqualTo(4.5));
      expect(tester.binding.transientCallbackCount, 0);
      await tester.tap(find.byTooltip('回到底部'));
      await tester.pump();
      expect(position.extentAfter, 0);
      expect(find.byTooltip('回到底部'), findsNothing);
      expect(tester.takeException(), isNull);
    });
  }
}
