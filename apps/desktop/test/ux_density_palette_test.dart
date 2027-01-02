import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/display_prefs.dart';
import 'package:flint/ui/inspector.dart';
import 'package:flint/ui/markdown.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/quick_palette.dart';
import 'package:flint/ui/search_palette.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/sidebar.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'control_matchers.dart';

final _input = find.byKey(const ValueKey('search-palette-input'));
final _palette = find.byType(FlintSearchPalette);
const _workspace = Workspace(workspaceId: 1, name: 'Alpha', rootPath: 'alpha');
const _hit = SearchHit(
  sessionId: 'h',
  title: '历史命中',
  turnNo: 1,
  snippet: '片段\u0002命中\u0003',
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
  File? file,
  int leftWidth = 248,
  int rightWidth = 340,
}) async {
  await _mount(
    tester,
    FlintShell(
      displayFile: file,
      dark: false,
      onToggleTheme: () {},
      command: (command) async => switch (command) {
        DesktopCommandSessions() => DesktopReplySessions(
          settings: DesktopSettings(
            providers: const [],
            models: const [],
            routing: const RoleRouting(),
            leftWidth: leftWidth,
            rightWidth: rightWidth,
          ),
          workspaces: const [
            _workspace,
            Workspace(
              workspaceId: 2,
              name: 'BetaProject',
              alias: '测试项目',
              rootPath: 'beta',
            ),
          ],
          sessions: [
            for (final name in ['第一轮', '第二轮'])
              ChatSession(
                sessionId: name,
                label: name,
                workspaceId: 1,
                after: WireU64('0'),
              ),
          ],
        ),
        DesktopCommandSearchHistory() => const DesktopReplySearchResults(
          results: [],
        ),
        _ => const DesktopReplyAccepted(),
      },
    ),
  );
  return tester.widget<FlintDisplay>(find.byType(FlintDisplay).first).notifier!;
}

Future<void> _ctrlK(WidgetTester tester) async {
  await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await tester.sendKeyEvent(LogicalKeyboardKey.keyK);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await tester.pumpAndSettle();
}

Future<void> _run(WidgetTester tester, String query) async {
  await _ctrlK(tester);
  await tester.enterText(_input, query);
  await tester.pump();
  await tester.sendKeyEvent(LogicalKeyboardKey.enter);
  await tester.pumpAndSettle();
  expect(_palette, findsNothing);
}

FlintSearchPalette _fixture({
  required ValueChanged<String> run,
  VoidCallback? close,
  Future<List<SearchHit>> Function(String, int?)? search,
}) => FlintSearchPalette(
  activeWorkspace: _workspace,
  commands: [
    for (final (label, group, workspaceId) in [
      ('新建会话', PaletteGroup.action, null),
      ('打开设置', PaletteGroup.action, null),
      ('项目会话', PaletteGroup.recent, 1),
      ('其他会话', PaletteGroup.recent, 2),
      ('Alpha', PaletteGroup.workspace, null),
    ])
      QuickPaletteCommand(
        id: label,
        label: label,
        group: group,
        workspaceId: workspaceId,
        icon: FlintGlyph.folder,
        onRun: () => run(label),
      ),
  ],
  onSearch: search ?? (_, _) async => const [],
  onSelectHit: (hit) => run(hit.title),
  onClose: close ?? () {},
);

void _expectFlat(WidgetTester tester) {
  for (final box in tester.widgetList<DecoratedBox>(
    find.byType(DecoratedBox),
  )) {
    final d = box.decoration;
    if (d is BoxDecoration) {
      expect(d.boxShadow, anyOf(isNull, isEmpty));
      expect(d.gradient, isNull);
    }
  }
  for (final region in tester.widgetList<MouseRegion>(
    find.byType(MouseRegion),
  )) {
    expect(region.cursor, isControlCursor);
  }
}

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

List<String> _segments(PaletteMatch match) => [
  for (final range in match.ranges) range.textInside(match.text),
];

void main() {
  group('Display preferences', () {
    late Directory dir;
    late File file;

    setUp(() {
      dir = Directory('build').createTempSync('display-prefs-');
      file = File('${dir.path}/prefs.json');
    });
    tearDown(() => dir.deleteSync(recursive: true));

    test('a missing file uses comfortable and standard without writing', () {
      final prefs = DisplayPrefs(file: file);
      expect(prefs.density, DisplayDensity.comfortable);
      expect(prefs.size.scale, 1);
      expect(file.existsSync(), isFalse);
    });

    test(
      'both fields survive a restart and only preferences are saved',
      () async {
        final prefs = DisplayPrefs(file: file)
          ..update(size: ReadingSize.small, density: DisplayDensity.compact);
        await prefs.saved;
        expect(jsonDecode(file.readAsStringSync()), {
          'density': 'compact',
          'fontPercent': 92,
        });
        final restored = DisplayPrefs(file: file);
        expect(restored.density, DisplayDensity.compact);
        expect(restored.size.scale, .92);
      },
    );

    test(
      'rapid writes replace old JSON in order without leaving temporary files',
      () async {
        file.writeAsStringSync('{}');
        final prefs = DisplayPrefs(file: file)
          ..toggleDensity()
          ..stepSize(-1)
          ..stepSize(1)
          ..stepSize(1);
        await prefs.saved;
        expect(dir.listSync(), hasLength(1));
        final restored = DisplayPrefs(file: file);
        expect(restored.size.scale, 1.1);
        expect(restored.density, DisplayDensity.compact);
      },
    );

    test('truncated, oversized, invalid UTF-8 and non-object JSON fall back safely', () {
      for (final raw in [
        utf8.encode('{"density":'),
        utf8.encode('[]'),
        utf8.encode('null'),
        utf8.encode('{"density":"compact"}${' ' * 1100}'),
        [255, 254],
      ]) {
        file.writeAsBytesSync(raw);
        final prefs = DisplayPrefs(file: file);
        expect(prefs.density, DisplayDensity.comfortable);
        expect(prefs.size, ReadingSize.standard);
      }
    });

    test(
      'only allowlisted values restore and invalid fields are independent',
      () {
        file.writeAsStringSync('{"density":"compact","fontPercent":999}');
        expect(DisplayPrefs(file: file).size, ReadingSize.standard);
        expect(DisplayPrefs(file: file).density, DisplayDensity.compact);
        file.writeAsStringSync('{"density":false,"fontPercent":110}');
        expect(DisplayPrefs(file: file).density, DisplayDensity.comfortable);
        expect(DisplayPrefs(file: file).size, ReadingSize.large);
      },
    );

    test(
      'write failure preserves the destination, cleans up and can be retried',
      () async {
        final target = Directory(file.path)..createSync();
        var failed = 0;
        final prefs = DisplayPrefs(file: file, onSaveError: () => failed++)
          ..toggleDensity();
        await prefs.saved;
        expect(failed, 1);
        expect(target.existsSync(), isTrue);
        expect(dir.listSync(), hasLength(1));
        target.deleteSync();
        prefs.stepSize(1);
        await prefs.saved;
        expect(DisplayPrefs(file: file).density, DisplayDensity.compact);
      },
    );

    test(
      'an unwritable profile keeps changes in memory and defaults on restart',
      () async {
        file.writeAsStringSync('existing file');
        final path = File('${file.path}/prefs.json');
        var failures = 0;
        final prefs = DisplayPrefs(file: path, onSaveError: () => failures++)
          ..update(size: ReadingSize.large, density: DisplayDensity.compact);
        await prefs.saved;
        expect(failures, 1);
        expect(file.readAsStringSync(), 'existing file');
        expect(prefs.size, ReadingSize.large);
        expect(prefs.density, DisplayDensity.compact);
        final restored = DisplayPrefs(file: path);
        expect(restored.size, ReadingSize.standard);
        expect(restored.density, DisplayDensity.comfortable);
      },
    );

    test(
      'disposal drains pending writes without calling the closed window',
      () async {
        final prefs = DisplayPrefs(file: file)..toggleDensity();
        final saving = prefs.saved;
        prefs.stepSize(1);
        prefs.dispose();
        await saving;
        final restored = DisplayPrefs(file: file);
        addTearDown(restored.dispose);
        expect(restored.density, DisplayDensity.compact);
        expect(restored.size, ReadingSize.large);

        var failures = 0;
        final blocked = DisplayPrefs(
          file: File('${file.path}/prefs.json'),
          onSaveError: () => failures++,
        )..toggleDensity();
        final lateToggle = blocked.toggleDensity;
        blocked.dispose();
        await blocked.saved;
        expect(failures, 0);
        lateToggle();
        expect(blocked.density, DisplayDensity.compact);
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

  group('Local matching', () {
    test('blank queries do not highlight and metacharacters are literal', () {
      final blank = matchPalette('打开设置', ' \t\n ')!;
      expect(blank.ranges, isEmpty);
      expect(blank.text, '打开设置');
      for (final query in [r'[.*+?(', r'\', r'^$|{}', '👩‍💻']) {
        expect(_segments(matchPalette('前缀$query 后缀', query)!), [query]);
        expect(matchPalette('打开设置', query), isNull);
      }
      final paste = 'a' * 100000;
      expect(matchPalette(paste, paste), isNull);
      expect(matchPalette('测' * 86, '测' * 86), isNull);
      expect(matchPalette('字号+', '+')?.text, '字号+');
    });

    test('English initials recognize camel case and separate words', () {
      expect(_segments(matchPalette('FlintSearch Panel', 'FsP')!), [
        'F',
        'S',
        'P',
      ]);
    });

    test('subsequence uses the original offsets after emoji and groups adjacent matches', () {
      expect(_segments(matchPalette('🚀Settings', 'Stgs')!), ['S', 't', 'gs']);
      expect(matchPalette('Settings', 'gst'), isNull);
    });

    test('literal Chinese outranks scattered characters', () {
      final direct = matchPalette('界面密度', '密度')!;
      expect(direct.score, greaterThan(matchPalette('密集程度', '密度')!.score));
      expect(_segments(direct), ['密度']);
    });

    test('pinyin and initials map back to Chinese glyphs', () {
      expect(_segments(matchPalette('切换界面密度', 'Mi Du')!), ['密度']);
      expect(_segments(matchPalette('打开设置', 'dksz')!), ['打开设置']);
      expect(_segments(matchPalette('测试项目', 'csxm')!), ['测试项目']);
    });

    test('aliases match independently and show the actual hit', () {
      const aliases = ['zoom in', 'larger'];
      expect(_segments(matchPalette('增大字号', 'zi', aliases: aliases)!), ['字']);
      expect(_segments(matchPalette('增大字号', 'zoom', aliases: aliases)!), [
        'zoom',
      ]);
      expect(matchPalette('增大字号', 'zoomlarger', aliases: aliases), isNull);
    });
  });

  testWidgets(
    'settings apply to the current sidebar and retain the title bar height',
    (tester) async {
      final prefs = await _shell(tester);
      final bar = find.byKey(const ValueKey('global-search-toggle'));
      final pill = find.byKey(const ValueKey('sidebar-active-pill'));
      final oldButton = tester.getSize(bar);
      double step() =>
          tester.getCenter(find.text('第二轮')).dy -
          tester.getCenter(find.text('第一轮')).dy;
      final before = step();
      expect(tester.getSize(pill).height, 38);
      await tester.tap(find.text('设置'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('常规与快捷键'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('紧凑'));
      await tester.pumpAndSettle();
      expect(prefs.density, DisplayDensity.compact);
      expect(step(), lessThan(before));
      expect(tester.getSize(pill).height, 31);
      await tester.tap(find.text('大 (110%)'));
      await tester.pumpAndSettle();
      expect(prefs.size, ReadingSize.large);
      expect(tester.getSize(bar), oldButton);
      _expectFlat(tester);
    },
  );

  testWidgets('narrow general settings keep the size choices accessible', (
    tester,
  ) async {
    final prefs = DisplayPrefs();
    addTearDown(prefs.dispose);
    await _mount(
      tester,
      FlintSettings(
        displayPrefs: prefs,
        settings: const DesktopSettings(
          providers: [],
          models: [],
          routing: RoleRouting(),
          leftWidth: 248,
          rightWidth: 340,
        ),
        dark: false,
        onToggleTheme: () {},
        onCommand: (_) async => const DesktopReplyAccepted(),
        onSettingsUpdated: (_) {},
        onClose: () {},
      ),
      size: const Size(480, 520),
    );
    await tester.tap(find.text('常规与快捷键'));
    await tester.pumpAndSettle();
    final small = find.text('小 (92%)');
    await tester.ensureVisible(small);
    await tester.tap(small);
    await tester.pumpAndSettle();
    expect(prefs.size, ReadingSize.small);
    for (final width in [400.0, 580.0, 720.0]) {
      await tester.binding.setSurfaceSize(Size(width, 540));
      await tester.pumpAndSettle();
      for (final label in ['小 (92%)', '标准 (100%)', '大 (110%)']) {
        _expectFullWidth(tester, find.text(label));
      }
      final large = find.text('大 (110%)');
      await tester.ensureVisible(large);
      await tester.pumpAndSettle();
      expect(large.hitTestable(), findsOneWidget);
      await tester.tap(large);
      await tester.pumpAndSettle();
      expect(prefs.size, ReadingSize.large);
    }
    expect(tester.takeException(), isNull);
  });

  testWidgets('bubble padding and turn gap shrink immediately', (tester) async {
    final prefs = await _transcript(tester);
    double gap() =>
        tester.getTopLeft(find.text('正文内容')).dy -
        tester.getTopLeft(find.text('请看这段代码')).dy;
    final before = gap();
    prefs.toggleDensity();
    await tester.pumpAndSettle();
    expect(gap(), lessThan(before));
  });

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
          closeTo(12.5 * size.scale, .001),
        );
        expect(tester.getSize(copy), before);
        expect(tester.takeException(), isNull);
      }
    },
  );

  testWidgets('Ctrl+K exposes all groups and runs all four reading commands', (
    tester,
  ) async {
    final prefs = await _shell(tester);
    await _ctrlK(tester);
    for (final group in PaletteGroup.values) {
      expect(find.text(group.label), findsOneWidget);
    }
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    await _run(tester, 'midu');
    expect(prefs.density, DisplayDensity.compact);
    await _run(tester, '增大字号');
    expect(prefs.size, ReadingSize.large);
    await _run(tester, 'zoom out');
    expect(prefs.size, ReadingSize.standard);
    await _run(tester, '减小');
    expect(prefs.size, ReadingSize.small);
    await _run(tester, '重置字号');
    expect(prefs.size, ReadingSize.standard);
  });

  testWidgets(
    'switching by workspace name selects the alias and keeps the draft',
    (tester) async {
      await _shell(tester);
      final field = find.descendant(
        of: find.byType(FlintComposer),
        matching: find.byType(TextField),
      );
      await tester.enterText(field, '当前草稿');
      await _run(tester, 'BetaProject');
      expect(find.text('在 测试项目 中开始工作'), findsOneWidget);
      expect(tester.widget<TextField>(field).controller!.text, '当前草稿');
    },
  );

  testWidgets(
    'a pinyin hit highlights the matching fragment, leaving other glyphs plain',
    (tester) async {
      await _mount(tester, _fixture(run: (_) {}));
      await tester.enterText(_input, 'shezhi');
      await tester.pumpAndSettle();
      final label = tester.widget<Text>(find.text('打开设置'));
      final spans = (label.textSpan! as TextSpan).children!
          .whereType<TextSpan>();
      expect(
        spans.where((s) => s.style?.backgroundColor != null).single.text,
        '设置',
      );
      expect(spans.first.text, '打开');
      expect(find.text('新建会话'), findsNothing);
    },
  );

  testWidgets('Up wraps to the last workspace and scrolls it into view', (
    tester,
  ) async {
    String? ran;
    await _mount(
      tester,
      _fixture(run: (value) => ran = value),
      size: const Size(340, 230),
    );
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
    await tester.pumpAndSettle();
    expect(find.text('Alpha').hitTestable(), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(ran, 'Alpha');
  });

  testWidgets(
    'Down wraps across groups and numpad Enter runs the first action',
    (tester) async {
      String? ran;
      await _mount(tester, _fixture(run: (value) => ran = value));
      for (var i = 0; i < 5; i++) {
        await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
        await tester.pump();
      }
      await tester.sendKeyEvent(LogicalKeyboardKey.numpadEnter);
      expect(ran, '新建会话');
    },
  );

  testWidgets(
    'navigation skips group headings and activates a recent session',
    (tester) async {
      String? ran;
      await _mount(tester, _fixture(run: (value) => ran = value));
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      await tester.pumpAndSettle();
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(ran, '项目会话');
    },
  );

  testWidgets(
    'Esc closes without running a command and returns to the composer',
    (tester) async {
      await _shell(tester);
      await _ctrlK(tester);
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
    await _ctrlK(tester);
    const composing = TextEditingValue(
      text: 'midu',
      selection: TextSelection.collapsed(offset: 4),
      composing: TextRange(start: 0, end: 4),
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
    await _ctrlK(tester);
    expect(_palette, findsOneWidget);
    expect(tester.widget<TextField>(_input).controller!.value, composing);
    expect(prefs.density, DisplayDensity.comfortable);
    tester.testTextInput.updateEditingValue(
      composing.copyWith(composing: TextRange.empty),
    );
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(_palette, findsNothing);
    expect(prefs.density, DisplayDensity.compact);
  });

  testWidgets('workspace scope filters recent sessions and history together', (
    tester,
  ) async {
    int? scope;
    String? ran;
    await _mount(
      tester,
      _fixture(
        run: (v) => ran = v,
        search: (query, id) async {
          scope = id;
          return [_hit];
        },
      ),
    );
    await tester.tap(find.text('全部'));
    await tester.pumpAndSettle();
    expect(find.text('其他会话'), findsNothing);
    expect(find.text('项目会话'), findsOneWidget);
    await tester.enterText(_input, '没有本地匹配');
    await tester.pump(const Duration(milliseconds: 180));
    await tester.pumpAndSettle();
    expect(scope, 1);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(ran, '历史命中');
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
      final selected = find.byWidgetPredicate(
        (w) => w is Semantics && w.properties.selected == true,
      );
      for (final key in [
        LogicalKeyboardKey.arrowDown,
        LogicalKeyboardKey.enter,
        LogicalKeyboardKey.arrowUp,
        LogicalKeyboardKey.numpadEnter,
      ]) {
        await tester.sendKeyEvent(key);
        await tester.pump();
        expect(
          find.descendant(of: selected, matching: find.text('新建会话')),
          findsOneWidget,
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
          search: (query, _) async {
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
        search: (_, _) async =>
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
          search: (query, _) async {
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
    expect(find.text('没有找到匹配的内容'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(closed, isFalse);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    expect(closed, isTrue);
  });

  testWidgets('late history cannot overwrite a cleared query', (tester) async {
    final pending = Completer<List<SearchHit>>();
    await _mount(
      tester,
      _fixture(run: (_) {}, search: (_, _) => pending.future),
    );
    await tester.enterText(_input, '旧查询');
    await tester.pump(const Duration(milliseconds: 180));
    await tester.enterText(_input, '');
    pending.complete([_hit]);
    await tester.pumpAndSettle();
    expect(find.text('历史命中'), findsNothing);
    expect(find.text('快捷操作'), findsOneWidget);
  });

  testWidgets(
    'history arrival leaves the keyboard selection on the same session',
    (tester) async {
      final pending = Completer<List<SearchHit>>();
      String? ran;
      await _mount(
        tester,
        _fixture(run: (v) => ran = v, search: (_, _) => pending.future),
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

  testWidgets(
    'the narrow shell restores compact large settings before opening the palette',
    (tester) async {
      final dir = Directory('build').createTempSync('display-shell-');
      addTearDown(() => dir.deleteSync(recursive: true));
      final file = File('${dir.path}/prefs.json')
        ..writeAsStringSync('{"density":"compact","fontPercent":110}');
      final prefs = await _shell(tester, file: file);
      await tester.binding.setSurfaceSize(const Size(480, 530));
      await tester.pumpAndSettle();
      expect(prefs.size, ReadingSize.large);
      expect(
        tester
            .getSize(find.byKey(const ValueKey('sidebar-active-pill')))
            .height,
        31,
      );
      await _ctrlK(tester);
      final initialY = tester.getTopLeft(_input).dy;
      await tester.enterText(_input, '密度');
      await tester.pumpAndSettle();
      expect(tester.getTopLeft(_input).dy, initialY);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'maximal saved panel widths leave room for narrow window commands',
    (tester) async {
      final prefs = await _shell(tester, leftWidth: 360, rightWidth: 520);
      final toggle = find.byKey(const ValueKey('global-search-toggle'));
      final original = tester.element(toggle);
      prefs.update(density: DisplayDensity.compact, size: ReadingSize.large);
      await tester.binding.setSurfaceSize(const Size(480, 550));
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      await _run(tester, '打开右侧检查器');
      expect(find.text('检查器').hitTestable(), findsOneWidget);
      expect(tester.takeException(), isNull);
      for (final width in [400.0, 1280.0, 800.0, 480.0]) {
        await tester.binding.setSurfaceSize(Size(width, 550));
        await tester.pumpAndSettle();
        expect(tester.element(toggle), same(original));
        if (width == 1280) {
          expect(tester.getSize(find.byType(FlintSidebar)).width, 360);
          expect(tester.getSize(find.byType(FlintInspector)).width, 520);
        }
        expect(find.text('检查器').hitTestable(), findsOneWidget);
        expect(tester.takeException(), isNull);
      }
      await _run(tester, '关闭右侧检查器');
      expect(toggle.hitTestable(), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  for (final brightness in Brightness.values) {
    testWidgets(
      'narrow palette is flat, neutral and overflow-free in $brightness',
      (tester) async {
        await _mount(
          tester,
          _fixture(run: (_) {}),
          brightness: brightness,
          size: const Size(290, 300),
        );
        await tester.enterText(_input, '设置');
        await tester.pumpAndSettle();
        _expectFlat(tester);
        for (final box in tester.widgetList<DecoratedBox>(
          find.descendant(of: _palette, matching: find.byType(DecoratedBox)),
        )) {
          if (box.decoration case BoxDecoration(color: final color?)) {
            expect(color.r, color.g);
            expect(color.g, color.b);
          }
        }
        expect(tester.takeException(), isNull);
      },
    );
  }
}
