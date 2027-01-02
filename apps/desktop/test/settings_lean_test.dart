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
      for (final (family, path) in [
        ('Segoe UI', '$fonts/segoeui.ttf'),
        ('Microsoft YaHei UI', '$fonts/msyh.ttc'),
        ('Microsoft YaHei UI', '$fonts/msyhbd.ttc'),
        ('Cascadia Mono', '$fonts/CascadiaMono.ttf'),
        (
          'MaterialIcons',
          'build/unit_test_assets/fonts/MaterialIcons-Regular.otf',
        ),
      ]) {
        await (FontLoader(
          family,
        )..addFont(File(path).readAsBytes().then(ByteData.sublistView))).load();
      }
    });
  }

  for (final tone in Brightness.values) {
    testWidgets('设置中心 1440 × 900 · ${tone.name} · 悬停与聚焦保持边界不变', (tester) async {
      await tester.binding.setSurfaceSize(const Size(1440, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));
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
      await tester.tap(find.byKey(const ValueKey('settings-page-4')));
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
      expect(tester.getRect(field), rect);
      await tester.tap(target);
      await mouse.moveTo(Offset.zero);
      await tester.pumpAndSettle();
      expect(tester.widget<TextField>(target).focusNode!.hasFocus, isTrue);
      expect(tester.getRect(field), rect);
      final fieldFrame = find.ancestor(
        of: field,
        matching: find.byType(SettingsFieldFrame),
      );
      final clip = find
          .descendant(of: fieldFrame, matching: find.byType(ClipRRect))
          .first;
      expect(tester.getRect(clip), rect);
      expect(
        tester.widget<ClipRRect>(clip).borderRadius,
        BorderRadius.circular(8),
      );
      final border = find.descendant(
        of: fieldFrame,
        matching: find.byWidgetPredicate(
          (w) =>
              w is DecoratedBox &&
              w.position == DecorationPosition.foreground &&
              w.decoration is BoxDecoration &&
              (w.decoration as BoxDecoration).border != null,
        ),
      );
      final decoration =
          tester.widget<DecoratedBox>(border.first).decoration as BoxDecoration;
      expect((decoration.border as Border).top.width, 1);
      expect(decoration.borderRadius, BorderRadius.circular(8));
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
    });
  }
}
