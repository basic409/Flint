import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/sidebar.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'visual_matchers.dart';

Widget _host(Brightness brightness, Widget child) => MaterialApp(
  theme: buildFlintTheme(brightness),
  themeAnimationDuration: Duration.zero,
  home: Scaffold(body: child),
);

Finder _tab(String label) =>
    find.descendant(of: find.byType(FlintPillTabs), matching: find.text(label));

Finder _fillInside(Finder parent, Color color) => find.descendant(
  of: parent,
  matching: find.byWidgetPredicate(
    (w) =>
        w is DecoratedBox &&
        w.decoration is BoxDecoration &&
        (w.decoration as BoxDecoration).color == color,
  ),
);

Finder _tabSurface(String label) => find.descendant(
  of: find.ancestor(of: _tab(label), matching: find.byType(TextButton)),
  matching: find.byType(Material),
);

double _contrast(Color a, Color b) {
  final x = a.computeLuminance() + 0.05;
  final y = b.computeLuminance() + 0.05;
  return x > y ? x / y : y / x;
}

Finder _fillBehind(Finder label, Color color) => find.ancestor(
  of: label,
  matching: find.byWidgetPredicate(
    (w) =>
        w is Material && w.color == color ||
        w is DecoratedBox &&
            w.decoration is BoxDecoration &&
            (w.decoration as BoxDecoration).color == color,
  ),
);

Future<TestGesture> _hover(WidgetTester tester, Finder label) async {
  final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
  await mouse.addPointer();
  addTearDown(mouse.removePointer);
  await mouse.moveTo(tester.getCenter(label));
  await tester.pumpAndSettle();
  return mouse;
}

void main() {
  for (final size in [13.0, 14.0]) {
    for (final toolbar in [false, true]) {
      testWidgets('FlintField centers text at ${size}px, toolbar=$toolbar', (
        tester,
      ) async {
        final input = TextEditingController();
        final focus = FocusNode();
        addTearDown(input.dispose);
        addTearDown(focus.dispose);
        final field = find.byType(FlintField);
        final editable = find.descendant(
          of: field,
          matching: find.byType(EditableText),
        );
        final search = find.byType(FlintIcon);
        final height = toolbar ? 32.0 : 36.0;
        Future<void> mount({bool withIcons = false}) async {
          await tester.pumpWidget(
            _host(
              Brightness.light,
              Center(
                child: SizedBox(
                  width: 180,
                  child: FlintField(
                    controller: input,
                    focusNode: focus,
                    fontSize: size,
                    toolbar: toolbar,
                    onRail: true,
                    hint: '搜索会话',
                    prefix: withIcons ? FlintGlyph.search : null,
                    clearable: withIcons,
                  ),
                ),
              ),
            ),
          );
          await tester.pumpAndSettle();
        }

        void checkCenter(Finder target) {
          final rect = tester.getRect(field);
          expect(rect.height, height);
          expect(
            (tester.getCenter(target).dy - rect.center.dy).abs(),
            lessThanOrEqualTo(1.5),
            reason: '$target must be vertically centered in $rect',
          );
        }

        void checkFrame(Color fill) {
          final decorations = tester
              .widgetList<DecoratedBox>(
                find.descendant(of: field, matching: find.byType(DecoratedBox)),
              )
              .map((box) => box.decoration)
              .whereType<BoxDecoration>();
          expect(decorations.map((d) => d.color).nonNulls, [fill]);
          final edge = decorations.map((d) => d.border).nonNulls.single;
          expect(edge.top.width, 1);
          expect(edge.top.color.a, greaterThan(0));
          for (final decoration in decorations) {
            expect(decoration.boxShadow, isNull);
          }
        }

        await mount();
        checkCenter(editable);
        checkCenter(find.text('搜索会话'));
        await tester.enterText(field, 'Ctrl+N');
        await tester.pumpAndSettle();
        checkCenter(editable);
        final editor = tester.widget<EditableText>(editable);
        expect(editor.style.fontSize, size);
        expect(
          editor.selectionControls,
          same(desktopTextSelectionHandleControls),
        );
        expect(editor.selectionControls!.getHandleSize(height), Size.zero);
        expect(editor.showCursor, isTrue);

        focus.unfocus();
        input.clear();
        await mount(withIcons: true);
        checkCenter(search);
        checkCenter(find.text('搜索会话'));
        final mouse = await _hover(tester, field);
        checkFrame(FlintPalette.light.bg);
        checkCenter(editable);
        final decoration = tester
            .widget<TextField>(find.byType(TextField))
            .decoration!;
        expect(decoration.isCollapsed, isTrue);
        expect(decoration.filled, isFalse);
        expect(decoration.hoverColor, isNull);
        await tester.tap(search);
        await tester.pumpAndSettle();
        expect(focus.hasFocus, isTrue);
        checkFrame(FlintPalette.light.elevated);
        await tester.enterText(field, '继续');
        await tester.pumpAndSettle();
        checkCenter(editable);
        final clear = find.byTooltip('清空搜索');
        checkCenter(clear);
        await mouse.moveTo(tester.getCenter(clear));
        await tester.pumpAndSettle();
        await tester.tap(clear);
        await tester.pumpAndSettle();
        expect(input.text, isEmpty);
        expect(focus.hasFocus, isTrue);
        checkCenter(editable);
        checkCenter(find.text('搜索会话'));
      });
    }
  }

  test('Desktop motion and critically damped drawer keep their cadence', () {
    expect(
      [
        FlintMotion.hover,
        FlintMotion.press,
        FlintMotion.fast,
        FlintMotion.normal,
        FlintMotion.close,
        FlintMotion.menuOpen,
        FlintMotion.overlayOpen,
      ].map((d) => d.inMilliseconds),
      [140, 120, 120, 190, 160, 170, 190],
    );
    final spring = FlintMotion.drawerSpring;
    expect(spring.stiffness, 320);
    expect(
      spring.damping * spring.damping,
      closeTo(4 * spring.mass * spring.stiffness, 0.001),
    );
  });

  testWidgets('Press eases the fill without shifting the target or label', (
    tester,
  ) async {
    const p = FlintPalette.light;
    await tester.pumpWidget(
      _host(
        Brightness.light,
        Center(
          child: FlintButton(primary: true, label: '执行', onPressed: () {}),
        ),
      ),
    );
    final button = find.byType(TextButton);
    final label = find.text('执行');
    final mouse = await _hover(tester, button);
    final bounds = tester.getRect(button);
    final textBounds = tester.getRect(label);
    Color fill() => tester
        .widget<Material>(
          find.descendant(of: button, matching: find.byType(Material)),
        )
        .color!;
    expect(fill(), p.accentHover);
    await mouse.down(bounds.center);
    await tester.pump();
    await tester.pump(FlintMotion.press ~/ 2);
    expect(
      fill(),
      Color.lerp(p.accentHover, p.accentPressed, Curves.easeOut.transform(0.5)),
    );
    expect(tester.getRect(button), bounds);
    expect(tester.getRect(label), textBounds);
    await tester.pump(FlintMotion.press ~/ 2);
    expect(fill(), p.accentPressed);
    await mouse.up();
    await tester.pumpAndSettle();
    expect(fill(), p.accentHover);
  });

  for (final brightness in Brightness.values) {
    final dark = brightness == Brightness.dark;
    final p = dark ? FlintPalette.dark : FlintPalette.light;
    final pill = _fillInside(find.byType(FlintPillTabs), p.accentSurface);

    test('Exact surfaces, foregrounds and review colors in $brightness', () {
      final colors = [
        p.bg,
        p.sidebar,
        p.surface,
        p.elevated,
        p.popover,
        p.fg,
        p.muted,
        p.diffAddBg,
        p.diffAddFg,
        p.diffDelBg,
        p.diffDelFg,
        p.dangerBg,
        p.dangerFg,
      ];
      expect(
        colors.map((c) => c.toARGB32()),
        dark
            ? [
                0xff101012,
                0xff161618,
                0xff1c1c1f,
                0xff242428,
                0xff1e1e22,
                0xfff2f2f5,
                0xff9a9aa3,
                0xff12281e,
                0xff6ee7b7,
                0xff2c161a,
                0xfffca5a5,
                0xff2b1519,
                0xfff87171,
              ]
            : [
                0xffffffff,
                0xfff7f7f8,
                0xfff3f3f5,
                0xffebebef,
                0xffffffff,
                0xff141416,
                0xff63636b,
                0xffecfdf3,
                0xff067447,
                0xfffef3f2,
                0xffb42318,
                0xfffef2f2,
                0xffb42318,
              ],
      );
      expect(p.hairline.top.width, 1);
      expect(
        p.hairline.top.color,
        dark
            ? const Color.fromRGBO(255, 255, 255, 0.09)
            : const Color.fromRGBO(0, 0, 0, 0.08),
      );
    });

    test(
      'Cool neutral controls, selection and derived theme in $brightness',
      () {
        final theme = buildFlintTheme(brightness);
        final scheme = theme.colorScheme;
        final selection = theme.textSelectionTheme;
        expect(scheme.outlineVariant, p.divider);
        expect(p.accent, p.fg);
        expect(p.onAccent, p.bg);
        expect({p.accent, p.accentHover, p.accentPressed}, hasLength(3));
        expect({p.hover, p.active, p.pressed, p.accentSurface}, hasLength(4));
        expect(_contrast(p.muted, p.accentSurface), greaterThanOrEqualTo(4.5));
        expect(scheme.primaryContainer, p.accentSurface);
        expect(scheme.onPrimaryContainer, p.fg);
        expect(selection.cursorColor, p.fg);
        expect(selection.selectionHandleColor, p.fg);
        expect(selection.selectionColor, p.accentSurface);
        expect(scheme.surfaceTint, Colors.transparent);
        expect(scheme.shadow, Colors.transparent);
        for (final style in [
          theme.iconButtonTheme.style!,
          theme.textButtonTheme.style!,
          theme.elevatedButtonTheme.style!,
          theme.outlinedButtonTheme.style!,
          theme.filledButtonTheme.style!,
        ]) {
          for (final state in [
            WidgetState.hovered,
            WidgetState.focused,
            WidgetState.pressed,
          ]) {
            expect(style.overlayColor!.resolve({state}), Colors.transparent);
            expect(style.shadowColor!.resolve({state}), Colors.transparent);
            expect(
              style.surfaceTintColor!.resolve({state}),
              Colors.transparent,
            );
            expect(style.elevation!.resolve({state}), 0);
          }
        }
        expect(theme.inputDecorationTheme.filled, isFalse);
        expect(theme.inputDecorationTheme.hoverColor, Colors.transparent);
        expect(theme.inputDecorationTheme.fillColor, Colors.transparent);
        expect(theme.inputDecorationTheme.border, InputBorder.none);
        expect(
          theme.switchTheme.overlayColor!.resolve({WidgetState.hovered}),
          Colors.transparent,
        );
        expect(theme.popupMenuTheme.elevation, 0);
        expect(theme.dialogTheme.elevation, 0);
        expect(theme.dropdownMenuTheme.menuStyle!.elevation!.resolve({}), 0);
        for (final color in [
          p.accent,
          p.onAccent,
          p.accentHover,
          p.accentPressed,
          p.accentSurface,
          p.fg,
          p.muted,
          p.hover,
          p.active,
          p.pressed,
          p.popover,
          p.popoverHover,
          p.popoverActive,
          scheme.primary,
          scheme.onPrimary,
          scheme.primaryContainer,
          scheme.onPrimaryContainer,
          scheme.inversePrimary,
          scheme.secondary,
          scheme.onSecondary,
          scheme.secondaryContainer,
          scheme.onSecondaryContainer,
          scheme.tertiary,
          scheme.onTertiary,
          scheme.tertiaryContainer,
          scheme.onTertiaryContainer,
          scheme.surface,
          scheme.surfaceContainer,
          scheme.onSurface,
          scheme.onSurfaceVariant,
          scheme.outline,
          theme.scaffoldBackgroundColor,
          theme.primaryColor,
          selection.cursorColor!,
          selection.selectionColor!,
          selection.selectionHandleColor!,
        ]) {
          expect(color, isCoolNeutral);
          expect(color.a, 1);
        }
      },
    );

    test('Neutral layers and functional contrast in $brightness', () {
      final theme = buildFlintTheme(brightness);
      expect(theme.colorScheme.primary, p.accent);
      expect(theme.colorScheme.onPrimary, p.onAccent);
      expect(theme.textSelectionTheme.cursorColor, p.accent);
      final copy = p.copyWith(bg: p.sidebar);
      expect(copy.accent, p.accent);
      expect(copy.onAccent, p.onAccent);
      expect(copy.accentSurface, p.accentSurface);
      for (final base in [
        p.bg,
        p.sidebar,
        p.surface,
        p.elevated,
        p.popover,
        p.popoverHover,
        p.popoverActive,
        p.hover,
        p.active,
        p.pressed,
      ]) {
        expect(base, isCoolNeutral);
        expect(base.a, 1);
        expect(_contrast(p.fg, base), greaterThanOrEqualTo(4.5));
        expect(_contrast(p.muted, base), greaterThanOrEqualTo(4.5));
        expect(_contrast(p.accent, base), greaterThanOrEqualTo(3));
      }
      for (final fill in [p.accent, p.accentHover, p.accentPressed]) {
        expect(fill.a, 1);
        expect(_contrast(p.onAccent, fill), greaterThanOrEqualTo(4.5));
      }
      for (final fill in [
        p.accentSurface,
        p.popoverActive,
        p.sidebar,
        p.surface,
      ]) {
        expect(_contrast(p.accent, fill), greaterThanOrEqualTo(4.5));
      }
      expect(_contrast(p.hover, p.sidebar), greaterThan(1.1));
      expect(_contrast(p.hover, p.surface), greaterThan(1.07));
      expect(_contrast(p.accentSurface, p.sidebar), greaterThan(1.18));
      expect(_contrast(p.hover, p.accentSurface), greaterThan(1.06));
      expect(_contrast(p.popover, p.popoverHover), greaterThan(1.1));
      expect(_contrast(p.popoverHover, p.popoverActive), greaterThan(1.1));
    });

    testWidgets('Settings rows respond across their width in $brightness', (
      tester,
    ) async {
      await tester.binding.setSurfaceSize(const Size(560, 520));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      await tester.pumpWidget(
        _host(
          brightness,
          FlintSettings(
            settings: const DesktopSettings(
              providers: [],
              models: [],
              routing: RoleRouting(),
              leftWidth: 248,
              rightWidth: 300,
            ),
            dark: dark,
            onToggleTheme: () {},
            onCommand: (_) => throw StateError('Unexpected command'),
            onSettingsUpdated: (_) {},
            onClose: () {},
          ),
        ),
      );
      await tester.pumpAndSettle();
      final target = _tab('常规与快捷键');
      final rect = tester.getRect(target);
      final mouse = await _hover(tester, target);
      expect(_fillBehind(target, p.hover), findsWidgets);
      expect(tester.getRect(target), rect);
      final edge = Offset(
        tester.getRect(find.byType(FlintPillTabs)).right - 10,
        rect.center.dy,
      );
      await mouse.moveTo(edge);
      await tester.pumpAndSettle();
      expect(_fillBehind(target, p.hover), findsWidgets);
      await mouse.moveTo(Offset.zero);
      await tester.pumpAndSettle();
      expect(_fillBehind(target, p.hover), findsNothing);
      await mouse.down(edge);
      await mouse.up();
      await tester.pumpAndSettle();
      expect(find.text('暗色外观'), findsOneWidget);
      expect(tester.widget<FlintPillTabs>(find.byType(FlintPillTabs)).index, 4);
      expect(tester.getRect(target), rect);
      expect(tester.getRect(pill), tester.getRect(_tabSurface('常规与快捷键')));
      await mouse.moveTo(tester.getCenter(find.text('暗色外观')));
      await tester.pumpAndSettle();
      expect(_fillBehind(find.text('暗色外观'), p.surface), findsWidgets);
      expect(_fillBehind(find.text('暗色外观'), p.elevated), findsNothing);
      final search = find.byType(TextField).first;
      await mouse.moveTo(tester.getCenter(search));
      await tester.enterText(search, '模型');
      await tester.pumpAndSettle();
      expect(pill, findsNothing);
      await tester.enterText(search, '无匹配分类');
      await tester.pumpAndSettle();
      expect(
        find.descendant(
          of: find.byType(FlintPillTabs),
          matching: find.byType(TextButton),
        ),
        findsNothing,
      );
      await tester.enterText(search, '常规');
      await tester.pumpAndSettle();
      expect(tester.getRect(pill), tester.getRect(_tabSurface('常规与快捷键')));
      expect(_fillBehind(find.text('暗色外观'), p.elevated), findsNothing);
      await tester.enterText(search, '');
      await tester.pumpAndSettle();
      expect(tester.getRect(pill), tester.getRect(_tabSurface('常规与快捷键')));
      await tester.enterText(search, '费率');
      await tester.pumpAndSettle();
      await tester.tap(_tab('模型与费率'));
      await tester.pumpAndSettle();
      expect(find.text('添加模型'), findsOneWidget);
      expect(tester.getRect(pill), tester.getRect(_tabSurface('模型与费率')));
      await tester.enterText(search, '');
      await tester.pumpAndSettle();
      expect(tester.getRect(pill), tester.getRect(_tabSurface('模型与费率')));
    });

    testWidgets('Horizontal hover, exit and selection in $brightness', (
      tester,
    ) async {
      var selected = 0;
      await tester.pumpWidget(
        _host(
          brightness,
          StatefulBuilder(
            builder: (context, setState) => FlintPillTabs(
              labels: const ['计划', '变更', '审批'],
              index: selected,
              onChanged: (i) => setState(() => selected = i),
            ),
          ),
        ),
      );
      final target = _tab('变更');
      final rect = tester.getRect(target);
      final mouse = await _hover(tester, target);
      expect(_fillBehind(target, p.hover), findsWidgets);
      expect(selected, 0);
      expect(tester.getRect(target), rect);
      await mouse.moveTo(Offset.zero);
      await tester.pumpAndSettle();
      expect(_fillBehind(target, p.hover), findsNothing);
      await tester.tap(target);
      await tester.pumpAndSettle();
      expect(selected, 1);
      expect(tester.getRect(target), rect);
      expect(tester.getRect(pill), tester.getRect(_tabSurface('变更')));

      final start = tester.getTopLeft(pill).dx;
      await tester.tap(_tab('审批'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 40));
      final moving = tester.getTopLeft(pill).dx;
      expect(moving, greaterThan(start));
      expect(moving, lessThan(tester.getTopLeft(_tabSurface('审批')).dx));
      await tester.tap(_tab('计划'));
      await tester.pump();
      expect(tester.getTopLeft(pill).dx, moving);
      await tester.pump(const Duration(milliseconds: 4));
      expect(tester.getTopLeft(pill).dx, greaterThan(moving));
      await tester.pumpAndSettle();
      expect(tester.getRect(pill), tester.getRect(_tabSurface('计划')));
    });

    testWidgets('Field focus and switch feedback in $brightness', (
      tester,
    ) async {
      final input = TextEditingController();
      final focus = FocusNode();
      addTearDown(input.dispose);
      addTearDown(focus.dispose);
      var enabled = false;
      await tester.pumpWidget(
        _host(
          brightness,
          StatefulBuilder(
            builder: (context, setState) => Column(
              children: [
                FlintField(
                  controller: input,
                  focusNode: focus,
                  prefix: FlintGlyph.search,
                ),
                FlintSwitch(
                  value: enabled,
                  onChanged: () => setState(() => enabled = !enabled),
                ),
              ],
            ),
          ),
        ),
      );
      final field = find.byType(FlintField);
      final rect = tester.getRect(field);
      final elevated = find.descendant(
        of: field,
        matching: find.byWidgetPredicate(
          (w) =>
              w is DecoratedBox &&
              w.decoration is BoxDecoration &&
              (w.decoration as BoxDecoration).color == p.elevated &&
              (w.decoration as BoxDecoration).border == null,
        ),
      );
      expect(elevated, findsNothing);
      await tester.tap(find.byType(TextField));
      await tester.pumpAndSettle();
      expect(elevated, findsOneWidget);
      expect(tester.getRect(field), rect);
      focus.unfocus();
      await tester.pumpAndSettle();
      expect(elevated, findsNothing);

      final toggle = find.byType(FlintSwitch);
      final track = find.descendant(
        of: toggle,
        matching: find.byType(Material),
      );
      expect(tester.widget<Material>(track).color, p.muted);
      await tester.tap(toggle);
      await tester.pumpAndSettle();
      expect(enabled, isTrue);
      expect(tester.widget<Material>(track).color, p.accent);
      expect(_fillInside(toggle, p.onAccent), findsOneWidget);
      final mouse = await _hover(tester, toggle);
      expect(tester.widget<Material>(track).color, p.accentHover);
      await mouse.moveTo(Offset.zero);
      await tester.pumpAndSettle();
      expect(tester.widget<Material>(track).color, p.accent);
    });

    testWidgets('Menu keeps selection visible while hovering in $brightness', (
      tester,
    ) async {
      var choice = 0;
      await tester.pumpWidget(
        _host(
          brightness,
          FlintPopoverMenu(
            label: '选项',
            options: const ['第一项', '第二项'],
            index: choice,
            onSelected: (i) => choice = i,
          ),
        ),
      );
      await tester.tap(find.text('选项'));
      await tester.pumpAndSettle();
      final a = find.text('第一项');
      final b = find.text('第二项');
      final mouse = await _hover(tester, b);
      // Checked item stays clean with accent + w600 (no competing background
      // pill that shifts color when hovering another option).
      expect(_fillBehind(a, p.accentSurface), findsNothing);
      expect(_fillBehind(a, p.popoverActive), findsNothing);
      expect(tester.widget<Text>(a).style!.color, p.accent);
      expect(tester.widget<Text>(a).style!.fontWeight, FontWeight.w600);
      expect(_fillBehind(b, p.popoverHover), findsWidgets);
      expect(choice, 0);
      await mouse.down(tester.getCenter(b));
      await mouse.up();
      await tester.pumpAndSettle();
      expect(choice, 1);
      expect(b, findsNothing);
    });

    for (final vertical in [true, false]) {
      testWidgets(
        'Keyboard focus and selection, vertical=$vertical $brightness',
        (tester) async {
          var selected = 0;
          await tester.pumpWidget(
            _host(
              brightness,
              StatefulBuilder(
                builder: (context, setState) => FlintPillTabs(
                  vertical: vertical,
                  groupTitles: vertical ? const {1: '分类'} : const {},
                  labels: const ['甲', '乙', '丙'],
                  index: selected,
                  onChanged: (i) => setState(() => selected = i),
                ),
              ),
            ),
          );
          await tester.sendKeyEvent(LogicalKeyboardKey.tab);
          await tester.pumpAndSettle();
          await tester.sendKeyEvent(
            vertical
                ? LogicalKeyboardKey.arrowDown
                : LogicalKeyboardKey.arrowRight,
          );
          await tester.pumpAndSettle();
          expect(_fillBehind(_tab('乙'), p.hover), findsWidgets);
          expect(selected, 0);
          await tester.sendKeyEvent(LogicalKeyboardKey.enter);
          await tester.pumpAndSettle();
          expect(selected, 1);
          expect(tester.getRect(pill), tester.getRect(_tabSurface('乙')));
          await tester.sendKeyEvent(LogicalKeyboardKey.tab);
          await tester.pumpAndSettle();
          await tester.sendKeyEvent(LogicalKeyboardKey.space);
          await tester.pumpAndSettle();
          expect(selected, 2);
          expect(tester.getRect(pill), tester.getRect(_tabSurface('丙')));
          await _hover(tester, _tab('甲'));
          await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
          await tester.sendKeyEvent(LogicalKeyboardKey.tab);
          await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
          await tester.pumpAndSettle();
          expect(_fillBehind(_tab('乙'), p.hover), findsWidgets);
          expect(_fillBehind(_tab('甲'), p.hover), findsWidgets);
          expect(tester.getRect(pill), tester.getRect(_tabSurface('丙')));
        },
        variant: TargetPlatformVariant.only(TargetPlatform.windows),
      );
    }

    testWidgets('Button states preserve contrast and danger in $brightness', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(
          brightness,
          Column(
            children: [
              FlintButton(label: '普通', onPressed: () {}),
              FlintButton(label: '主要', primary: true, onPressed: () {}),
              FlintButton(label: '选中', selected: true, onPressed: () {}),
              const FlintButton(label: '停用选中', selected: true, onPressed: null),
              const FlintButton(label: '停用', onPressed: null),
              const FlintSwitch(value: false, onChanged: null),
              const FlintSwitch(value: true, onChanged: null),
              FlintButton(
                label: '危险',
                primary: true,
                danger: true,
                onPressed: () {},
              ),
            ],
          ),
        ),
      );
      Color fill(String label) => tester
          .widget<Material>(
            find.descendant(
              of: find.ancestor(
                of: find.text(label),
                matching: find.byType(TextButton),
              ),
              matching: find.byType(Material),
            ),
          )
          .color!;
      Color ink(String label) =>
          DefaultTextStyle.of(tester.element(find.text(label))).style.color!;
      void check(String label) {
        final background = Color.alphaBlend(fill(label), p.bg);
        expect(_contrast(ink(label), background), greaterThanOrEqualTo(4.5));
      }

      expect(fill('主要'), p.accent);
      expect(ink('主要'), p.onAccent);
      expect(ink('普通'), p.fg);
      expect(fill('选中'), p.accentSurface);
      check('普通');
      check('主要');
      final mouse = await _hover(tester, find.text('普通'));
      expect(fill('普通'), p.hover);
      expect(ink('普通'), p.fg);
      expect(fill('选中'), isNot(fill('普通')));
      check('普通');
      await mouse.moveTo(tester.getCenter(find.text('主要')));
      await tester.pumpAndSettle();
      expect(fill('主要'), p.accentHover);
      expect(ink('主要'), p.onAccent);
      check('主要');
      await mouse.moveTo(tester.getCenter(find.text('停用选中')));
      await tester.pumpAndSettle();
      expect(fill('停用选中'), p.active);
      expect(fill('停用选中'), isNot(fill('停用')));
      expect(fill('停用选中'), isNot(p.hover));
      expect(ink('停用选中'), p.muted);
      check('停用选中');
      final switches = find.byType(FlintSwitch);
      Color track(Finder toggle) => tester
          .widget<Material>(
            find.descendant(of: toggle, matching: find.byType(Material)),
          )
          .color!;
      await mouse.moveTo(tester.getCenter(switches.last));
      await tester.pumpAndSettle();
      expect(track(switches.first), p.elevated);
      expect(track(switches.last), p.active);
      expect(track(switches.last), isNot(p.hover));
      expect(fill('危险'), p.dangerBg);
      expect(ink('危险'), p.dangerFg);
      await mouse.moveTo(tester.getCenter(find.text('危险')));
      await tester.pumpAndSettle();
      expect(fill('危险'), Color.lerp(p.dangerBg, p.dangerFg, 0.06));
      expect(fill('危险'), isNot(p.dangerBg));
      expect(ink('危险'), p.dangerFg);
      check('危险');
    });

    test('Changing accents leaves semantic colors intact in $brightness', () {
      final custom = p.copyWith(
        accent: p.fg,
        onAccent: p.bg,
        accentSurface: p.surface,
      );
      expect(custom.diffAddFg, p.diffAddFg);
      expect(custom.diffAddBg, p.diffAddBg);
      expect(custom.diffDelFg, p.diffDelFg);
      expect(custom.diffDelBg, p.diffDelBg);
      expect(custom.diffHunkBg, p.diffHunkBg);
      expect(custom.dangerFg, p.dangerFg);
      expect(custom.dangerBg, p.dangerBg);
      for (final (ink, fill) in [
        (p.diffAddFg, p.diffAddBg),
        (p.diffDelFg, p.diffDelBg),
        (p.dangerFg, p.dangerBg),
      ]) {
        expect(ink, isNot(isCoolNeutral));
        expect(fill, isNot(isCoolNeutral));
        expect(_contrast(ink, fill), greaterThanOrEqualTo(4.5));
      }
      expect(p.diffAddFg.g, greaterThan(p.diffAddFg.r));
      expect(p.diffDelFg.r, greaterThan(p.diffDelFg.g));
      expect(p.dangerFg.r, greaterThan(p.dangerFg.g));
      expect({p.diffAddBg, p.diffDelBg, p.dangerBg}, hasLength(3));
      expect(p.diffAddBg.g, greaterThan(p.diffAddBg.r));
      expect(p.diffDelBg.r, greaterThan(p.diffDelBg.g));
      expect(p.diffAddFg, isNot(p.accent));
    });

    testWidgets(
      'Welcome actions and composer survive sidebar collapse in $brightness',
      (tester) async {
        await tester.binding.setSurfaceSize(const Size(1240, 820));
        addTearDown(() => tester.binding.setSurfaceSize(null));
        await tester.pumpWidget(
          _host(
            brightness,
            FlintShell(
              dark: dark,
              onToggleTheme: () {},
              command: (cmd) async => cmd is DesktopCommandSessions
                  ? const DesktopReplySessions(
                      sessions: [],
                      settings: DesktopSettings(
                        providers: [
                          ProviderConfig(
                            id: 'local',
                            name: '本地',
                            format: ByokFormat.openAiCompatible,
                            baseUrl: '',
                            enabled: true,
                          ),
                        ],
                        models: [
                          ModelConfig(
                            providerId: 'local',
                            modelId: 'local',
                            displayName: '本地模型',
                            multiplier: '1',
                            enabled: true,
                          ),
                        ],
                        routing: RoleRouting(),
                        leftWidth: 200,
                        rightWidth: 300,
                      ),
                    )
                  : const DesktopReplyAccepted(),
            ),
          ),
        );
        await tester.pumpAndSettle();
        await tester.tap(find.byTooltip('收起左侧栏 (Ctrl+B)'));
        await tester.pumpAndSettle();
        expect(find.byType(FlintSidebar), findsNothing);
        final card = find.byKey(const ValueKey('composer-card'));
        final field = find.descendant(
          of: card,
          matching: find.byType(TextField),
        );
        final node = tester.widget<TextField>(field).focusNode!;
        node.unfocus();
        await tester.pumpAndSettle();
        final bounds = tester.getRect(card);
        final inputBounds = tester.getRect(field);
        final action = find.text('梳理项目结构');
        final actionBounds = tester.getRect(action);
        final mouse = await _hover(tester, action);
        expect(tester.getRect(action), actionBounds);
        expect(_fillBehind(action, p.accentSurface), findsWidgets);
        expect(
          find.byWidgetPredicate(
            (w) =>
                w is FlintIcon &&
                w.glyph == FlintGlyph.logo &&
                w.color == p.accent,
          ),
          findsOneWidget,
        );
        await mouse.moveTo(Offset.zero);
        await tester.pumpAndSettle();
        expect(_fillBehind(action, p.sidebar), findsWidgets);
        expect(_fillInside(card, p.sidebar), findsWidgets);
        node.requestFocus();
        await tester.pumpAndSettle();
        expect(_fillInside(card, p.popover), findsWidgets);
        expect(tester.getRect(card), bounds);
        expect(tester.getRect(field), inputBounds);
        node.unfocus();
        await tester.pumpAndSettle();
        expect(_fillInside(card, p.sidebar), findsWidgets);
        await tester.tap(action);
        await tester.pumpAndSettle();
        expect(node.hasFocus, isTrue);
        expect(
          tester.widget<TextField>(field).controller!.text.isNotEmpty,
          isTrue,
        );
        await tester.tap(find.byTooltip('展开左侧栏 (Ctrl+B)'));
        await tester.pumpAndSettle();
        expect(find.byType(FlintSidebar), findsOneWidget);
      },
    );

    testWidgets('Sidebar selection follows the session in $brightness', (
      tester,
    ) async {
      final search = TextEditingController();
      final focus = FocusNode();
      addTearDown(search.dispose);
      addTearDown(focus.dispose);
      var selected = 'a';
      await tester.pumpWidget(
        _host(
          brightness,
          StatefulBuilder(
            builder: (context, setState) => SizedBox(
              width: 248,
              child: FlintSidebar(
                workspaces: const [],
                sessions: [
                  ChatSession(
                    sessionId: 'a',
                    label: '计划表',
                    after: WireU64('0'),
                  ),
                  ChatSession(
                    sessionId: 'b',
                    label: '日程表',
                    after: WireU64('0'),
                  ),
                ],
                selectedSessionId: selected,
                pendingSessionIds: const {},
                searchController: search,
                searchFocus: focus,
                hasMoreSessions: false,
                loadingMore: false,
                dark: dark,
                onNewSession: () {},
                onSelectSession: (s) => setState(() => selected = s.sessionId),
                onAddWorkspace: () {},
                onLoadMore: () {},
                onOpenSettings: () {},
                onToggleTheme: () {},
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final marker = find.byKey(const ValueKey('sidebar-active-pill'));
      expect(_fillInside(marker, p.accentSurface), findsOneWidget);
      expect(_fillInside(marker, p.accent), findsOneWidget);
      expect(
        _fillBehind(find.text('新建会话'), dark ? p.elevated : p.popover),
        findsWidgets,
      );
      final target = find.text('日程表');
      final mouse = await _hover(tester, target);
      expect(_fillBehind(target, p.hover), findsWidgets);
      await mouse.down(tester.getCenter(target));
      await mouse.up();
      await tester.pumpAndSettle();
      expect(selected, 'b');
      expect(tester.widget<Text>(target).style!.color, p.accent);
      expect(_fillBehind(target, p.hover), findsNothing);
      expect(
        tester.getCenter(marker).dy,
        closeTo(tester.getCenter(target).dy, 1),
      );
    });
  }
}
