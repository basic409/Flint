import 'dart:ui' show PointerDeviceKind;

import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/search_palette.dart';
import 'package:flint/ui/session_search_dialog.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/shortcuts_overlay.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

final _palette = find.byType(FlintSearchPalette);
final _help = find.byType(FlintShortcutsOverlay);
final _input = find.byKey(const ValueKey('search-palette-input'));

Future<void> _mount(
  WidgetTester tester, {
  VoidCallback? toggle,
  int hitCount = 1,
  Size size = const Size(1440, 900),
  bool disableAnimations = false,
  Brightness brightness = Brightness.light,
}) async {
  await tester.binding.setSurfaceSize(size);
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(brightness),
      builder: (context, child) => MediaQuery(
        data: MediaQuery.of(context)
            .copyWith(disableAnimations: disableAnimations),
        child: child!,
      ),
      home: FlintShell(
        dark: brightness == Brightness.dark,
        onToggleTheme: toggle ?? () {},
        command: (cmd) async => switch (cmd) {
          DesktopCommandSessions() => const DesktopReplySessions(
            settings: DesktopSettings(
              providers: [],
              models: [],
              routing: RoleRouting(),
              leftWidth: 248,
              rightWidth: 340,
            ),
            sessions: [],
          ),
          DesktopCommandSearchSessions(:final query) =>
            DesktopReplySessionSearchResults(
              results: [
                for (var i = 1; i <= hitCount; i++)
                  SessionSearchHit(
                    sessionId: 'chat-$i',
                    title: hitCount == 1 ? '主题设置' : '历史记录 $i',
                    snippet: '搜索 \u0002$query\u0003 与 \u0002$query\u0003。',
                    turnNo: 3,
                    matchOffset: 3,
                    updatedAt: WireU64('42'),
                    tags: const [],
                    pinned: false,
                    archived: false,
                  ),
              ],
            ),
          _ => const DesktopReplyAccepted(),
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

void _expectSelected(String label) {
  final selected = find.descendant(
    of: _palette,
    matching: find.byWidgetPredicate(
      (w) =>
          w is Semantics &&
          w.properties.button == true &&
          w.properties.selected == true,
    ),
  );
  final painted = find.descendant(
    of: _palette,
    matching: find.byWidgetPredicate(
      (w) =>
          w is DecoratedBox &&
          w.decoration is BoxDecoration &&
          (w.decoration as BoxDecoration).color ==
              FlintPalette.light.popoverActive,
    ),
  );
  for (final row in [selected, painted]) {
    expect(row, findsOneWidget);
    expect(
      find.descendant(of: row, matching: find.text(label)),
      findsOneWidget,
    );
  }
}

void _checkSurface(WidgetTester tester, FlintPalette p) {
  final frame = find.descendant(
    of: find.byType(FlintPaletteSurface),
    matching: find.byWidgetPredicate(
      (w) => w is Material && w.shape == p.popoverShape(12),
    ),
  );
  expect(frame, findsOneWidget);
  final objects = tester.allRenderObjects.toList();
  for (final box in objects.whereType<RenderDecoratedBox>()) {
    final shadows = switch (box.decoration) {
      BoxDecoration(:final boxShadow) => boxShadow,
      ShapeDecoration(:final shadows) => shadows,
      _ => null,
    };
    expect(shadows, anyOf(isNull, isEmpty));
  }
  for (final shape in objects.whereType<RenderPhysicalShape>()) {
    expect(shape.elevation, 0);
  }
  for (final model in objects.whereType<RenderPhysicalModel>()) {
    expect(model.elevation, 0);
  }
  for (final region in objects.whereType<MouseTrackerAnnotation>()) {
    expect(region.cursor, isNot(SystemMouseCursors.forbidden));
  }
}

void main() {
  testWidgets('Ctrl+K centers the hint, editor, and typed text within 1.5 px', (
    tester,
  ) async {
    await _mount(tester);
    await _ctrl(tester, LogicalKeyboardKey.keyK);
    _checkSurface(tester, FlintPalette.light);
    final center = tester.getCenter(_input).dy;
    final editor = find.descendant(
      of: _input,
      matching: find.byType(EditableText),
    );
    final hint = find.descendant(
      of: _input,
      matching: find.textContaining('搜索标题'),
    );
    expect(tester.getCenter(hint).dy, closeTo(center, 1.5));
    expect(tester.getCenter(editor).dy, closeTo(center, 1.5));
    await tester.enterText(_input, '会话 Studio');
    await tester.pumpAndSettle();
    final editable = tester.state<EditableTextState>(editor).renderEditable;
    final box = editable
        .getBoxesForSelection(
          const TextSelection(baseOffset: 0, extentOffset: 2),
        )
        .first;
    final lineCenter = editable.localToGlobal(box.toRect().center).dy;
    expect(tester.getCenter(editor).dy, closeTo(center, 1.5));
    expect(lineCenter, closeTo(center, 1.5));
    await tester.tap(find.byTooltip('清空搜索'));
    await tester.pumpAndSettle();
    expect(tester.widget<TextField>(_input).controller!.text, isEmpty);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(_palette, findsNothing);
  });

  testWidgets(
    'mouse, arrows, Home and End move a single highlight without cross-fading',
    (tester) async {
      await _mount(tester);
      await _ctrl(tester, LogicalKeyboardKey.keyK);
      _expectSelected('新建会话');
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer();
      addTearDown(mouse.removePointer);
      final target = find.descendant(of: _palette, matching: find.text('打开设置'));
      await mouse.moveTo(tester.getCenter(target));
      await tester.pump();
      _expectSelected('打开设置');
      for (final (key, label) in [
        (LogicalKeyboardKey.arrowDown, '切换到暗色主题'),
        (LogicalKeyboardKey.arrowUp, '打开设置'),
        (LogicalKeyboardKey.end, '打开快照与回滚'),
        (LogicalKeyboardKey.home, '新建会话'),
      ]) {
        await tester.sendKeyEvent(key);
        await tester.pump();
        _expectSelected(label);
        await tester.pump(const Duration(milliseconds: 60));
        _expectSelected(label);
      }
      await mouse.moveTo(tester.getCenter(target) + const Offset(2, 0));
      await tester.pump();
      _expectSelected('打开设置');
    },
  );

  testWidgets('a hover from the previous frame cannot select a stale index', (
    tester,
  ) async {
    await _mount(tester);
    await _ctrl(tester, LogicalKeyboardKey.keyK);
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer();
    addTearDown(mouse.removePointer);
    final oldRow = find.descendant(of: _palette, matching: find.text('打开设置'));
    final point = tester.getCenter(oldRow);
    // The controller is synchronous, but hit testing still sees the old rows.
    tester.widget<TextField>(_input).controller!.text = '历史';
    await mouse.moveTo(point);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 180));
    await tester.pumpAndSettle();
    _expectSelected('主题设置');
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(_palette, findsNothing);
  });

  testWidgets('a tap cannot run a replacement command at the same index', (
    tester,
  ) async {
    var runs = 0;
    await _mount(tester, toggle: () => runs++);
    await _ctrl(tester, LogicalKeyboardKey.keyK);
    final first = find.descendant(of: _palette, matching: find.text('新建会话'));
    final point = tester.getCenter(first);
    tester.widget<TextField>(_input).controller!.text = '主题';
    await tester.tapAt(point);
    await tester.pump();
    expect(runs, 0);
    _expectSelected('切换到暗色主题');
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
  });

  testWidgets('a held click cannot follow the highlight to a different row', (
    tester,
  ) async {
    var runs = 0;
    await _mount(tester, toggle: () => runs++);
    await _ctrl(tester, LogicalKeyboardKey.keyK);
    final first = find.descendant(of: _palette, matching: find.text('新建会话'));
    final gesture = await tester.startGesture(tester.getCenter(first));
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pump();
    _expectSelected('切换到暗色主题');
    await gesture.up();
    await tester.pumpAndSettle();
    expect(runs, 0);
  });

  testWidgets('filtering a scrolled list reveals the first result at 720p', (
    tester,
  ) async {
    await _mount(tester, size: const Size(1280, 720), hitCount: 25);
    await _ctrl(tester, LogicalKeyboardKey.keyK);
    await tester.enterText(_input, '历史');
    await tester.pump(const Duration(milliseconds: 180));
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.end);
    await tester.pumpAndSettle();
    expect(find.text('历史记录 25').hitTestable(), findsOneWidget);
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer();
    addTearDown(mouse.removePointer);
    final filter = find.text('仅收藏');
    await mouse.moveTo(tester.getCenter(filter));
    await tester.pumpAndSettle();
    _checkSurface(tester, FlintPalette.light);
    await tester.tap(filter);
    await tester.pumpAndSettle();
    _expectSelected('历史记录 1');
    expect(find.text('历史记录 1').hitTestable(), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(_palette, findsNothing);
    await _ctrl(tester, LogicalKeyboardKey.slash);
    _checkSurface(tester, FlintPalette.light);
    expect(find.text('自定义快捷键').hitTestable(), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('arrow navigation recovers after scrolling past the selection', (
    tester,
  ) async {
    await _mount(tester, hitCount: 25);
    await _ctrl(tester, LogicalKeyboardKey.keyK);
    await tester.enterText(_input, '历史');
    await tester.pump(const Duration(milliseconds: 180));
    await tester.pumpAndSettle();
    final second = find.text('历史记录 2');
    await tester.drag(second, const Offset(0, -580));
    await tester.pumpAndSettle();
    expect(second.hitTestable(), findsNothing);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pumpAndSettle();
    _expectSelected('历史记录 2');
    expect(second.hitTestable(), findsOneWidget);
  });

  testWidgets('Home and End reveal the selection under a stationary pointer', (
    tester,
  ) async {
    await _mount(tester, hitCount: 25, disableAnimations: true);
    await _ctrl(tester, LogicalKeyboardKey.keyK);
    final sizing = find.descendant(
      of: _palette,
      matching: find.byType(AnimatedSize),
    );
    expect(sizing, findsNothing);
    await tester.enterText(_input, '历史');
    await tester.pump(const Duration(milliseconds: 180));
    await tester.pumpAndSettle();
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer();
    addTearDown(mouse.removePointer);
    await mouse.moveTo(tester.getCenter(find.text('历史记录 2')));
    await tester.pump();
    _expectSelected('历史记录 2');
    for (final (key, index) in [
      (LogicalKeyboardKey.end, 25),
      (LogicalKeyboardKey.home, 1),
    ]) {
      await tester.sendKeyEvent(key);
      await tester.pumpAndSettle();
      _expectSelected('历史记录 $index');
      expect(find.text('历史记录 $index').hitTestable(), findsOneWidget);
    }
  });

  testWidgets(
    'fuzzy commands and FTS5 matches share selection and Enter runs the command',
    (tester) async {
      var runs = 0;
      await _mount(tester, toggle: () => runs++);
      await _ctrl(tester, LogicalKeyboardKey.keyK);
      await tester.enterText(_input, '切暗');
      await tester.pump(const Duration(milliseconds: 180));
      await tester.pumpAndSettle();
      _expectSelected('主题设置');
      expect(
        find.descendant(of: _palette, matching: find.text('打开设置')),
        findsNothing,
      );

      void checkSpans(String text, List<String> expected) {
        final rich = tester.widget<RichText>(
          find.descendant(
            of: _palette,
            matching: find.byWidgetPredicate(
              (w) => w is RichText && w.text.toPlainText() == text,
            ),
          ),
        );
        final spans = <TextSpan>[];
        rich.text.visitChildren((span) {
          if (span is TextSpan && span.style?.fontWeight == FontWeight.w700) {
            spans.add(span);
          }
          return true;
        });
        expect(spans.map((span) => span.text), expected);
        for (final span in spans) {
          expect(span.style!.color, FlintPalette.light.fg);
          expect(
            span.style!.backgroundColor,
            anyOf(isNull, Colors.transparent),
          );
        }
      }

      checkSpans('搜索 切暗 与 切暗。', ['切暗', '切暗']);
      checkSpans('切换到暗色主题', ['切', '暗']);
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      await tester.pump();
      _expectSelected('切换到暗色主题');
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(runs, 1);
      expect(_palette, findsNothing);
    },
  );

  testWidgets(
    'Ctrl+/ groups centered keycaps in two columns and closes immediately',
    (tester) async {
      await _mount(tester, brightness: Brightness.dark);
      await _ctrl(tester, LogicalKeyboardKey.slash);
      _checkSurface(tester, FlintPalette.dark);
      Finder inHelp(String label) =>
          find.descendant(of: _help, matching: find.text(label));
      for (final label in ['导航', '编辑器', '检查器', '对话', 'Ctrl+N', 'Ctrl+Alt+B']) {
        expect(inHelp(label), findsOneWidget);
      }
      final left = tester.getCenter(inHelp('导航'));
      final right = tester.getCenter(inHelp('编辑器'));
      expect(left.dx, lessThan(right.dx));
      expect(left.dy, closeTo(right.dy, 1));
      final caps = find.descendant(
        of: _help,
        matching: find.byType(FlintKeycap),
      );
      expect(caps, findsWidgets);
      for (final cap in caps.evaluate()) {
        final parent = find.byElementPredicate((e) => e == cap);
        final text = find.descendant(of: parent, matching: find.byType(Text));
        expect(tester.widget<Text>(text).style!.fontFamily, FlintText.mono);
        expect(tester.widget<Text>(text).maxLines, 1);
        expect(
          tester.getCenter(text).dy,
          closeTo(tester.getCenter(parent).dy, 0.5),
        );
      }
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pump();
      expect(_help, findsNothing);
      await tester.pumpAndSettle();
      await _ctrl(tester, LogicalKeyboardKey.slash);
      await tester.tapAt(const Offset(20, 20));
      await tester.pump();
      expect(_help, findsNothing);
    },
  );
}
