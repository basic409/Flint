import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/display_prefs.dart';
import 'package:flint/ui/markdown.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/search_palette.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

final _input = find.byKey(const ValueKey('search-palette-input'));
final _palette = find.byType(FlintSearchPalette);
const _workspace = Workspace(workspaceId: 1, name: 'Alpha', rootPath: 'alpha');
final _hit = SessionSearchHit(
  sessionId: 'h',
  title: '历史命中',
  turnNo: 1,
  snippet: '片段\u0002命中\u0003',
  matchOffset: 2,
  updatedAt: WireU64('42'),
  tags: const [],
  pinned: false,
  archived: false,
);

Future<void> _mount(
  WidgetTester tester,
  Widget child, {
  Size size = const Size(1120, 800),
  Brightness brightness = Brightness.light,
}) async {
  await tester.binding.setSurfaceSize(size);
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(
    MaterialApp(theme: buildFlintTheme(brightness), home: child),
  );
  await tester.pumpAndSettle();
}

Future<DisplayPrefs> _shell(
  WidgetTester tester, {
  Size size = const Size(1120, 800),
  Brightness brightness = Brightness.light,
}) async {
  await _mount(
    tester,
    FlintShell(
      dark: brightness == Brightness.dark,
      feedFactory: (meta) {
        final feed = SessionFeed('', SessionCursor(sessionId: meta.sessionId));
        unawaited(feed.close());
        return feed;
      },
      onToggleTheme: () {},
      command: (command) async => switch (command) {
        DesktopCommandSessions() => DesktopReplySessions(
          settings: const DesktopSettings(
            leftWidth: 248,
            rightWidth: 340,
            providers: [],
            models: [],
            routing: RoleRouting(),
          ),
          workspaces: const [_workspace],
          sessions: [
            ChatSession(
              sessionId: 'read',
              label: '阅读会话',
              workspaceId: 1,
              after: WireU64('0'),
            ),
          ],
        ),
        DesktopCommandSearchSessions() =>
          const DesktopReplySessionSearchResults(results: []),
        _ => const DesktopReplyAccepted(),
      },
    ),
    size: size,
    brightness: brightness,
  );
  return tester.widget<FlintDisplay>(find.byType(FlintDisplay).first).notifier!;
}

Future<void> _ctrl(WidgetTester tester, LogicalKeyboardKey key) async {
  await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await tester.sendKeyEvent(key);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await tester.pumpAndSettle();
}

FlintSearchPalette _fixture({
  required ValueChanged<String> run,
  VoidCallback? close,
  Future<List<SessionSearchHit>> Function(String, int?, String?, bool)? search,
}) => FlintSearchPalette(
  activeWorkspace: _workspace,
  tags: const [],
  commands: [
    for (final label in ['新建会话', '打开设置', '项目会话', '其他会话'])
      QuickPaletteCommand(
        id: label,
        label: label,
        shortcut: '',
        keywords: label,
        icon: FlintGlyph.folder,
        onRun: () => run(label),
      ),
  ],
  onSearch: search ?? (_, _, _, _) async => const [],
  onSelectHit: (hit) => run(hit.title),
  onClose: close ?? () {},
);

void _expectFullWidth(WidgetTester tester, Finder text) {
  final box = tester.renderObject<RenderBox>(text);
  expect(
    box.size.width,
    greaterThanOrEqualTo(box.getMaxIntrinsicWidth(double.infinity)),
    reason: '$text should fit without truncation',
  );
}

Future<DisplayPrefs> _transcript(
  WidgetTester tester, {
  double width = 600,
}) async {
  final prefs = DisplayPrefs();
  final session = SessionController(
    '阅读测试',
    SessionFeed(HistoryPipe.desktop, SessionCursor(sessionId: 'sample')),
  );
  addTearDown(session.dispose);
  addTearDown(prefs.dispose);
  session.synchronize(
    const HistoryPage(
      sessionId: 'sample',
      turns: [
        HistoryTurn(
          number: 1,
          userText: '请看这段代码',
          assistantText:
              '正文内容\n\n```dart\nfinal result = exampleOfALongCodeLine();\n```',
          artifacts: [],
        ),
      ],
    ),
  );
  await _mount(
    tester,
    Scaffold(
      body: FlintDisplay(
        notifier: prefs,
        child: FlintTranscript(session: session, bottomPadding: 0),
      ),
    ),
    size: Size(width, 520),
  );
  return prefs;
}

void main() {
  group('Display preferences', () {
    late Directory dir;
    late File file;

    setUp(() {
      dir = Directory('build').createTempSync('display-prefs-');
      file = File('${dir.path}/prefs.json');
    });
    tearDown(() => dir.deleteSync(recursive: true));

    test('a missing file uses standard size without writing', () {
      final prefs = DisplayPrefs(file: file);

      expect(prefs.size.scale, 1);
      expect(file.existsSync(), isFalse);
    });

    test('only the font percentage is saved and survives a restart', () async {
      final prefs = DisplayPrefs(file: file)..update(size: ReadingSize.small);
      await prefs.saved;
      expect(jsonDecode(file.readAsStringSync()), {'fontPercent': 92});
      final restored = DisplayPrefs(file: file);

      expect(restored.size.scale, .92);
    });

    test(
      'rapid writes replace old JSON in order without leaving temporary files',
      () async {
        file.writeAsStringSync('{}');
        final prefs = DisplayPrefs(file: file)
          ..stepSize(-1)
          ..stepSize(1)
          ..stepSize(1);
        await prefs.saved;
        expect(dir.listSync(), hasLength(1));
        final restored = DisplayPrefs(file: file);
        expect(restored.size.scale, 1.1);
      },
    );

    test('truncated, oversized, invalid UTF-8 and non-object JSON fall back safely', () {
      for (final raw in [
        utf8.encode('{"fontPercent":'),
        utf8.encode('[]'),
        utf8.encode('null'),
        utf8.encode('{"fontPercent":110}${' ' * 1100}'),
        [255, 254],
      ]) {
        file.writeAsBytesSync(raw);
        final prefs = DisplayPrefs(file: file);

        expect(prefs.size, ReadingSize.standard);
      }
    });

    test('old density values are ignored and only supported sizes restore', () {
      file.writeAsStringSync('{"density":"compact","fontPercent":999}');
      expect(DisplayPrefs(file: file).size, ReadingSize.standard);

      file.writeAsStringSync('{"density":false,"fontPercent":110}');

      expect(DisplayPrefs(file: file).size, ReadingSize.large);
    });

    test(
      'write failure preserves the destination, cleans up and can be retried',
      () async {
        final target = Directory(file.path)..createSync();
        var failed = 0;
        final prefs = DisplayPrefs(file: file, onSaveError: () => failed++)
          ..stepSize(-1);
        await prefs.saved;
        expect(failed, 1);
        expect(target.existsSync(), isTrue);
        expect(dir.listSync(), hasLength(1));
        target.deleteSync();
        prefs.stepSize(2);
        await prefs.saved;
        expect(DisplayPrefs(file: file).size, ReadingSize.large);
      },
    );

    test(
      'an unwritable profile keeps changes in memory and defaults on restart',
      () async {
        file.writeAsStringSync('existing file');
        final path = File('${file.path}/prefs.json');
        var failures = 0;
        final prefs = DisplayPrefs(file: path, onSaveError: () => failures++)
          ..update(size: ReadingSize.large);
        await prefs.saved;
        expect(failures, 1);
        expect(file.readAsStringSync(), 'existing file');
        expect(prefs.size, ReadingSize.large);

        final restored = DisplayPrefs(file: path);
        expect(restored.size, ReadingSize.standard);
      },
    );

    test(
      'disposal drains pending writes without calling the closed window',
      () async {
        final prefs = DisplayPrefs(file: file)..stepSize(-1);
        final saving = prefs.saved;
        prefs.stepSize(2);
        prefs.dispose();
        await saving;
        final restored = DisplayPrefs(file: file);
        addTearDown(restored.dispose);

        expect(restored.size, ReadingSize.large);

        var failures = 0;
        final blocked = DisplayPrefs(
          file: File('${file.path}/prefs.json'),
          onSaveError: () => failures++,
        )..stepSize(-1);
        final lateStep = blocked.stepSize;
        blocked.dispose();
        await blocked.saved;
        expect(failures, 0);
        lateStep(1);
        expect(blocked.size, ReadingSize.small);
      },
    );

    test('size steps clamp at both ends and notify only on changes', () {
      var count = 0;
      final prefs = DisplayPrefs()..addListener(() => count++);
      prefs.stepSize(-2);
      prefs.stepSize(-1);
      expect(prefs.size, ReadingSize.small);
      prefs.stepSize(5);
      prefs.stepSize(1);
      expect(prefs.size, ReadingSize.large);
      expect(count, 2);
    });
  });

  for (final brightness in Brightness.values) {
    final palette = brightness == Brightness.light
        ? FlintPalette.light
        : FlintPalette.dark;
    for (final viewport in const [Size(960, 680), Size(1440, 900)]) {
      for (final (size, key) in [
        (ReadingSize.small, LogicalKeyboardKey.minus),
        (ReadingSize.standard, LogicalKeyboardKey.digit0),
        (ReadingSize.large, LogicalKeyboardKey.equal),
      ]) {
        testWidgets(
          'Reading ${size.percent}% keeps the document and composer aligned at $viewport in $brightness',
          (tester) async {
            final prefs = await _shell(
              tester,
              size: viewport,
              brightness: brightness,
            );
            await tester.tap(find.text('阅读会话'));
            await tester.pumpAndSettle();
            final composer = tester.widget<FlintComposer>(
              find.byType(FlintComposer),
            );
            composer.session!.synchronize(
              const HistoryPage(
                sessionId: 'read',
                turns: [
                  HistoryTurn(
                    number: 1,
                    userText: '阅读问题',
                    assistantText: '回答正文',
                    artifacts: [],
                  ),
                ],
              ),
            );
            await tester.pumpAndSettle();
            final card = find.byKey(const ValueKey('composer-card'));
            final original = tester.getRect(card);
            if (size == ReadingSize.standard) {
              await _ctrl(tester, LogicalKeyboardKey.equal);
            }
            await _ctrl(tester, key);
            expect(prefs.size, size);
            final bounds = tester.getRect(card);
            expect(bounds, original);
            expect(bounds.bottom, viewport.height - 22);
            expect(bounds.width, viewport.width == 1440 ? 780 : lessThan(780));
            final surface =
                tester.widget<AnimatedContainer>(card).decoration!
                    as BoxDecoration;
            expect(surface.border, palette.hairline);
            final prompt = find.text('阅读问题');
            final reply = find.text('回答正文');
            expect(
              tester.getTopRight(prompt).dx,
              closeTo(bounds.right - 14, .01),
            );
            expect(tester.getTopLeft(reply).dx, bounds.left);
            expect(
              tester.widget<Text>(reply).textSpan!.style!.fontSize,
              closeTo(15 * size.scale, .001),
            );
            expect(tester.takeException(), isNull);
          },
        );
      }
    }

    testWidgets(
      'Diff additions and removals retain their colors across reading sizes in $brightness',
      (tester) async {
        final prefs = DisplayPrefs();
        addTearDown(prefs.dispose);
        await _mount(
          tester,
          Scaffold(
            body: FlintDisplay(
              notifier: prefs,
              child: const FlintDiffView(text: '@@ -10,1 +10,1 @@\n-old\n+new'),
            ),
          ),
          brightness: brightness,
        );
        for (final size in ReadingSize.values) {
          prefs.update(size: size);
          await tester.pumpAndSettle();
          for (final (line, fg, bg) in [
            ('-old', palette.diffDelFg, palette.diffDelBg),
            ('+new', palette.diffAddFg, palette.diffAddBg),
          ]) {
            final text = find.text(line);
            final style = tester.widget<Text>(text).style!;
            expect(style.color, fg);
            expect(style.fontSize, closeTo(12 * size.scale, .001));
            expect(
              find.ancestor(
                of: text,
                matching: find.byWidgetPredicate(
                  (widget) =>
                      widget is DecoratedBox &&
                      widget.decoration == BoxDecoration(color: bg),
                ),
              ),
              findsOneWidget,
            );
          }
          expect(tester.takeException(), isNull);
        }
      },
    );
  }

  testWidgets('large text keeps list markers and code line numbers intact', (
    tester,
  ) async {
    final prefs = DisplayPrefs()..update(size: ReadingSize.large);
    addTearDown(prefs.dispose);
    await _mount(
      tester,
      Scaffold(
        body: FlintDisplay(
          notifier: prefs,
          child: const FlintMarkdown(
            text:
                '123. 这是一个很长的列表项，字号放大后仍能阅读。\n\n'
                '```dart\n1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n```',
          ),
        ),
      ),
      size: const Size(220, 520),
    );
    final marker = find.text('123.');
    expect(tester.getSize(marker).height, lessThan(32));
    final numbers = find.text('1\n2\n3\n4\n5\n6\n7\n8\n9\n10').first;
    _expectFullWidth(tester, numbers);
    expect(tester.takeException(), isNull);
  });

  testWidgets('wide Markdown tables keep readable cells at 110%', (
    tester,
  ) async {
    final prefs = DisplayPrefs()..update(size: ReadingSize.large);
    addTearDown(prefs.dispose);
    await _mount(
      tester,
      Scaffold(
        body: FlintDisplay(
          notifier: prefs,
          child: const FlintMarkdown(
            text:
                '|一|二|三|四|五|六|七|八|\n'
                '|-|-|-|-|-|-|-|-|\n'
                '|甲|乙|丙|丁|戊|己|庚|辛|',
          ),
        ),
      ),
      size: const Size(210, 480),
    );
    _expectFullWidth(tester, find.text('甲'));
    await tester.ensureVisible(find.text('辛'));
    expect(find.text('辛').hitTestable(), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'user text, Markdown and highlighted code scale together at narrow width',
    (tester) async {
      final prefs = await _transcript(tester, width: 310);
      final copy = find.text('复制').last;
      final before = tester.getSize(copy);
      for (final size in ReadingSize.values) {
        prefs.update(size: size);
        await tester.pumpAndSettle();
        final body = tester.widget<Text>(find.text('正文内容'));
        final code = tester.widget<Text>(find.textContaining('final result'));
        final user = tester.widget<Text>(find.text('请看这段代码'));
        expect(body.textSpan!.style!.fontSize, closeTo(15 * size.scale, .001));
        expect(user.style!.fontSize, closeTo(15 * size.scale, .001));
        expect(
          code.textSpan!.style!.fontSize,
          closeTo(13.5 * size.scale, .001),
        );
        expect(tester.getSize(copy), before);
        expect(tester.takeException(), isNull);
      }
    },
  );

  testWidgets(
    'Esc closes without running a command and returns to the composer',
    (tester) async {
      await _shell(tester);
      await _ctrl(tester, LogicalKeyboardKey.keyK);
      expect(_input, findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(_palette, findsNothing);
      final field = find.descendant(
        of: find.byType(FlintComposer),
        matching: find.byType(TextField),
      );
      expect(tester.widget<TextField>(field).focusNode!.hasFocus, isTrue);
    },
  );

  testWidgets('IME owns arrows, Enter, Esc and global shortcuts until commit', (
    tester,
  ) async {
    final prefs = await _shell(tester);
    await _ctrl(tester, LogicalKeyboardKey.keyK);
    const composing = TextEditingValue(
      text: '设置',
      selection: TextSelection.collapsed(offset: 2),
      composing: TextRange(start: 0, end: 2),
    );
    tester.testTextInput.updateEditingValue(composing);
    await tester.pump();
    for (final key in [
      LogicalKeyboardKey.arrowUp,
      LogicalKeyboardKey.arrowDown,
      LogicalKeyboardKey.enter,
      LogicalKeyboardKey.numpadEnter,
      LogicalKeyboardKey.escape,
    ]) {
      await tester.sendKeyEvent(key);
      await tester.pump();
    }
    await _ctrl(tester, LogicalKeyboardKey.keyK);
    expect(_palette, findsOneWidget);
    expect(tester.widget<TextField>(_input).controller!.value, composing);
    expect(prefs.size, ReadingSize.standard);
    tester.testTextInput.updateEditingValue(
      composing.copyWith(composing: TextRange.empty),
    );
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(_palette, findsNothing);
    expect(find.byType(FlintSettings), findsOneWidget);
  });

  testWidgets(
    'preedit keys cannot move a multi-result selection or activate it',
    (tester) async {
      final ran = <String>[];
      await _mount(tester, _fixture(run: ran.add));
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: '会话',
          selection: TextSelection.collapsed(offset: 2),
          composing: TextRange(start: 0, end: 2),
        ),
      );
      await tester.pump();

      for (final key in [
        LogicalKeyboardKey.arrowDown,
        LogicalKeyboardKey.enter,
        LogicalKeyboardKey.arrowUp,
        LogicalKeyboardKey.numpadEnter,
      ]) {
        await tester.sendKeyEvent(key);
        await tester.pump();
        expect(
          tester.widget<TextField>(_input).controller!.value.composing,
          const TextRange(start: 0, end: 2),
        );
        expect(ran, isEmpty);
      }
    },
  );

  testWidgets(
    'only valid UTF-8 byte lengths and searchable text reach history',
    (tester) async {
      final queries = <String>[];
      final ran = <String>[];
      await _mount(
        tester,
        _fixture(
          run: ran.add,
          search: (query, _, _, _) async {
            queries.add(query);
            return const [];
          },
        ),
      );
      Future<void> type(String query) async {
        await tester.enterText(_input, query);
        await tester.pump(const Duration(milliseconds: 200));
        await tester.pumpAndSettle();
      }

      await type(' \t ');
      expect(find.text('新建会话'), findsOneWidget);
      await type(r'[.*+?(');
      await type('中\u0000文');
      expect(queries, isEmpty);
      final limit = '${'中' * 85}a';
      await type(limit);
      expect(queries, [limit]);
      for (final long in ['${limit}b', 'a' * 10000]) {
        await type(long);
        expect(find.textContaining('搜索内容过长'), findsOneWidget);
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
        expect(ran, isEmpty);
      }
      expect(queries, [limit]);
      await type('设置');
      expect(queries, [limit, '设置']);
      expect(find.textContaining('搜索内容过长'), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('history errors stay readable and preserve local actions', (
    tester,
  ) async {
    String? ran;
    await _mount(
      tester,
      _fixture(
        run: (v) => ran = v,
        search: (_, _, _, _) async =>
            throw const BackendErrorRejected(reason: 'invalid desktop search'),
      ),
    );
    await tester.enterText(_input, '设置');
    await tester.pump(const Duration(milliseconds: 200));
    await tester.pumpAndSettle();
    expect(find.textContaining('invalid desktop search'), findsNothing);
    expect(find.textContaining('无法搜索历史记录'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(ran, '打开设置');
  });

  testWidgets(
    'IME preedit stays local and committing the same text searches once',
    (tester) async {
      final queries = <String>[];
      await _mount(
        tester,
        _fixture(
          run: (_) {},
          search: (query, _, _, _) async {
            queries.add(query);
            return const [];
          },
        ),
      );
      const preedit = TextEditingValue(
        text: 'pin',
        selection: TextSelection.collapsed(offset: 3),
        composing: TextRange(start: 0, end: 3),
      );
      tester.testTextInput.updateEditingValue(preedit);
      await tester.pump(const Duration(milliseconds: 200));
      expect(queries, isEmpty);
      tester.testTextInput.updateEditingValue(
        preedit.copyWith(composing: TextRange.empty),
      );
      await tester.pump(const Duration(milliseconds: 200));
      expect(queries, ['pin']);
    },
  );

  testWidgets('empty results ignore navigation and Enter until Esc', (
    tester,
  ) async {
    var closed = false;
    await _mount(
      tester,
      _fixture(
        run: (_) => fail('Unexpected command'),
        close: () => closed = true,
      ),
    );
    await tester.enterText(_input, '不存在的命令');
    await tester.pump(const Duration(milliseconds: 200));
    await tester.pumpAndSettle();
    expect(find.text('没有匹配的历史记录或命令'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(closed, isFalse);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    expect(closed, isTrue);
  });

  testWidgets('late history cannot overwrite a cleared query', (tester) async {
    final pending = Completer<List<SessionSearchHit>>();
    await _mount(
      tester,
      _fixture(run: (_) {}, search: (_, _, _, _) => pending.future),
    );
    await tester.enterText(_input, '旧查询');
    await tester.pump(const Duration(milliseconds: 180));
    await tester.enterText(_input, '');
    pending.complete([_hit]);
    await tester.pumpAndSettle();
    expect(find.text('历史命中'), findsNothing);
    expect(find.text('快捷命令'), findsOneWidget);
  });

  testWidgets(
    'history arrival leaves the keyboard selection on the same command',
    (tester) async {
      final pending = Completer<List<SessionSearchHit>>();
      String? ran;
      await _mount(
        tester,
        _fixture(run: (v) => ran = v, search: (_, _, _, _) => pending.future),
      );
      await tester.enterText(_input, '会话');
      await tester.pump(const Duration(milliseconds: 180));
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      await tester.pump();
      pending.complete([_hit]);
      await tester.pumpAndSettle();
      expect(find.text('历史命中'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(ran, '项目会话');
    },
  );
}
