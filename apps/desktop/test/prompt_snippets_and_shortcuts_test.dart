import 'dart:io';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/desktop_shortcuts.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/prompt_snippets.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/shortcuts_overlay.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _snippet = PromptSnippet(
  id: 'review-selection',
  title: '审查选区',
  category: '复核',
  body: '{{file}} · {{ selection }} → {{语言}} / {{语言}}',
);

class _MemoryStore extends PromptSnippetStore {
  PromptSnippets library = PromptSnippets.defaults;
  bool fail = false;

  @override
  Future<PromptSnippets> load() async => library;

  @override
  Future<void> save(PromptSnippets snippets) async {
    if (fail) throw const FileSystemException();
    library = snippets;
  }
}

Finder _key(String name) => find.byKey(ValueKey(name));
Finder _button(String label) => find.widgetWithText(FlintButton, label);
Finder _field(String key) =>
    find.descendant(of: _key(key), matching: find.byType(TextField));
final _composer = find.descendant(
  of: find.byType(FlintComposer),
  matching: find.byType(TextField),
);

class _Host {
  final store = _MemoryStore();
  final calls = <DesktopCommandSetShortcuts>[];
  String? clipboard;
  List<ShortcutBinding>? saved;

  DesktopSettings get settings => DesktopSettings(
    providers: const [],
    models: const [],
    routing: const RoleRouting(),
    leftWidth: 248,
    rightWidth: 340,
    shortcuts: saved,
  );

  Future<void> mount(WidgetTester tester) async {
    await tester.binding.setSurfaceSize(const Size(960, 680));
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') {
        clipboard = call.arguments['text'] as String;
      }
      if (call.method == 'Clipboard.getData') return {'text': clipboard};
      return null;
    });
    addTearDown(() {
      messenger.setMockMethodCallHandler(SystemChannels.platform, null);
      return tester.binding.setSurfaceSize(null);
    });
    await tester.pumpWidget(
      MaterialApp(
        theme: buildFlintTheme(Brightness.light),
        home: FlintShell(
          dark: false,
          onToggleTheme: () {},
          snippetStore: store,
          command: (command) async {
            if (command is DesktopCommandSessions) {
              return DesktopReplySessions(
                settings: settings,
                sessions: const [],
              );
            }
            if (command is DesktopCommandSetShortcuts) {
              calls.add(command);
              saved = command.shortcuts;
              return DesktopReplySettings(settings: settings);
            }
            return const DesktopReplyAccepted();
          },
        ),
      ),
    );
    await tester.pumpAndSettle();
  }
}

Future<void> _tap(WidgetTester tester, Finder target) async {
  await tester.ensureVisible(target);
  await tester.pumpAndSettle();
  await tester.tap(target);
  await tester.pumpAndSettle();
  expect(tester.takeException(), isNull);
}

Future<void> _ctrl(WidgetTester tester, LogicalKeyboardKey key) async {
  await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await tester.sendKeyEvent(key);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await tester.pumpAndSettle();
}

void main() {
  final windows = TargetPlatformVariant.only(TargetPlatform.windows);
  test('local writes replace atomically, reload, and preserve an intentionally empty library', () async {
    final dir = await Directory.current.createTemp('snippet-store-');
    addTearDown(() => dir.delete(recursive: true));
    final file = File('${dir.path}/prompts.json');
    final store = PromptSnippetStore(file);
    expect((await store.load()).items.map((s) => s.title), [
      '代码审查',
      '定位根因并补回归测试',
      '重构并保持接口兼容',
    ]);
    expect(file.existsSync(), isFalse);
    final added = PromptSnippets.defaults.put(_snippet);
    await store.save(added);
    final loaded = await PromptSnippetStore(file).load();
    expect(loaded.encode(), added.encode());
    final changed = loaded.put(
      const PromptSnippet(title: '修改', category: '测试', body: 'hello'),
      index: 3,
    );
    await store.save(changed);
    expect((await store.load()).items.last.title, '修改');
    expect(changed.remove(3).encode(), PromptSnippets.defaults.encode());
    expect(() => changed.put(changed.items.last), throwsFormatException);
    final oversized = PromptSnippets([
      for (var i = 0; i < 24; i++)
        PromptSnippet(title: '测试$i', category: '测试', body: '文' * 16384),
    ]);
    await expectLater(store.save(oversized), throwsFormatException);
    expect((await store.load()).encode(), changed.encode());
    await store.save(PromptSnippets([]));
    expect((await store.load()).items, isEmpty);

    expect(dir.listSync(), hasLength(1));
  });

  test('bad JSON, invalid records, invalid UTF-8 and oversized files fall back without rewriting', () async {
    final dir = await Directory.current.createTemp('snippet-invalid-');
    addTearDown(() => dir.delete(recursive: true));
    final file = File('${dir.path}/prompts.json');
    final store = PromptSnippetStore(file);
    for (final json in [
      '{',
      '[]',
      '{"version":2,"snippets":[]}',
      '{"version":1,"snippets":[{"title":"x","body":1}]}',
      '{"version":1,"snippets":[{"title":"x","body":" ","category":"y"}]}',
      '{"version":1,"snippets":[{"id":"same","title":"a","category":"y","body":"x"},{"id":"same","title":"b","category":"y","body":"x"}]}',
    ]) {
      await file.writeAsString(json);
      expect(() => PromptSnippets.decode(json), throwsFormatException);
      expect(await store.load(), same(PromptSnippets.defaults));
      expect(await file.readAsString(), json);
    }
    await file.writeAsBytes([0xff]);
    expect(await store.load(), same(PromptSnippets.defaults));
    await file.writeAsString(' ' * (1024 * 1024 + 1));
    expect(await store.load(), same(PromptSnippets.defaults));
    await file.delete();
    await Directory(file.path).create();
    await expectLater(
      store.save(PromptSnippets.defaults),
      throwsA(isA<FileSystemException>()),
    );
    expect(await Directory(file.path).exists(), isTrue);
  });

  test(
    'round trip preserves all variables, formatting and literal prompt text',
    () {
      final encoded = PromptSnippets([_snippet]).encode();
      final snippet = PromptSnippets.decode(encoded).items.single;
      expect(snippet.variables, {'file', 'selection', '语言'});
      expect(
        snippet.expand({
          'file': 'src/a.dart',
          'selection': '{{语言}}\n甲',
          '语言': '中文',
        }),
        'src/a.dart · {{语言}}\n甲 → 中文 / 中文',
      );
      expect(
        PromptSnippet(
          title: '特殊替换',
          category: '测试',
          body: '{{value}}',
        ).expand({'value': r'$1\path'}),
        r'$1\path',
      );
      expect(
        () => PromptSnippet(
          title: '超大替换',
          category: '测试',
          body: '{{value}}',
        ).expand({'value': '界' * 400000}),
        throwsFormatException,
      );
      expect(snippet.expand({}), snippet.body);
    },
  );

  testWidgets(
    'settings create, edit, export, remove, validate and explicitly restore an import',
    (tester) async {
      final host = _Host();
      await host.mount(tester);
      await _tap(tester, find.text('设置'));
      await _tap(tester, find.text('技能与 MCP'));
      await _tap(tester, find.text('提示模板'));
      await _tap(tester, _button('新增模板'));
      await _tap(tester, _button('保存模板'));
      expect(find.textContaining('名称和分类需'), findsOneWidget);
      await tester.enterText(_field('snippet-field-名称'), _snippet.title);
      await tester.enterText(_field('snippet-field-分类'), _snippet.category);
      await tester.enterText(_field('snippet-field-正文'), _snippet.body);
      await _tap(tester, _button('保存模板'));
      expect(host.store.library.items.last.body, _snippet.body);
      await _tap(tester, find.byTooltip('编辑审查选区'));
      await tester.enterText(_field('snippet-field-名称'), '更新后的片段');
      await _tap(tester, _button('保存模板'));
      expect(host.store.library.items.last.title, '更新后的片段');
      await _tap(tester, _button('导出 JSON'));
      final json = host.clipboard!;
      expect(PromptSnippets.decode(json).items.last.category, '复核');
      await _tap(tester, find.byTooltip('删除更新后的片段'));
      await _tap(tester, _button('删除').last);
      expect(host.store.library.items, hasLength(3));
      host.clipboard = '{';
      await _tap(tester, _button('导入 JSON'));
      expect(find.textContaining('原模板已保留'), findsOneWidget);
      expect(host.store.library.items, hasLength(3));
      host.clipboard = json;
      await _tap(tester, _button('导入 JSON'));
      await _tap(tester, _button('取消'));
      expect(host.store.library.items, hasLength(3));
      await _tap(tester, _button('导入 JSON'));
      await _tap(tester, _button('替换模板库'));
      expect(host.store.library.encode(), json);
      host.store.fail = true;
      await _tap(tester, find.byTooltip('删除更新后的片段'));
      await _tap(tester, _button('删除').last);
      expect(find.textContaining('无法保存'), findsOneWidget);
      expect(host.store.library.encode(), json);
      await _tap(tester, _button('返回应用'));
      await tester.enterText(_composer, '/复核');
      await tester.pumpAndSettle();
      expect(_key('slash-snippet-code-review'), findsNothing);
      expect(_button('更新后的片段 · 复核'), findsOneWidget);
      await tester.enterText(_composer, '/审查选区');
      await tester.pumpAndSettle();
      expect(_button('更新后的片段 · 复核'), findsNothing);
      await tester.enterText(_composer, '/语言');
      await tester.pumpAndSettle();
      expect(_button('更新后的片段 · 复核'), findsOneWidget);
      expect(_key('slash-snippet-code-review'), findsNothing);
    },
  );

  testWidgets(
    'empty library guides users to settings without sending the query',
    (tester) async {
      final host = _Host();
      host.store.library = PromptSnippets([]);
      await host.mount(tester);
      await tester.enterText(_composer, '/模板');
      await tester.pumpAndSettle();
      expect(find.text('请在设置的「常用提示模板」中添加模板。'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(tester.widget<TextField>(_composer).controller!.text, '/模板');
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(find.text('请在设置的「常用提示模板」中添加模板。'), findsNothing);
    },
  );

  testWidgets(
    'slash replaces reversed selection, fills custom variables, preserves caret and undo',
    (tester) async {
      final host = _Host();
      host.store.library = PromptSnippets([
        _snippet,
        ...PromptSnippets.defaults.items,
      ]);
      await host.mount(tester);
      await tester.enterText(_composer, '甲代码乙');
      final field = tester.widget<TextField>(_composer);
      final ctrl = field.controller!;
      ctrl.selection = const TextSelection(baseOffset: 3, extentOffset: 1);
      await tester.pump(const Duration(milliseconds: 600));
      final selected = ctrl.value;
      const slash = TextEditingValue(
        text: '甲/乙',
        selection: TextSelection.collapsed(offset: 2),
      );
      tester.testTextInput.updateEditingValue(slash);
      await tester.pumpAndSettle();
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(ctrl.value, selected);
      tester.testTextInput.updateEditingValue(slash);
      await tester.pumpAndSettle();
      expect(_key('slash-newChat'), findsNothing);
      await _tap(tester, _key('slash-snippet-review-selection'));
      expect(_field('snippet-field-selection'), findsNothing);
      await tester.enterText(_field('snippet-field-file'), 'a.dart');
      await tester.enterText(_field('snippet-field-语言'), '中');
      await _tap(tester, _button('插入模板'));
      expect(ctrl.text, '甲a.dart · 代码 → 中 / 中乙');
      expect(
        ctrl.selection,
        TextSelection.collapsed(offset: ctrl.text.length - 1),
      );
      expect(field.focusNode!.hasPrimaryFocus, isTrue);
      await tester.pump(const Duration(milliseconds: 600));
      await _ctrl(tester, LogicalKeyboardKey.keyZ);
      expect(ctrl.text, '甲代码乙');
      ctrl.value = const TextEditingValue(
        text: '甲 /调试代码乙',
        selection: TextSelection.collapsed(offset: 5),
      );
      await tester.pumpAndSettle();
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(ctrl.text, '甲 ${PromptSnippets.defaults.items[1].body}代码乙');
    },
    variant: windows,
  );

  testWidgets(
    'cancelling a variable form or changing the draft prevents stale insertion',
    (tester) async {
      final host = _Host();
      await host.mount(tester);
      await tester.enterText(_composer, '原始内容 /重构');
      final controller = tester.widget<TextField>(_composer).controller!;
      await tester.pumpAndSettle();
      await _tap(tester, _key('slash-snippet-refactor-compatible'));
      expect(_field('snippet-field-file'), findsOneWidget);
      await _tap(tester, _button('取消'));
      expect(controller.text, '原始内容 /重构');
      await _tap(tester, _key('slash-snippet-refactor-compatible'));
      await tester.enterText(_field('snippet-field-file'), 'a.dart');
      controller.text = '新的草稿';
      await _tap(tester, _button('插入模板'));
      expect(controller.text, '新的草稿');
    },
  );

  testWidgets(
    'Ctrl+/ toggles the live route and allows navigating to the current shortcut editor',
    (tester) async {
      final host = _Host()
        ..saved = const [ShortcutBinding(action: 'search', chord: 'Ctrl+N')];
      await host.mount(tester);
      await _ctrl(tester, LogicalKeyboardKey.slash);
      final overlay = find.byType(FlintShortcutsOverlay);
      expect(overlay, findsOneWidget);
      for (final label in [
        '导航',
        '对话',
        '编辑器',
        '检查器',
        'Ctrl+K',
        'Ctrl+N',
        'Ctrl+/',
      ]) {
        expect(
          find.descendant(of: overlay, matching: find.text(label)),
          findsOneWidget,
        );
      }
      await _ctrl(tester, LogicalKeyboardKey.slash);
      expect(overlay, findsNothing);
      await _tap(tester, _key('top-shortcuts-toggle'));
      await _tap(tester, _button('自定义快捷键'));
      expect(find.byType(FlintSettings), findsOneWidget);
      expect(
        tester
            .widget<TextField>(_field('shortcut-new_session'))
            .controller!
            .text,
        'Ctrl+K',
      );
      final search = _field('shortcut-search');
      await tester.enterText(search, 'Alt+ctrl+B');
      await tester.pumpAndSettle();
      expect(find.text('与「折叠 / 展开右侧检查器」冲突'), findsOneWidget);
      expect(find.text('与「全局搜索与命令」冲突'), findsOneWidget);
      final save = _button('保存快捷键');
      expect(tester.widget<FlintButton>(save).onPressed, isNull);
      await _tap(tester, save);
      expect(host.calls, isEmpty);
      await tester.enterText(search, 'CTRL+/');
      await tester.pumpAndSettle();
      expect(find.text('与「快捷键速查」冲突'), findsOneWidget);
      expect(tester.widget<FlintButton>(save).onPressed, isNull);
      await tester.enterText(search, 'F8');
      await _tap(tester, save);
      expect(host.calls.single.shortcuts!.any((s) => s.chord == 'F8'), isTrue);
      await _ctrl(tester, LogicalKeyboardKey.slash);
      expect(
        find.descendant(of: overlay, matching: find.text('F8')),
        findsOneWidget,
      );
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(overlay, findsNothing);
      await _tap(tester, find.text('模型与厂商'));
      await _ctrl(tester, LogicalKeyboardKey.slash);
      await _tap(tester, _button('自定义快捷键'));
      expect(save, findsOneWidget);
    },
    variant: windows,
  );

  testWidgets(
    'a legacy Ctrl+/ binding is visible for repair and cannot shadow help',
    (tester) async {
      final host = _Host()
        ..saved = const [
          ShortcutBinding(action: 'search', chord: 'Ctrl+/'),
          ShortcutBinding(action: 'extra_action', chord: 'F11'),
        ];
      await host.mount(tester);
      await _tap(tester, _composer);
      await _ctrl(tester, LogicalKeyboardKey.slash);
      expect(
        find.descendant(
          of: find.byType(FlintShortcutsOverlay),
          matching: find.text('Ctrl+K'),
        ),
        findsOneWidget,
      );
      await _tap(tester, _button('自定义快捷键'));
      expect(find.text('与「快捷键速查」冲突'), findsOneWidget);
      expect(tester.widget<FlintButton>(_button('保存快捷键')).onPressed, isNull);
      await tester.enterText(_field('shortcut-search'), 'f11');
      await tester.pumpAndSettle();
      expect(find.text('与「extra_action」冲突'), findsOneWidget);
      expect(tester.widget<FlintButton>(_button('保存快捷键')).onPressed, isNull);
      await tester.enterText(_field('shortcut-search'), 'Ctrl+K');
      await _tap(tester, _button('保存快捷键'));
      expect(
        host.calls.single.shortcuts!.any(
          (binding) => binding.action == 'extra_action',
        ),
        isTrue,
      );
    },
    variant: windows,
  );

  testWidgets('IME preedit owns Ctrl+/ in composer and settings', (
    tester,
  ) async {
    await _Host().mount(tester);
    Future<void> check(Finder field) async {
      await _tap(tester, field);
      const value = TextEditingValue(
        text: 'zhong',
        selection: TextSelection.collapsed(offset: 5),
        composing: TextRange(start: 0, end: 5),
      );
      tester.testTextInput.updateEditingValue(value);
      await tester.pump();
      await _ctrl(tester, LogicalKeyboardKey.slash);
      expect(find.byType(FlintShortcutsOverlay), findsNothing);
      expect(tester.widget<TextField>(field).controller!.value, value);
    }

    await check(_composer);
    await _tap(tester, find.text('设置'));
    await check(
      find
          .descendant(
            of: find.byType(FlintSettings),
            matching: find.byType(TextField),
          )
          .first,
    );
  }, variant: windows);

  test('conflict comparison rejects reserved, invalid, and duplicate chord semantics', () {
    for (final key in [
      'Ctrl+1',
      'Ctrl+=',
      'Ctrl+Shift+=',
      'Ctrl+-',
      'Ctrl+0',
      'Alt+Down',
      'Shift+F10',
      'Ctrl+V',
      'Ctrl+',
      'Shift+Q',
    ]) {
      expect(shortcutIssues({FlintShortcut.search: key}), isNotEmpty);
    }
    expect(
      shortcutIssues({
        FlintShortcut.newSession: 'Alt+Ctrl+B',
        FlintShortcut.search: 'cTrL+Alt+b',
      }),
      hasLength(2),
    );
  });
}
