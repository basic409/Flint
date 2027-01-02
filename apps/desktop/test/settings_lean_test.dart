import 'dart:io';
import 'dart:ui' as ui;

import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/display_prefs.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/updates.dart';
import 'package:flutter/rendering.dart' show RenderRepaintBoundary;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _preview = bool.fromEnvironment('FLINT_SETTINGS_PREVIEW');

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
                  routing: RoleRouting(),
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
      await tester.tap(find.byKey(const ValueKey('settings-page-6')));
      await tester.pumpAndSettle();
      final field = find.byKey(const ValueKey('shortcut-new_session'));
      final target = find.descendant(
        of: field,
        matching: find.byType(TextField),
      );
      final rect = tester.getRect(field);
      final mouse = await tester.createGesture(
        kind: ui.PointerDeviceKind.mouse,
      );
      await mouse.addPointer(location: rect.center);
      addTearDown(mouse.removePointer);
      await tester.pumpAndSettle();
      expect(MediaQuery.sizeOf(tester.element(target)), const Size(1440, 900));
      expect(tester.getRect(field), rect);
      await tester.tap(target);
      await mouse.moveTo(Offset.zero);
      await tester.pumpAndSettle();
      expect(tester.widget<TextField>(target).focusNode!.hasFocus, isTrue);
      for (final input in tester.widgetList<TextField>(
        find.byType(TextField),
      )) {
        expect(input.selectionControls, same(desktopTextSelectionControls));
        expect(input.enableInteractiveSelection, isTrue);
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
      final border = find.descendant(
        of: field,
        matching: find.byWidgetPredicate(
          (w) =>
              w is DecoratedBox &&
              w.position == DecorationPosition.foreground &&
              w.decoration is BoxDecoration &&
              (w.decoration as BoxDecoration).border != null,
        ),
      );
      expect(border, findsOneWidget);
      final decoration =
          tester.widget<DecoratedBox>(border).decoration as BoxDecoration;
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
        final surface = tester.renderObject<RenderRepaintBoundary>(
          find.byKey(boundary),
        );
        await tester.runAsync(() async {
          final image = await surface.toImage();
          expect((image.width, image.height), (1440, 900));
          final data = await image.toByteData(format: ui.ImageByteFormat.png);
          image.dispose();
          final file = File(
            '../../TMP/ui_preview_shots/settings_lean_${tone.name}.png',
          );
          await file.parent.create(recursive: true);
          await file.writeAsBytes(data!.buffer.asUint8List());
        });
      }
      await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
      await tester.pumpAndSettle();
      final selection = tester.widget<TextField>(target).controller!.selection;
      expect(selection.end - selection.start, 1);
      expect(tester.getRect(field), rect);
    });
  }
}
