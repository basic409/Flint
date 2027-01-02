import 'dart:io';
import 'dart:ui' as ui;

import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/desktop_shortcuts.dart';
import 'package:flint/ui/display_prefs.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/updates.dart';
import 'package:flutter/rendering.dart'
    show RenderParagraph, RenderRepaintBoundary;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'visual_matchers.dart';

const _preview = bool.fromEnvironment('FLINT_SETTINGS_PREVIEW');

Finder _page(int index) => find.byKey(ValueKey('settings-page-$index'));
Finder _shortcut(FlintShortcut shortcut) =>
    find.byKey(ValueKey('shortcut-${shortcut.action}'));

void _checkNavigation(WidgetTester tester) {
  for (final title in ['引擎与编排', '工作区与扩展', '应用']) {
    expect(find.text(title), findsOneWidget);
  }
  const pages = ['模型与厂商', '本地 CLI 引擎', '角色编排', '工作区', '插件', '技能与 MCP', '通用'];
  final icons = <IconData>{};
  for (final (index, title) in pages.indexed) {
    final page = _page(index);
    expect(
      find.descendant(of: page, matching: find.text(title)),
      findsOneWidget,
    );
    final icon = find.descendant(of: page, matching: find.byType(Icon));
    icons.add(tester.widget<Icon>(icon).icon!);
  }
  expect(icons, hasLength(7));
  expect(_page(7), findsNothing);
}

void _checkSurfaces(WidgetTester tester) {
  for (final widget in tester.allWidgets) {
    switch (widget) {
      case DecoratedBox(:final decoration):
        if (decoration is BoxDecoration) {
          expect(decoration.boxShadow, anyOf(isNull, isEmpty));
        } else if (decoration is ShapeDecoration) {
          expect(decoration.shadows, anyOf(isNull, isEmpty));
        }
      case Material(:final elevation):
        expect(elevation, 0);
      case PhysicalModel(:final elevation):
        expect(elevation, 0);
      case PhysicalShape(:final elevation):
        expect(elevation, 0);
      case MouseRegion(:final cursor):
        expect(cursor, isDesktopCursor);
    }
  }
}

void _checkCenter(
  WidgetTester tester,
  Finder field,
  String value, {
  bool isHint = false,
}) {
  final frame = tester.getRect(field);
  final text = find.descendant(of: field, matching: find.byType(EditableText));
  final editor = tester.widget<EditableText>(text);
  final render = tester.state<EditableTextState>(text).renderEditable;
  expect(frame.height, 36);
  expect(editor.maxLines, 1);
  expect(editor.style.fontSize, 14);
  expect(editor.controller.text, isHint ? '' : value);
  final selection = TextSelection(baseOffset: 0, extentOffset: value.length);
  // Measure the painted hint when the search editor has no selectable text.
  final hint = isHint
      ? tester.renderObject<RenderParagraph>(
          find.descendant(of: field, matching: find.text(value)),
        )
      : null;
  final boxes =
      hint?.getBoxesForSelection(selection) ??
      render.getBoxesForSelection(selection);
  expect(boxes, isNotEmpty);
  final caret = render.getLocalRectForCaret(
    editor.controller.selection.isValid
        ? editor.controller.selection.extent
        : const TextPosition(offset: 0),
  );
  final offsets = <String, double>{
    'editor': tester.getCenter(text).dy - frame.center.dy,
    for (final (index, box) in boxes.indexed)
      'line$index':
          (hint ?? render).localToGlobal(box.toRect().center).dy -
          frame.center.dy,
    'caret': render.localToGlobal(caret.center).dy - frame.center.dy,
  };
  if (_preview) debugPrint('$value $offsets');
  for (final entry in offsets.entries) {
    expect(
      entry.value.abs(),
      lessThanOrEqualTo(1.5),
      reason: '$value ${entry.key}',
    );
  }
}

Future<void> _capture(WidgetTester tester, Key key, String name) async {
  final surface = tester.renderObject<RenderRepaintBoundary>(find.byKey(key));
  await tester.runAsync(() async {
    final image = await surface.toImage();
    expect((image.width, image.height), (1440, 900));
    // These fixtures contain no danger or diff states.
    final rgba = (await image.toByteData())!.buffer.asUint8List();
    for (var i = 0; i < rgba.length; i += 4) {
      if (rgba[i] != rgba[i + 1] || rgba[i] != rgba[i + 2]) {
        fail(
          '$name has a tinted pixel at (${i ~/ 4 % image.width}, ${i ~/ 4 ~/ image.width})',
        );
      }
    }
    final data = await image.toByteData(format: ui.ImageByteFormat.png);
    image.dispose();
    final file = File('../../TMP/ui_preview_shots/$name.png');
    await file.parent.create(recursive: true);
    await file.writeAsBytes(data!.buffer.asUint8List());
  });
}

void main() {
  if (_preview) {
    setUpAll(() async {
      final fonts = '${Platform.environment['SystemRoot']}/Fonts';
      // flutter_test can resolve an unregistered family to its test font for
      // some Han characters. Bind the first CJK fallback to local YaHei.
      for (final entry in {
        FlintText.ui: ['$fonts/segoeui.ttf', '$fonts/seguisb.ttf'],
        FlintText.fallback.first: ['$fonts/msyh.ttc', '$fonts/msyhbd.ttc'],
        FlintText.mono: ['$fonts/CascadiaMono.ttf'],
        'Segoe UI Symbol': ['$fonts/seguisym.ttf'],
        'Consolas': ['$fonts/consola.ttf'],
        'MaterialIcons': [
          'build/unit_test_assets/fonts/MaterialIcons-Regular.otf',
        ],
      }.entries) {
        final loader = FontLoader(entry.key);
        for (final path in entry.value) {
          loader.addFont(File(path).readAsBytes().then(ByteData.sublistView));
        }
        await loader.load();
      }
    });
  }

  for (final tone in Brightness.values) {
    testWidgets('设置中心 1440 × 900 · ${tone.name} · 悬停与聚焦保持边界不变', (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(1440, 900);
      addTearDown(tester.view.resetDevicePixelRatio);
      addTearDown(tester.view.resetPhysicalSize);
      final prefs = DisplayPrefs();
      addTearDown(prefs.dispose);
      final updates = FlintUpdates(
        (_) async => const DesktopReplyAccepted(),
        () => false,
        () async {},
      );
      addTearDown(updates.dispose);
      final boundary = GlobalKey();
      await tester.pumpWidget(
        RepaintBoundary(
          key: boundary,
          child: MaterialApp(
            debugShowCheckedModeBanner: false,
            theme: buildFlintTheme(tone),
            home: FlintDisplay(
              notifier: prefs,
              child: FlintSettings(
                settings: const DesktopSettings(
                  providers: [],
                  models: [],
                  cliEngines: [
                    CliEngineProfile(
                      id: 'planner',
                      name: 'Claude Code',
                      kind: CliEngineKind.claudeCode,
                      program: 'claude',
                      enabled: true,
                    ),
                    CliEngineProfile(
                      id: 'executor',
                      name: 'Codex',
                      kind: CliEngineKind.codex,
                      program: 'codex',
                      enabled: true,
                    ),
                  ],
                  routing: RoleRouting(
                    plannerCli: 'planner',
                    executorCli: 'executor',
                  ),
                  leftWidth: 248,
                  rightWidth: 320,
                ),
                dark: tone == Brightness.dark,
                updates: updates,
                onToggleTheme: () {},
                onToggleHideToTray: () {},
                onClose: () {},
                onSettingsUpdated: (_) {},
                onCommand: (_) async => const DesktopReplyAccepted(),
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      _checkNavigation(tester);
      await tester.tap(_page(2));
      await tester.pumpAndSettle();
      expect(find.text('规划与执行'), findsOneWidget);
      _checkSurfaces(tester);
      if (_preview && tone == Brightness.light) {
        await _capture(tester, boundary, 'settings_orchestration_light');
      }
      await tester.tap(_page(6));
      await tester.pumpAndSettle();
      final field = _shortcut(FlintShortcut.newSession);
      final hovered = _shortcut(FlintShortcut.search);
      final search = find.widgetWithText(FlintField, '搜索设置');
      final target = find.descendant(
        of: field,
        matching: find.byType(TextField),
      );
      final rect = tester.getRect(field);
      final mouse = await tester.createGesture(
        kind: ui.PointerDeviceKind.mouse,
      );
      await mouse.addPointer(location: Offset.zero);
      addTearDown(mouse.removePointer);
      await mouse.moveTo(rect.center);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 70));
      _checkSurfaces(tester);
      await tester.pumpAndSettle();
      expect(MediaQuery.sizeOf(tester.element(target)), const Size(1440, 900));
      expect(tester.getRect(field), rect);
      final deterministic = EditableText.debugDeterministicCursor;
      addTearDown(() => EditableText.debugDeterministicCursor = deterministic);
      EditableText.debugDeterministicCursor = true;
      await mouse.down(rect.center);
      await mouse.up();
      await tester.pump();
      await mouse.moveTo(tester.getCenter(hovered));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 70));
      _checkSurfaces(tester);
      await tester.pumpAndSettle();
      _checkSurfaces(tester);
      _checkCenter(tester, search, '搜索设置', isHint: true);
      for (final shortcut in FlintShortcut.values) {
        _checkCenter(tester, _shortcut(shortcut), shortcut.fallback);
      }
      expect(tester.widget<TextField>(target).focusNode!.hasFocus, isTrue);
      for (final input in tester.widgetList<TextField>(
        find.byType(TextField),
      )) {
        expect(
          input.selectionControls,
          same(desktopTextSelectionHandleControls),
        );
        expect(input.enableInteractiveSelection, isTrue);
        expect(input.decoration!.isCollapsed, isTrue);
      }
      for (final text in ['调整对话正文和代码的阅读字号。', '版本与发布']) {
        final style = tester.widget<Text>(find.text(text)).style!;
        expect(style.fontFamily, FlintText.ui);
        expect(style.fontFamilyFallback, FlintText.fallback);
      }
      expect(tester.getRect(field), rect);
      final clip = find
          .descendant(of: field, matching: find.byType(ClipRRect))
          .first;
      expect(tester.getRect(clip), rect);
      expect(
        tester.widget<ClipRRect>(clip).borderRadius,
        BorderRadius.circular(10),
      );
      BoxDecoration frameDecoration(Finder owner) {
        final border = find.descendant(
          of: owner,
          matching: find.byWidgetPredicate(
            (w) =>
                w is DecoratedBox &&
                w.position == DecorationPosition.foreground &&
                w.decoration is BoxDecoration &&
                (w.decoration as BoxDecoration).border != null,
          ),
        );
        return tester.widget<DecoratedBox>(border).decoration as BoxDecoration;
      }

      final decoration = frameDecoration(field);
      final hover = frameDecoration(hovered);
      final idle = frameDecoration(_shortcut(FlintShortcut.toggleLeft));
      expect(
        (hover.border as Border).top.color.a,
        greaterThan((idle.border as Border).top.color.a),
      );
      expect((decoration.border as Border).top.width, 1);
      final stroke = (decoration.border as Border).top.color;
      expect(stroke.r, stroke.g);
      expect(stroke.g, stroke.b);
      expect(stroke.a, greaterThan(0.5));
      expect(decoration.borderRadius, BorderRadius.circular(10));
      expect(decoration.boxShadow, isNull);
      final theme = Theme.of(tester.element(target));
      expect(theme.splashFactory, NoSplash.splashFactory);
      expect(theme.hoverColor, Colors.transparent);
      expect(theme.focusColor, Colors.transparent);
      expect(theme.highlightColor, Colors.transparent);
      expect(theme.shadowColor, Colors.transparent);
      expect(theme.colorScheme.surfaceTint, Colors.transparent);
      expect(
        theme.textButtonTheme.style!.overlayColor!.resolve({
          WidgetState.hovered,
        }),
        Colors.transparent,
      );
      expect(find.text('连接管理'), findsNothing);
      if (_preview) {
        await _capture(tester, boundary, 'settings_lean_${tone.name}');
      }
      await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
      await tester.pumpAndSettle();
      final selection = tester.widget<TextField>(target).controller!.selection;
      expect(selection.end - selection.start, 1);
      expect(tester.getRect(field), rect);
      await tester.enterText(search, '快捷键');
      await tester.pumpAndSettle();
      _checkCenter(tester, search, '快捷键');
      _checkSurfaces(tester);
    });
  }
}
