import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/desktop_shortcuts.dart';
import 'package:flint/ui/display_prefs.dart';
import 'package:flint/ui/search_palette.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

final _composer = find.descendant(
  of: find.byType(FlintComposer),
  matching: find.byType(TextField),
);
final _fields = find.descendant(
  of: find.byType(FlintSettings),
  matching: find.byType(TextField),
);
final _palette = find.byType(FlintSearchPalette);

Future<void> _mount(WidgetTester tester, {List<ShortcutBinding>? saved}) async {
  await tester.binding.setSurfaceSize(const Size(1280, 840));
  final messenger = tester.binding.defaultBinaryMessenger;
  messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
    if (call.method == 'Clipboard.hasStrings') return {'value': true};
    if (call.method == 'Clipboard.getData') return {'text': '测试'};
    return null;
  });
  const window = MethodChannel('flint/window');
  messenger.setMockMethodCallHandler(window, (call) async => null);
  addTearDown(() {
    messenger.setMockMethodCallHandler(SystemChannels.platform, null);
    messenger.setMockMethodCallHandler(window, null);
    return tester.binding.setSurfaceSize(null);
  });
  DesktopSettings settings() => DesktopSettings(
    providers: const [],
    models: const [],
    routing: const RoleRouting(),
    leftWidth: 248,
    rightWidth: 340,
    shortcuts: saved,
  );
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(Brightness.light),
      home: FlintShell(
        dark: false,
        onToggleTheme: () {},
        command: (cmd) async {
          if (cmd is DesktopCommandSessions) {
            return DesktopReplySessions(
              settings: settings(),
              sessions: const [],
            );
          }
          if (cmd is DesktopCommandSetShortcuts) {
            saved = cmd.shortcuts;
            return DesktopReplySettings(settings: settings());
          }
          return const DesktopReplyAccepted();
        },
      ),
    ),
  );
  await tester.pumpAndSettle();
}

Future<void> _ctrl(WidgetTester tester, LogicalKeyboardKey key) async {
  await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await tester.sendKeyEvent(key);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('设置快捷搜索、方向键过滤与对话字号联动', (tester) async {
    await _mount(tester);
    await _ctrl(tester, LogicalKeyboardKey.comma);
    final search = _fields.first;
    await tester.sendKeyEvent(LogicalKeyboardKey.slash);
    await tester.pumpAndSettle();
    expect(tester.widget<TextField>(search).focusNode!.hasFocus, isTrue);
    await tester.enterText(search, 'CLI');
    await tester.pumpAndSettle();
    expect(find.text('工作区与扩展'), findsNothing);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pumpAndSettle();
    expect(find.text('探测本机 CLI'), findsOneWidget);
    await tester.enterText(search, '');
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
    await tester.pumpAndSettle();
    expect(find.text('添加厂商'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
    await tester.pumpAndSettle();
    expect(find.text('暗色外观'), findsOneWidget);
    expect(find.text('连接管理'), findsNothing);
    await tester.tap(find.text('110%'));
    await tester.pumpAndSettle();
    expect(
      tester.widget<FlintDisplay>(find.byType(FlintDisplay)).notifier!.size,
      ReadingSize.large,
    );
    final shortcut = _fields.at(1);
    await tester.tap(shortcut);
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.slash);
    expect(tester.widget<TextField>(shortcut).focusNode!.hasFocus, isTrue);
    await _ctrl(tester, LogicalKeyboardKey.keyF);
    expect(tester.widget<TextField>(search).focusNode!.hasFocus, isTrue);
    await tester.enterText(search, 'MCP');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(find.text('添加服务'), findsOneWidget);
    expect(find.text('引擎与编排'), findsNothing);
  });

  final windows = TargetPlatformVariant.only(TargetPlatform.windows);
  test('desktop chords match the daemon vocabulary without debug labels', () {
    expect(
      parseDesktopChord('mEtA+SHIFT+left')!.trigger,
      LogicalKeyboardKey.arrowLeft,
    );
    expect(parseDesktopChord('F24')!.trigger, LogicalKeyboardKey.f24);
    expect(parseDesktopChord('Alt+Ctrl+,')!.trigger, LogicalKeyboardKey.comma);
    for (final invalid in [
      'Ctrl+Ctrl+B',
      'Ctrl+',
      'F25',
      'Shift+K',
      'x',
      'Win+B',
    ]) {
      expect(parseDesktopChord(invalid), isNull);
    }
  });

  testWidgets(
    'a partial search override takes Ctrl+N and frees Ctrl+K for new session',
    (tester) async {
      await _mount(
        tester,
        saved: const [ShortcutBinding(action: 'search', chord: 'Ctrl+N')],
      );
      expect(find.byTooltip('全局搜索与快捷命令 (Ctrl+N)'), findsOneWidget);
      await _ctrl(tester, LogicalKeyboardKey.keyN);
      expect(_palette, findsOneWidget);
      await _ctrl(tester, LogicalKeyboardKey.keyK);
      expect(_palette, findsNothing);

      await _ctrl(tester, LogicalKeyboardKey.comma);
      await tester.tap(find.text('通用'));
      await tester.pumpAndSettle();
      expect(
        tester.widget<TextField>(_fields.at(1)).controller!.text,
        'Ctrl+K',
      );
      expect(
        tester.widget<TextField>(_fields.at(2)).controller!.text,
        'Ctrl+N',
      );
    },
    variant: windows,
  );

  test('chained overrides compare modifiers by meaning, not spelling', () {
    const saved = [
      ShortcutBinding(action: 'toggle_left', chord: 'Alt+cTrL+b'),
      ShortcutBinding(action: 'search', chord: 'Ctrl+B'),
    ];
    for (final items in [saved, saved.reversed.toList()]) {
      final bindings = DesktopShortcuts(items);
      expect(bindings[FlintShortcut.search], 'Ctrl+B');
      expect(bindings[FlintShortcut.toggleLeft], 'Alt+cTrL+b');
      expect(bindings[FlintShortcut.toggleRight], 'Ctrl+K');
      expect(bindings[FlintShortcut.newSession], 'Ctrl+N');
      expect(bindings[FlintShortcut.openSettings], 'Ctrl+,');
    }
  });

  testWidgets(
    'saved mixed-case modifier chords replace defaults and update hints',
    (tester) async {
      await _mount(
        tester,
        saved: const [
          ShortcutBinding(action: 'TOGGLE_LEFT', chord: 'Shift+cTrL+L'),
          ShortcutBinding(action: 'toggle_right', chord: 'F9'),
          ShortcutBinding(action: 'new_session', chord: 'F10'),
        ],
      );
      await _ctrl(tester, LogicalKeyboardKey.keyB);
      expect(find.byTooltip('收起左侧栏 (Shift+cTrL+L)'), findsOneWidget);
      await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
      await _ctrl(tester, LogicalKeyboardKey.keyL);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
      expect(find.byTooltip('展开左侧栏 (Shift+cTrL+L)'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.f9);
      await tester.pumpAndSettle();
      expect(find.byTooltip('打开检查器 (F9)'), findsNothing);
      expect(find.byTooltip('关闭检查器 (F9)'), findsWidgets);
      await _ctrl(tester, LogicalKeyboardKey.keyK);
      expect(_palette, findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.f10);
      await tester.pumpAndSettle();
      expect(_palette, findsNothing);
    },
    variant: windows,
  );

  testWidgets('search works before any click and after losing editor focus', (
    tester,
  ) async {
    await _mount(tester);
    await _ctrl(tester, LogicalKeyboardKey.keyK);
    expect(_palette, findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(_palette, findsNothing);
    FocusManager.instance.primaryFocus!.unfocus();
    await tester.pumpAndSettle();
    await _ctrl(tester, LogicalKeyboardKey.comma);
    expect(find.byType(FlintSettings), findsOneWidget);
  }, variant: windows);

  testWidgets(
    'chat and provider fields replace selections and repeat backspace',
    (tester) async {
      await _mount(tester);
      Future<void> edit(Finder field, {bool obscure = false}) async {
        await tester.ensureVisible(field);
        await tester.tap(field);
        await tester.pump();
        await tester.enterText(field, '甲abc尾');
        final input = tester.widget<TextField>(field);
        expect(input.obscureText, obscure);
        expect(input.focusNode!.hasPrimaryFocus, isTrue);
        final controller = input.controller!;
        controller.selection = const TextSelection(
          baseOffset: 4,
          extentOffset: 1,
        );
        await tester.pump();
        await _ctrl(tester, LogicalKeyboardKey.keyV);
        expect(controller.text, '甲测试尾');
        expect(controller.selection, const TextSelection.collapsed(offset: 3));
        await tester.sendKeyDownEvent(LogicalKeyboardKey.backspace);
        await tester.pump();
        expect(controller.text, '甲测尾');
        await tester.sendKeyRepeatEvent(LogicalKeyboardKey.backspace);
        await tester.sendKeyUpEvent(LogicalKeyboardKey.backspace);
        await tester.pump();
        expect(controller.text, '甲尾');
        await _ctrl(tester, LogicalKeyboardKey.keyA);
        await tester.sendKeyEvent(LogicalKeyboardKey.backspace);
        await tester.pump();
        expect(controller.text, isEmpty);
      }

      await edit(_composer);
      await tester.tap(find.text('设置'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('添加厂商'));
      await tester.pumpAndSettle();
      await edit(_fields.at(1));
      await edit(_fields.at(2));
      await edit(_fields.at(3), obscure: true);
    },
    variant: windows,
  );

  testWidgets('saving and resetting a chord takes effect without restarting', (
    tester,
  ) async {
    await _mount(tester);
    await tester.tap(find.text('设置'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('通用'));
    await tester.pumpAndSettle();
    await tester.enterText(_fields.at(2), 'f8');
    await tester.tap(find.text('保存快捷键'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('返回应用'));
    await tester.pumpAndSettle();
    await _ctrl(tester, LogicalKeyboardKey.keyK);
    expect(_palette, findsNothing);
    await tester.sendKeyEvent(LogicalKeyboardKey.f8);
    await tester.pumpAndSettle();
    expect(_palette, findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    await _ctrl(tester, LogicalKeyboardKey.comma);
    await tester.tap(find.text('通用'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('恢复默认'));
    await tester.pumpAndSettle();
    await _ctrl(tester, LogicalKeyboardKey.keyK);
    expect(_palette, findsOneWidget);
  }, variant: windows);

  testWidgets('editing wins over a conflicting binding and IME keeps focus', (
    tester,
  ) async {
    await _mount(
      tester,
      saved: const [ShortcutBinding(action: 'search', chord: 'CTRL+v')],
    );
    await tester.tap(_composer);
    await tester.pump();
    await _ctrl(tester, LogicalKeyboardKey.keyV);
    expect(tester.widget<TextField>(_composer).controller!.text, '测试');
    expect(_palette, findsNothing);
    await tester.tap(find.text('设置'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('添加厂商'));
    await tester.pumpAndSettle();
    await tester.tap(_fields.at(1));
    await tester.pump();
    const preedit = TextEditingValue(
      text: 'pin',
      selection: TextSelection.collapsed(offset: 3),
      composing: TextRange(start: 0, end: 3),
    );
    tester.testTextInput.updateEditingValue(preedit);
    await tester.pump();
    await _ctrl(tester, LogicalKeyboardKey.comma);
    expect(find.byType(FlintSettings), findsOneWidget);
    expect(tester.widget<TextField>(_fields.at(1)).controller!.value, preedit);
  }, variant: windows);
}
