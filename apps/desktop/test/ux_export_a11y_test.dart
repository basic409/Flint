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

import 'visual_matchers.dart';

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

DesktopReplyExported _page({
  String? answer,
  String question = '如何开始？',
  String title = '计划 👩‍💻',
  Map<String, Object?>? goal,
}) => DesktopReplyExported(
  through: 1,
  content: jsonEncode({
    'session_id': 'sample',
    'title': title,
    'goal': ?goal,
    'usage': {'debug': '隐藏元数据'},
    'turns': [
      {
        'turn_no': 1,
        'user': question,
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

Widget _host(Widget child, Brightness brightness, {bool reduced = true}) =>
    MaterialApp(
      theme: buildFlintTheme(brightness),
      builder: (context, child) => MediaQuery(
        data: MediaQuery.of(context).copyWith(disableAnimations: reduced),
        child: child!,
      ),
      home: Scaffold(body: child),
    );

Widget _dialog({
  Future<DesktopReply> Function(DesktopCommand)? command,
  Future<String?> Function()? pickDirectory,
  ValueNotifier<ChatSession?>? activeSession,
  SessionController? session,
}) => Builder(
  builder: (context) => FlintButton(
    label: '打开',
    onPressed: () => showSessionExportDialog(
      context: context,
      sessionId: 'sample',
      command: command ?? (_) async => _page(),
      session: session,
      activeSession: activeSession,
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
    expect(region.cursor, isDesktopCursor);
  }
}

Future<void> _key(WidgetTester tester, LogicalKeyboardKey key) async {
  await tester.sendKeyEvent(key);
  await tester.pumpAndSettle();
}

String _stats(String text) =>
    '${text.characters.length} 个字符 · ${const LineSplitter().convert(text).length} 行';

// Large exports use real isolates, which run independently of the fake clock.
Future<void> _waitFor(WidgetTester tester, Finder target) async {
  for (var i = 0; i < 200 && target.evaluate().isEmpty; i++) {
    await tester.runAsync(
      () => Future<void>.delayed(const Duration(milliseconds: 10)),
    );
    await tester.pump();
  }
  expect(target, findsOneWidget);
  await tester.pumpAndSettle();
}

void main() {
  const checklist = [
    {'text': '离线验证', 'done': true},
    {'text': '核对变更', 'done': false},
  ];
  const goal = {
    'objective': '交付工作台',
    'status': 'active',
    'criteria': checklist,
  };

  test('仅有目标的会话也可导出，三种格式均按开关保存且不生成虚构轮次', () async {
    final directory = await Directory('build').createTemp('export-goal-');
    addTearDown(() => directory.delete(recursive: true));
    final exporter = await SessionExporter.load(
      sessionId: 'sample',
      command: (_) async => DesktopReplyExported(
        through: 0,
        content: jsonEncode({
          'session_id': 'sample',
          'title': '草稿',
          'goal': {...goal, 'status': 'completed'},
          'turns': [],
        }),
      ),
    );
    expect(exporter.hasGoal, isTrue);
    for (final format in SessionExportFormat.values) {
      final md = format == SessionExportFormat.markdown;
      for (final include in [true, false]) {
        final body = exporter.format(format: format, includeGoal: include);
        final name = await exporter.save(
          directory,
          format: format,
          includeGoal: include,
        );
        expect(
          await File.fromUri(directory.uri.resolve(name)).readAsString(),
          body,
        );
        if (format == SessionExportFormat.json) {
          expect(jsonDecode(body), {
            'title': '草稿',
            if (include) 'goal': {...goal, 'status': 'completed'},
            'turns': [],
          });
          continue;
        }
        if (!include) {
          expect(body, md ? '# 草稿\n' : '草稿\n');
          continue;
        }
        expect(body, contains(md ? '## 会话目标' : '\n会话目标'));
        expect(body, contains('目标（已完成）：交付工作台'));
        expect(body, contains('验收进度：1 / 2'));
        expect(body, endsWith('- [x] 离线验证\n- [ ] 核对变更\n'));
        expect(body, isNot(contains('第 1 轮')));
      }
    }
  });

  test('目标和清单只作单行文本，伪造的轮次、勾选项、围栏和链接不会改写导出结构', () async {
    final exporter = await SessionExporter.load(
      sessionId: 'sample',
      command: (_) async => _page(
        goal: {
          ...goal,
          'objective':
              '交付\r\n## 第 9 轮\u2028- [x] 伪造\u202e\u0000\u061c'
              '\n</details><img>![图](file) ``` [链接](url) &lt;tag&gt;',
          'criteria': [
            {'text': '检查\u2029助手：\n- [ ] 伪造\n~~~\u2067', 'done': false},
            {
              'text': '记录 /home/sample/hidden PayloadError [redacted sensitive output]',
              'done': true,
            },
          ],
        },
        answer: '真实答复',
      ),
    );
    for (final format in SessionExportFormat.values) {
      final text = exporter.format(format: format);
      final lines = const LineSplitter().convert(text);
      if (format == SessionExportFormat.json) {
        final data = jsonDecode(text) as Map;
        expect(data['goal']['criteria'], hasLength(2));
        expect(data['turns'], hasLength(1));
        expect(data['turns'][0]['assistant'], '真实答复');
      } else {
        expect(lines.where((l) => l.startsWith('- [')), hasLength(2));
        expect(lines.where((l) => l.endsWith('轮')), hasLength(1));
        expect(lines.where((l) => l.startsWith('目标（')), hasLength(1));
        expect(text, endsWith('真实答复\n'));
      }
      expect(text, contains('（已隐藏路径）'));
      expect(text, contains('（敏感内容已隐藏）'));
      expect(
        text,
        isNot(
          contains(
            RegExp(
              r'PayloadError|hidden|[\u0000\u061c\u2028\u2029\u202e\u2067]',
            ),
          ),
        ),
      );
      if (format == SessionExportFormat.markdown) {
        expect(text, isNot(contains(RegExp(r'<|!\[|\]\(|```|~~~|&lt;'))));
      }
      expect(
        exporter.format(format: format, includeGoal: false),
        isNot(contains('伪造')),
      );
    }
  });

  test('无清单目标不显示虚假进度，损坏的勾选值不会被当成已完成', () async {
    Future<SessionExporter> load(List<Object?> items) => SessionExporter.load(
      sessionId: 'sample',
      command: (_) async => _page(goal: {...goal, 'criteria': items}),
    );
    final body = (await load([])).format();
    expect(body, contains('交付工作台'));
    expect(body, isNot(contains('验收进度')));
    await expectLater(
      load([
        {'text': '检查', 'done': 'false'},
      ]),
      throwsFormatException,
    );
  });

  testWidgets('目标开关默认开启，窄窗键盘切换与宽窗预览、剪贴板同步', (tester) async {
    await tester.binding.setSurfaceSize(const Size(320, 540));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    String? copied;
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') {
        copied = (call.arguments as Map)['text'] as String;
      }
      return null;
    });
    addTearDown(
      () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
    );
    await tester.pumpWidget(
      _host(_dialog(command: (_) async => _page(goal: goal)), Brightness.light),
    );
    await tester.tap(find.text('打开'));
    await tester.pumpAndSettle();
    String preview() => tester
        .widget<Text>(find.byKey(const ValueKey('session-export-preview')))
        .data!;
    final option = find.text('包含会话目标与验收进度');
    expect(option, findsOneWidget);
    expect(
      tester.widget<FlintSwitch>(find.byType(FlintSwitch).first).value,
      isTrue,
    );
    expect(preview(), contains('## 会话目标'));
    expect(preview(), contains('- [x] 离线验证\n- [ ] 核对变更'));
    _checkControls(tester);
    final focused = find.descendant(
      of: find.byType(FlintSwitch).first,
      matching: keyboardHighlight(FlintPalette.light.bg),
    );
    // A scrollable dialog can have an extra tab stop for the viewport.
    for (var i = 0; i < 5 && focused.evaluate().isEmpty; i++) {
      await _key(tester, LogicalKeyboardKey.tab);
    }
    expect(focused, findsOneWidget);
    await _key(tester, LogicalKeyboardKey.space);
    expect(preview(), isNot(contains('验收进度')));
    await tester.binding.setSurfaceSize(const Size(1280, 820));
    await tester.pumpAndSettle();
    await tester.tap(find.text('纯文本'));
    await tester.pumpAndSettle();
    for (final include in [false, true]) {
      if (include) {
        await tester.tap(option);
        await tester.pumpAndSettle();
      }
      await tester.tap(find.text('复制到剪贴板'));
      await tester.pumpAndSettle();
      expect(copied, preview());
      expect(copied!.contains('交付工作台'), include);
      expect(copied!.contains('验收进度：1 / 2'), include);
      expect(copied!, isNot(contains('##')));
      expect(find.text(_stats(preview())), findsOneWidget);
    }
    expect(tester.takeException(), isNull);
  }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

  test('三种格式和所有摘要组合只使用公开内容，保留代码缩进', () async {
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
          if (format == SessionExportFormat.json) {
            expect(jsonDecode(text), {
              'title': '计划 👩‍💻',
              'turns': [
                {
                  'turn_no': 1,
                  'user': '如何开始？',
                  'assistant':
                      '## 步骤\n**运行** `示例`\n```dart\n  print(1 < 2);\n```',
                  if (tools) 'tool_summary': {'calls': 1, 'file_changes': 1},
                  if (thinking)
                    'thinking_summary': {'count': 1, 'characters': 4},
                },
              ],
            });
            continue;
          }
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

  test('伪围栏、HTML 和图片不能跨越消息边界或改写工具摘要', () async {
    final exporter = await SessionExporter.load(
      sessionId: 'sample',
      command: (_) async => _page(
        title: '<details>![_](title)',
        question:
            '```inline```\n</details><img>![图](image)\n'
            '````html\n```\n  print(1 < 2);\n````\n'
            '~~~text\r\n未闭合',
        answer: '正文 <summary>内容</summary>\n```dart\nfoo();\n```',
      ),
    );
    final md = exporter.format(includeTools: true);
    expect('<details>'.allMatches(md), hasLength(1));
    expect('</details>'.allMatches(md), hasLength(1));
    expect('<summary>'.allMatches(md), hasLength(1));
    expect(md, isNot(contains('<img>')));
    expect(md, isNot(contains('![')));
    expect(md, contains('````html\n```\n  print(1 < 2);\n````'));
    expect(md, contains('未闭合\n~~~\n\n<details>'));
    expect(md, contains('</details>\n\n### 助手\n\n正文 &lt;summary>'));
    final plain = exporter.format(
      format: SessionExportFormat.plainText,
      includeTools: true,
    );
    expect(plain, contains('inline'));
    expect(plain, contains('```\n  print(1 < 2);'));
    expect(plain, contains('未闭合\n\n工具活动摘要'));
  });

  test('保留普通代码、运算符和字符串边界，隐藏调试对象及本机路径', () async {
    const code =
        '  status_code = 200\n  def __init__(self):\n    return a * b * c';
    final exporter = await SessionExporter.load(
      sessionId: 'sample',
      command: (_) async => _page(
        question: 'SessionFeed SessionCursor HistoryPipe HistoryBodyInline BackendErrorRejected\u202e',
        answer:
            '使用 `__init__`\n```py\n$code\n'
            '  print("/home/sample/data")\n  print(\'PayloadError\')\n'
            r'''  print('D:\project files\local.txt')'''
            '\n  print("error_code=unavailable")\n```',
      ),
    );
    for (final format in SessionExportFormat.values) {
      final output = exporter.format(format: format);
      final text = format == SessionExportFormat.json
          ? jsonDecode(output)['turns'][0]['assistant'] as String
          : output;
      expect(text, contains(code));
      expect(text, contains('__init__'));
      expect(text, contains('print("（已隐藏路径）")'));
      expect(text, contains("print('（已隐藏路径）')"));
      expect(text, contains('print("（已隐藏）")'));
      expect(text, isNot(contains('local.txt')));
      expect(text, isNot(contains('unavailable')));
      expect(
        text,
        isNot(
          contains(
            RegExp(
              'SessionFeed|SessionCursor|HistoryPipe|HistoryBody|BackendError|PayloadError|\u202e',
            ),
          ),
        ),
      );
    }
    expect(
      exporter.format(format: SessionExportFormat.plainText),
      contains('使用 __init__'),
    );
  });

  test('空白消息不产生孤立角色或轮次，仍可单独导出工具摘要', () async {
    final exporter = await SessionExporter.load(
      sessionId: 'sample',
      command: (_) async =>
          _page(title: '\r\n', question: '\t\n ', answer: '\u0000'),
    );
    expect(exporter.format(), '# 未命名会话\n');
    final text = exporter.format(includeTools: true);
    expect(text, contains('## 第 1 轮'));
    expect(text, contains('<details>'));
    expect(text, isNot(contains('###')));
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
    for (final content in [
      '{"session_id":"sample","title":"原始内容","turns":[',
      '{"session_id":"other","title":"原始内容","turns":[]}',
      '{"session_id":"sample","title":"原始内容","turns":[{}]}',
    ]) {
      await expectLater(
        SessionExporter.load(
          sessionId: 'sample',
          command: (_) async =>
              DesktopReplyExported(through: 1, content: content),
        ),
        throwsA(
          isA<FormatException>().having((e) => e.source, 'source', isNull),
        ),
      );
    }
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

  test('三种格式写入与预览同源的完整文件，重复保存不覆盖', () async {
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
        expect(name, endsWith('.${format.extension}'));
        expect(name, isNot(contains('计划')));
        expect(
          await File.fromUri(directory.uri.resolve(name)).readAsString(),
          text,
        );
      }
    }
    expect(await directory.list().length, 6);
  });

  test('长单行和跨块多行会话分批写入，保留末尾内容和代码围栏', () async {
    final directory = await Directory('build').createTemp('session-chunks-');
    addTearDown(() async {
      await for (final entry in directory.list()) {
        await entry.delete();
      }
      await directory.delete();
    });
    final line = 'a[b](' * 16000;
    final body = '  👩‍💻 * x * y\n' * 12000;
    final exporter = await SessionExporter.load(
      sessionId: 'sample',
      command: (_) async => _page(question: line, answer: '```text\n$body末行'),
    );
    for (final format in SessionExportFormat.values) {
      final name = await exporter.save(
        directory,
        format: format,
        includeTools: true,
      );
      final saved = await File.fromUri(directory.uri.resolve(name))
          .readAsString();
      expect(
        saved == exporter.format(format: format, includeTools: true),
        isTrue,
      );
      expect(saved.contains(line), isTrue);
      if (format == SessionExportFormat.json) {
        final turn = jsonDecode(saved)['turns'][0];
        expect(turn['user'] == line, isTrue);
        expect(turn['assistant'] == '```text\n$body末行', isTrue);
        continue;
      }
      expect(saved.contains('$body末行'), isTrue);
      expect(
        saved.endsWith(
          format == SessionExportFormat.markdown ? '末行\n```\n' : '末行\n',
        ),
        isTrue,
      );
    }
  });

  testWidgets('切换格式和摘要后预览、剪贴板与实际文件逐字一致', (tester) async {
    await tester.binding.setSurfaceSize(const Size(1000, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final root = (await tester.runAsync(
      () => Directory('build').createTemp('export-dialog-'),
    ))!;
    addTearDown(() async {
      await for (final file in root.list()) {
        await file.delete();
      }
      await root.delete();
    });
    final session = _session()
      ..synchronize(HistoryPage(sessionId: 'sample', turns: [_turn(1)]));
    _event(session, 1, const PayloadThinkingDelta(text: '思考原文'));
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
    await tester.pumpWidget(
      _host(
        _dialog(
          session: session,
          pickDirectory: () async => root.path,
          command: (_) async => _page(
            title: '重试策略 ~/private',
            question: '边界测试 /ho\u2060me/private/work',
            answer:
                r'代码 "\\private\share\notes 1.txt" [redacted sensitive output]',
          ),
        ),
        Brightness.light,
      ),
    );
    Future<void> tap(String label) async {
      await tester.tap(find.text(label));
      await tester.pumpAndSettle();
    }

    await tap('打开');
    for (final format in SessionExportFormat.values) {
      await tap(format.label);
      for (final tools in [false, true]) {
        for (final thinking in [false, true]) {
          for (final (i, value) in [tools, thinking].indexed) {
            final toggle = find.byType(FlintSwitch).at(i);
            if (tester.widget<FlintSwitch>(toggle).value != value) {
              await tester.tap(toggle);
              await tester.pumpAndSettle();
            }
          }
          final text = tester
              .widget<Text>(
                find.byKey(const ValueKey('session-export-preview')),
              )
              .data!;
          expect(text.contains(RegExp('工具活动摘要|tool_summary')), tools);
          expect(text.contains(RegExp('思考过程摘要|thinking_summary')), thinking);
          expect(text, contains('敏感内容已隐藏'));
          expect('已隐藏路径'.allMatches(text), hasLength(3));
          expect(text, isNot(contains(RegExp('private|隐藏工具正文|隐藏补丁|思考原文'))));
          clipboard = null;
          await tap('复制到剪贴板');
          expect(clipboard, text);
          await tap('保存到文件夹');
          final saved = find.textContaining('已保存为 ');
          await _waitFor(tester, saved);
          final name = tester.widget<Text>(saved).data!.split(' ').last;
          expect(name, endsWith('.${format.extension}'));
          final file = File.fromUri(root.uri.resolve(name));
          expect(await tester.runAsync(() => file.readAsString()), text);
        }
      }
    }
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

  testWidgets('退出动画期间停止分页，连续保存只打开一次目录选择器', (tester) async {
    final first = Completer<DesktopReply>();
    final picker = Completer<String?>();
    var reads = 0;
    var saves = 0;
    await tester.pumpWidget(
      _host(
        _dialog(
          command: (_) async => ++reads == 1 ? first.future : _page(),
          pickDirectory: () {
            saves++;
            return picker.future;
          },
        ),
        Brightness.light,
        reduced: false,
      ),
    );
    await tester.tap(find.text('打开'));
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('关闭导出窗口'));
    await tester.pump();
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
    expect(reads, 1);
    await tester.tap(find.text('打开'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('保存到文件夹'));
    await tester.tap(find.text('保存到文件夹'));
    await tester.pump();
    expect(saves, 1);
    expect(
      tester
          .widget<FlintButton>(find.widgetWithText(FlintButton, '复制到剪贴板'))
          .onPressed,
      isNull,
    );
    await tester.tap(find.byTooltip('关闭导出窗口'));
    await tester.pumpAndSettle();
    picker.complete(null);
    await tester.pumpAndSettle();
    expect(find.text('导出会话'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('从侧栏导出其他会话时允许元数据更新，切换选中会话后丢弃目录结果', (tester) async {
    ChatSession selection(String id) =>
        ChatSession(sessionId: id, label: id, after: WireU64('0'));
    final active = ValueNotifier<ChatSession?>(selection('other'));
    addTearDown(active.dispose);
    final picker = Completer<String?>();
    final root = await tester.runAsync(
      () => Directory('build').createTemp('export-cancel-'),
    );
    addTearDown(() => root!.delete());
    await tester.pumpWidget(
      _host(
        _dialog(activeSession: active, pickDirectory: () => picker.future),
        Brightness.light,
        reduced: false,
      ),
    );
    await tester.tap(find.text('打开'));
    await tester.pumpAndSettle();
    active.value = selection('other');
    await tester.pumpAndSettle();
    await tester.tap(find.text('保存到文件夹'));
    await tester.pump();
    active.value = selection('next');
    picker.complete(root!.path);
    await tester.pumpAndSettle();
    expect(find.text('导出会话'), findsNothing);
    expect(await tester.runAsync(() => root.list().isEmpty), isTrue);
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
    expect(preview.length, lessThanOrEqualTo(4097));
    expect(preview, contains('很长的答复'));
    expect(find.textContaining('预览已截断'), findsOneWidget);
    expect(preview, endsWith('…'));
    await _key(tester, LogicalKeyboardKey.escape);
    expect(find.text('导出会话'), findsNothing);
  });

  testWidgets('极长组合字符不会撑大预览，窄窗口可滚动至每个导出操作', (tester) async {
    await tester.binding.setSurfaceSize(const Size(180, 320));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final page = _page(
      question: 'a${'\u0301' * 12000}',
      answer: '分行 👩‍💻\n' * 16000,
    );
    final exporter = (await tester.runAsync(
      () =>
          SessionExporter.load(sessionId: 'sample', command: (_) async => page),
    ))!;
    await tester.pumpWidget(
      _host(_dialog(command: (_) async => page), Brightness.light),
    );
    await tester.tap(find.text('打开'));
    await tester.pumpAndSettle();
    await _waitFor(
      tester,
      find.byKey(const ValueKey('session-export-preview')),
    );
    final preview = tester
        .widget<Text>(find.byKey(const ValueKey('session-export-preview')))
        .data!;
    expect(preview.length, lessThan(4096));
    expect(preview, endsWith('…'));
    expect(find.text(_stats(exporter.format())), findsOneWidget);
    for (final label in ['保存到文件夹', '复制到剪贴板']) {
      final button = find.widgetWithText(FlintButton, label);
      await tester.ensureVisible(button);
      await tester.pumpAndSettle();
      expect(button.hitTestable(), findsOneWidget);
      expect(tester.getRect(button).right, lessThanOrEqualTo(180));
    }
    expect(tester.takeException(), isNull);
  });

  testWidgets('长会话可滚动，快速切换只展示最后的脱敏结果，复制包含完整末尾', (tester) async {
    final page = _page(
      question: '排查 /home/team-alpha/project [redacted sensitive output]',
      answer: '${'**检查** 👩‍💻\n' * 3000}最后的答复',
    );
    var reads = 0;
    String? copied;
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') {
        copied = (call.arguments as Map)['text'] as String;
      }
      return null;
    });
    addTearDown(
      () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
    );
    await tester.pumpWidget(
      _host(
        _dialog(
          command: (_) async {
            reads++;
            return page;
          },
        ),
        Brightness.dark,
      ),
    );
    await tester.tap(find.text('打开'));
    final body = find.byKey(const ValueKey('session-export-preview'));
    await _waitFor(tester, body);
    final text = tester.widget<Text>(body);
    expect(text.style!.fontFamily, FlintText.mono);
    expect(text.style!.fontFamilyFallback, FlintText.monoFallback);
    expect(text.data, contains('（已隐藏路径） （敏感内容已隐藏）'));
    expect(text.data, isNot(contains('最后的答复')));
    expect('\n'.allMatches(text.data!), hasLength(120));
    final start = tester.getTopLeft(body).dy;
    await tester.dragFrom(
      tester.getTopLeft(body) + const Offset(40, 90),
      const Offset(0, -80),
    );
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(body).dy, lessThan(start));
    await tester.tap(find.text('纯文本'));
    await tester.pump();
    await tester.tap(find.text('包含工具活动摘要'));
    await tester.pump();
    await tester.tap(find.text('JSON'));
    await tester.pump();
    await _waitFor(tester, body);
    expect(tester.getTopLeft(body).dy, start);
    final preview = tester.widget<Text>(body).data!;
    expect(preview, startsWith('{\n'));
    expect(preview, endsWith('…'));
    await tester.tap(find.text('复制到剪贴板'));
    await _waitFor(tester, find.text('已复制 JSON'));
    expect(
      copied!.startsWith(preview.substring(0, preview.length - 1)),
      isTrue,
    );
    expect(find.text(_stats(copied!)), findsOneWidget);
    final turn = jsonDecode(copied!)['turns'][0];
    expect(turn['assistant'] as String, endsWith('最后的答复'));
    expect(turn['tool_summary'], {'calls': 1, 'file_changes': 1});
    expect(copied!.contains(RegExp('team-alpha|隐藏工具正文|隐藏补丁|隐藏元数据')), isFalse);
    expect(reads, 1);
    await _key(tester, LogicalKeyboardKey.escape);
    await tester.pump(const Duration(seconds: 3));
    expect(tester.takeException(), isNull);
  });

  testWidgets('剪贴板失败允许重试，成功后按钮就地反馈并自动复原', (tester) async {
    var attempts = 0;
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData' && ++attempts == 1) {
        throw PlatformException(code: 'unavailable');
      }
      return null;
    });
    addTearDown(
      () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
    );
    await tester.pumpWidget(_host(_dialog(), Brightness.light, reduced: false));
    await tester.tap(find.text('打开'));
    await tester.pumpAndSettle();
    final button = find.widgetWithText(FlintButton, '复制到剪贴板');
    final rect = tester.getRect(button);
    expect(tester.widget<FlintButton>(button).primary, isTrue);
    expect(find.byTooltip('复制 Markdown 到剪贴板'), findsOneWidget);
    await tester.tap(button);
    await tester.pumpAndSettle();
    expect(find.textContaining('复制失败'), findsOneWidget);
    await tester.tap(button);
    await tester.pump();
    final fade = find.ancestor(
      of: button,
      matching: find.byType(TweenAnimationBuilder<double>),
    );
    expect(
      tester.widget<TweenAnimationBuilder<double>>(fade).duration,
      const Duration(milliseconds: 160),
    );
    await tester.pump(const Duration(milliseconds: 160));
    final checked = find.widgetWithText(FlintButton, '已复制 Markdown');
    expect(tester.widget<FlintButton>(checked).icon, FlintGlyph.check);
    expect(tester.getRect(checked), rect);
    expect(find.textContaining('复制失败'), findsNothing);
    await tester.pump(const Duration(seconds: 2));
    await tester.pumpAndSettle();
    expect(tester.getRect(button), rect);
    expect(attempts, 2);
  });

  testWidgets('弹窗格式、开关与操作按钮可键盘遍历，鼠标切换后清除焦点环', (tester) async {
    await tester.pumpWidget(_host(_dialog(), Brightness.light));
    await tester.tap(find.text('打开'), kind: PointerDeviceKind.mouse);
    await tester.pumpAndSettle();
    final ring = keyboardHighlight(FlintPalette.light.fg);
    final inverse = keyboardHighlight(FlintPalette.light.bg);
    expect(ring, findsNothing);
    await _key(tester, LogicalKeyboardKey.tab);
    expect(
      find.ancestor(of: find.byTooltip('关闭导出窗口'), matching: ring),
      findsOneWidget,
    );
    await _key(tester, LogicalKeyboardKey.tab);
    expect(
      find.ancestor(of: find.text('Markdown'), matching: ring),
      findsOneWidget,
    );
    await _key(tester, LogicalKeyboardKey.arrowRight);
    expect(find.ancestor(of: find.text('纯文本'), matching: ring), findsOneWidget);
    final keyboardFill = find.ancestor(
      of: find.text('纯文本'),
      matching: find.byWidgetPredicate(
        (w) => w is Material && w.color == FlintPalette.light.hover,
      ),
    );
    expect(keyboardFill, findsOneWidget);
    await tester.tap(find.text('导出会话'), kind: PointerDeviceKind.mouse);
    await tester.pumpAndSettle();
    expect(ring, findsNothing);
    expect(keyboardFill, findsNothing);
    await _key(tester, LogicalKeyboardKey.arrowLeft);
    await _key(tester, LogicalKeyboardKey.arrowRight);
    expect(keyboardFill, findsOneWidget);
    await _key(tester, LogicalKeyboardKey.enter);
    expect(tester.widget<FlintPillTabs>(find.byType(FlintPillTabs)).index, 1);
    await _key(tester, LogicalKeyboardKey.tab);
    expect(
      find.ancestor(of: find.text('JSON'), matching: ring),
      findsOneWidget,
    );
    await _key(tester, LogicalKeyboardKey.tab);
    expect(
      find.descendant(of: find.byType(FlintSwitch).first, matching: inverse),
      findsOneWidget,
    );
    await _key(tester, LogicalKeyboardKey.space);
    expect(
      tester.widget<FlintSwitch>(find.byType(FlintSwitch).first).value,
      isTrue,
    );
    await _key(tester, LogicalKeyboardKey.tab);
    await _key(tester, LogicalKeyboardKey.tab);
    expect(
      find.ancestor(of: find.text('保存到文件夹'), matching: ring),
      findsOneWidget,
    );
    await _key(tester, LogicalKeyboardKey.tab);
    expect(
      find.ancestor(of: find.text('复制到剪贴板'), matching: inverse),
      findsOneWidget,
    );
    await tester.tap(find.text('Markdown'), kind: PointerDeviceKind.mouse);
    await tester.pumpAndSettle();
    expect(ring, findsNothing);
    expect(inverse, findsNothing);
  }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

  testWidgets('唯一控件重建时保留键盘焦点环，鼠标按下立即清除', (tester) async {
    final focus = FocusNode();
    addTearDown(focus.dispose);
    Widget host(String label) => _host(
      FlintButton(label: label, focusNode: focus, onPressed: () {}),
      Brightness.light,
    );
    await tester.pumpWidget(host('更新前'));
    await _key(tester, LogicalKeyboardKey.tab);
    final ring = keyboardHighlight(FlintPalette.light.fg);
    expect(ring, findsOneWidget);
    await tester.pumpWidget(host('更新后'));
    await tester.pumpAndSettle();
    expect(focus.hasPrimaryFocus, isTrue);
    expect(ring, findsOneWidget);
    await tester.tapAt(const Offset(300, 300), kind: PointerDeviceKind.mouse);
    await tester.pump();
    expect(ring, findsNothing);
  }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

  for (final brightness in Brightness.values) {
    final p = brightness == Brightness.light
        ? FlintPalette.light
        : FlintPalette.dark;
    testWidgets('导出弹窗使用细边框，悬停和聚焦无墨水光晕 $brightness', (tester) async {
      await tester.pumpWidget(_host(_dialog(), brightness, reduced: false));
      await tester.tap(find.text('打开'));
      await tester.pumpAndSettle();
      final dialog = find.byWidgetPredicate(
        (w) => w is Material && w.shape == p.popoverShape(12),
      );
      expect(tester.widget<Material>(dialog).elevation, 0);
      expect(
        find.descendant(
          of: dialog,
          matching: find.byWidgetPredicate((w) {
            if (w case DecoratedBox(
              decoration: BoxDecoration(:final border, :final borderRadius),
            )) {
              return border == p.hairline &&
                  borderRadius == BorderRadius.circular(10);
            }
            return false;
          }),
        ),
        findsNWidgets(2),
      );
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer();
      addTearDown(mouse.removePointer);
      for (final target in [
        find.byTooltip('关闭导出窗口'),
        find.text('JSON'),
        find.byType(FlintSwitch).first,
        find.text('保存到文件夹'),
        find.text('复制到剪贴板'),
      ]) {
        await mouse.moveTo(tester.getCenter(target));
        await tester.pumpAndSettle();
        _checkControls(tester);
      }
      final wells = tester.widgetList<InkWell>(
        find.descendant(of: dialog, matching: find.byType(InkWell)),
      );
      expect(wells, hasLength(8));
      for (final well in wells) {
        expect(well.splashFactory, NoSplash.splashFactory);
        for (final state in [
          WidgetState.hovered,
          WidgetState.focused,
          WidgetState.pressed,
        ]) {
          expect(well.overlayColor!.resolve({state}), Colors.transparent);
        }
      }
    });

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
      expect(find.text(_stats(preview())), findsOneWidget);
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
      expect(find.text(_stats(preview())), findsOneWidget);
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
      final ring = keyboardHighlight(p.fg);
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
        find.ancestor(of: find.text('自由对话'), matching: keyboardHighlight(p.fg)),
        findsOneWidget,
      );
      await _key(tester, LogicalKeyboardKey.arrowLeft);
      expect(find.text('会话 1'), findsNothing);
      await _key(tester, LogicalKeyboardKey.arrowRight);
      await _key(tester, LogicalKeyboardKey.tab);
      expect(
        find.ancestor(of: find.text('会话 1'), matching: keyboardHighlight(p.fg)),
        findsOneWidget,
      );
      await _key(tester, LogicalKeyboardKey.arrowDown);
      expect(
        find.ancestor(of: find.text('会话 2'), matching: keyboardHighlight(p.fg)),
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
        find.ancestor(of: find.text('导出会话'), matching: keyboardHighlight(p.fg)),
        findsOneWidget,
      );
      await _key(tester, LogicalKeyboardKey.escape);
      expect(find.text('导出会话'), findsNothing);
      expect(
        find.ancestor(of: find.text('会话 2'), matching: keyboardHighlight(p.fg)),
        findsOneWidget,
      );
      await _key(tester, LogicalKeyboardKey.contextMenu);
      await _key(tester, LogicalKeyboardKey.arrowDown);
      await _key(tester, LogicalKeyboardKey.enter);
      expect(exported, sessions.last);
      await tester.tap(find.text('会话 1'), kind: PointerDeviceKind.mouse);
      await tester.pumpAndSettle();
      expect(keyboardHighlight(p.fg), findsNothing);
      expect(selected, sessions.first);
      await _key(tester, LogicalKeyboardKey.contextMenu);
      expect(
        find.ancestor(of: find.text('置顶会话'), matching: keyboardHighlight(p.fg)),
        findsOneWidget,
      );
      await _key(tester, LogicalKeyboardKey.arrowDown);
      await _key(tester, LogicalKeyboardKey.enter);
      expect(exported, sessions.first);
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
      final jump = tester.getRect(find.byTooltip('回到底部'));
      final viewport = tester.getRect(find.byType(FlintTranscript));
      expect(viewport.intersect(jump), jump);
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
