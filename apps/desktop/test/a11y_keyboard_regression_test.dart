import 'dart:async';
import 'dart:io';
import 'dart:math' as math;

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/remote_profiles.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/main.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/display_prefs.dart';
import 'package:flint/ui/markdown.dart';
import 'package:flint/ui/search_palette.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/shortcuts_overlay.dart';
import 'package:flint/ui/sidebar.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _cursors = {
  'defer': MouseCursor.defer,
  'basic': SystemMouseCursors.basic,
  'click': SystemMouseCursors.click,
  'text': SystemMouseCursors.text,
  'resizeColumn': SystemMouseCursors.resizeColumn,
};

const _zoomSteps = [
  (LogicalKeyboardKey.equal, 110),
  (LogicalKeyboardKey.minus, 100),
  (LogicalKeyboardKey.minus, 92),
  (LogicalKeyboardKey.digit0, 100),
];

void _contrast(String pair, Color ink, Color paper, double minimum) {
  // computeLuminance linearizes sRGB. Reject transparency because it would
  // require compositing against another surface before applying WCAG 2.x.
  expect(ink.a, 1, reason: pair);
  expect(paper.a, 1, reason: pair);
  final a = ink.computeLuminance();
  final b = paper.computeLuminance();
  final ratio = (math.max(a, b) + 0.05) / (math.min(a, b) + 0.05);
  expect(ratio, greaterThanOrEqualTo(minimum), reason: pair);
}

void _checkPalette(Brightness brightness, FlintPalette p) {
  // R and G match exactly. Cap B - G per surface at its current 8-bit
  // offset so a pure gray cannot silently acquire the largest allowed tint.
  final light = brightness == Brightness.light;
  final surfaces = {
    'bg': (p.bg, light ? 0 : 2),
    'sidebar': (p.sidebar, light ? 1 : 2),
    'surface': (p.surface, light ? 2 : 3),
    'elevated': (p.elevated, 4),
    'popover': (p.popover, light ? 0 : 4),
    'popoverHover': (p.popoverHover, light ? 3 : 6),
    'popoverActive': (p.popoverActive, 6),
    'hover': (p.hover, light ? 4 : 5),
    'active': (p.active, light ? 5 : 6),
    'pressed': (p.pressed, 6),
    'accentSurface': (p.accentSurface, 7),
    'diffHunkBg': (p.diffHunkBg, light ? 2 : 3),
  };
  for (final MapEntry(key: name, value: (color, tint)) in surfaces.entries) {
    expect(color.r, color.g, reason: name);
    final maxBlue = ((color.g * 255).round() + tint) / 255;
    expect(color.b, inInclusiveRange(color.g, maxBlue), reason: name);
    _contrast('fg on $name', p.fg, color, 7);
    _contrast('muted on $name', p.muted, color, 4.5);
  }
  for (final green in [p.diffAddFg, p.diffAddBg]) {
    expect(
      green.g,
      greaterThan(math.max(green.r, green.b)),
      reason: 'addition',
    );
  }
  for (final red in [p.diffDelFg, p.diffDelBg]) {
    expect(red.r, greaterThan(math.max(red.g, red.b)), reason: 'deletion');
  }
  _contrast('diff addition', p.diffAddFg, p.diffAddBg, 4.5);
  _contrast('diff deletion', p.diffDelFg, p.diffDelBg, 4.5);
  if (light) {
    expect(p.accentSurface, const Color(0xFFE2E2E9));
    for (final (name, background) in [
      ('background', p.bg),
      ('sidebar', p.sidebar),
      ('selected session', p.accentSurface),
    ]) {
      _contrast('diff addition on $name', p.diffAddFg, background, 4.5);
      _contrast('diff deletion on $name', p.diffDelFg, background, 4.5);
    }
  }
}

void _checkSources() {
  final shadow = RegExp(
    r'\bBoxShadow\b|\b(?:boxShadow|shadows)\s*:(?!\s*null\b)',
  );
  final cursor = RegExp(r'\b(?:SystemMouseCursors|MouseCursor)\s*\.\s*(\w+)');
  final files = [
    File('lib/main.dart'),
    ...Directory('lib/ui')
        .listSync(recursive: true)
        .whereType<File>()
        .where((file) => file.path.endsWith('.dart')),
  ];
  expect(files.length, greaterThan(1));
  final usedCursors = <String>{};
  for (final file in files) {
    final source = file.readAsStringSync();
    expect(shadow.firstMatch(source)?.group(0), isNull, reason: file.path);
    for (final match in cursor.allMatches(source)) {
      expect(match[1], isIn(_cursors.keys), reason: file.path);
      usedCursors.add(match[1]!);
    }
  }
  expect(usedCursors, isNotEmpty);
}

void _checkRendering(WidgetTester tester) {
  for (final field in tester.widgetList<TextField>(find.byType(TextField))) {
    expect(field.selectionControls, same(desktopTextSelectionHandleControls));
    expect(field.showCursor, isNot(false));
    expect(field.decoration?.hoverColor, anyOf(isNull, Colors.transparent));
    expect(field.decoration?.focusColor, anyOf(isNull, Colors.transparent));
  }
  final objects = tester.allRenderObjects.toList();
  final boxes = objects.whereType<RenderDecoratedBox>();
  final regions = objects.whereType<MouseTrackerAnnotation>();
  expect(boxes, isNotEmpty);
  expect(regions, isNotEmpty);
  for (final model in objects.whereType<RenderPhysicalModel>()) {
    expect(model.elevation, 0, reason: '$model');
  }
  for (final shape in objects.whereType<RenderPhysicalShape>()) {
    expect(shape.elevation, 0, reason: '$shape');
  }
  for (final box in boxes) {
    final shadows = switch (box.decoration) {
      BoxDecoration(:final boxShadow) => boxShadow,
      ShapeDecoration(:final shadows) => shadows,
      _ => null,
    };
    expect(shadows, anyOf(isNull, isEmpty), reason: '$box');
  }
  for (final region in regions) {
    expect(region.cursor, isIn(_cursors.values), reason: '$region');
  }
}

Color _background(WidgetTester tester, Finder text) {
  final box = tester
      .element(text)
      .findAncestorRenderObjectOfType<RenderDecoratedBox>()!;
  return (box.decoration as BoxDecoration).color!;
}

final _composer = find.byType(FlintComposer);
final _palette = find.byType(FlintSearchPalette);
final _help = find.byType(FlintShortcutsOverlay);
final _settings = find.byType(FlintSettings);
final _send = find.byKey(const ValueKey('composer-send'));

EditableText _focusedEditor(WidgetTester tester, Finder owner) {
  final field = find.descendant(of: owner, matching: find.byType(EditableText));
  final editor = tester.widget<EditableText>(field);
  expect(primaryFocus, same(editor.focusNode), reason: '$owner');
  expect(
    tester.getSemantics(field),
    isSemantics(isTextField: true, isFocused: true, isFocusable: true),
    reason: '$owner',
  );
  return editor;
}

Future<void> _key(
  WidgetTester tester,
  LogicalKeyboardKey key, {
  LogicalKeyboardKey? modifier,
}) async {
  if (modifier != null) await tester.sendKeyDownEvent(modifier);
  try {
    await tester.sendKeyEvent(key);
  } finally {
    if (modifier != null) await tester.sendKeyUpEvent(modifier);
  }
  await tester.pumpAndSettle();
}

Future<void> _ctrl(WidgetTester tester, LogicalKeyboardKey key) =>
    _key(tester, key, modifier: LogicalKeyboardKey.controlLeft);

Future<void> _shiftTab(WidgetTester tester) => _key(
  tester,
  LogicalKeyboardKey.tab,
  modifier: LogicalKeyboardKey.shiftLeft,
);

void _button(
  WidgetTester tester,
  String label, {
  Finder? within,
  bool enabled = true,
  bool? focused,
}) {
  final button = within == null
      ? find.ancestor(of: find.text(label), matching: find.byType(TextButton))
      : find.descendant(of: within, matching: find.byType(TextButton));
  final node = tester.getSemantics(button);
  expect(node.label.trim(), startsWith(label));
  expect(
    node,
    isSemantics(
      isButton: true,
      isEnabled: enabled,
      isFocusable: enabled,
      hasTapAction: enabled,
      isFocused: focused,
    ),
  );
}

Future<void> _desktop(WidgetTester tester) async {
  await tester.binding.setSurfaceSize(const Size(1280, 840));
  const window = MethodChannel('flint/window');
  final messenger = tester.binding.defaultBinaryMessenger;
  messenger.setMockMethodCallHandler(window, (_) async => null);
  addTearDown(() {
    messenger.setMockMethodCallHandler(window, null);
    return tester.binding.setSurfaceSize(null);
  });
}

// Flint's Windows transport rejects Unix sockets. Its Unix transport
// rejects a path with no private parent before attempting to connect.
Future<void> _mountApp(WidgetTester tester) async {
  await _desktop(tester);
  final profiles = DaemonProfileStore.memory();
  const offline = DaemonEndpointProfile(
    id: 'offline',
    name: 'Offline',
    kind: DaemonEndpointKind.unixSocket,
    socketPath: '/offline',
  );
  await profiles.upsert(offline);
  await profiles.setActive(offline.id);
  // A relative home makes DisplayPrefs.localFile return null, so zoom
  // shortcuts cannot read or overwrite the developer's preferences.
  final relative = Directory('.');
  await IOOverrides.runZoned(() async {
    await tester.pumpWidget(
      Flint(desktop: true, createProfiles: () => profiles),
    );
    await tester.pumpAndSettle();
  }, createDirectory: (_) => relative);
  expect(
    tester.widget<FlintShell>(find.byType(FlintShell)).displayFile,
    isNull,
  );
}

// Populate the real shell with a closed feed and a deterministic page.
// Ctrl+1 selects the session through the normal desktop key handler.
Future<void> _mountConversation(
  WidgetTester tester,
  Brightness brightness,
) async {
  await _desktop(tester);
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(brightness),
      home: FlintShell(
        dark: brightness == Brightness.dark,
        onToggleTheme: () {},
        feedFactory: (meta) {
          final feed = SessionFeed(
            '',
            SessionCursor(sessionId: meta.sessionId),
          );
          unawaited(feed.close());
          return feed;
        },
        command: (command) async => switch (command) {
          DesktopCommandSessions() => DesktopReplySessions(
            settings: const DesktopSettings(
              providers: [],
              models: [],
              routing: RoleRouting(),
              leftWidth: 248,
              rightWidth: 340,
            ),
            sessions: [
              ChatSession(
                sessionId: 'read',
                label: '阅读会话',
                after: WireU64('0'),
              ),
            ],
          ),
          _ => const DesktopReplyAccepted(),
        },
      ),
    ),
  );
  await tester.pumpAndSettle();
  await _ctrl(tester, LogicalKeyboardKey.digit1);
  tester
      .widget<FlintComposer>(_composer)
      .session!
      .synchronize(
        HistoryPage(
          sessionId: 'read',
          turns: [
            HistoryTurn(
              number: 1,
              userText: '问题',
              assistantText: '回答正文',
              artifacts: [
                HistoryArtifact(
                  callId: 'sample',
                  kind: ArtifactKind.diff,
                  body: HistoryBodyInline(
                    text: InlineText(
                      '--- a/sample\n+++ b/sample\n@@ -1,1 +1,2 @@\n-old\n+one\n+two',
                    ),
                  ),
                ),
              ],
            ),
          ],
        ),
      );
  await tester.pumpAndSettle();
}

void main() {
  final windows = TargetPlatformVariant.only(TargetPlatform.windows);
  test(
    'Desktop UI sources use flat surfaces and approved cursors',
    _checkSources,
  );

  for (final (brightness, palette) in [
    (Brightness.light, FlintPalette.light),
    (Brightness.dark, FlintPalette.dark),
  ]) {
    test(
      '$brightness neutral surfaces, AAA body, AA captions and diff text',
      () => _checkPalette(brightness, palette),
    );

    testWidgets(
      '$brightness shell, transcript, composer and settings stay flat and labeled',
      (tester) async {
        await _mountConversation(tester, brightness);
        for (final type in [
          FlintShell,
          FlintSidebar,
          FlintTranscript,
          FlintComposer,
        ]) {
          final surface = find.byType(type);
          expect(surface, findsOneWidget);
          expect(Theme.of(tester.element(surface)).brightness, brightness);
        }
        _focusedEditor(tester, _composer);
        _checkRendering(tester);
        _button(tester, '新建会话');
        _button(tester, '设置');
        for (final (key, label) in [
          ('global-search-toggle', '全局搜索与快捷命令'),
          ('top-shortcuts-toggle', '快捷键速查'),
          ('inspector-toggle', '打开检查器'),
        ]) {
          _button(tester, label, within: find.byKey(ValueKey(key)));
        }
        _button(tester, '发送', within: _send, enabled: false);

        await _ctrl(tester, LogicalKeyboardKey.comma);
        expect(_settings, findsOneWidget);
        expect(Theme.of(tester.element(_settings)).brightness, brightness);
        _checkRendering(tester);
        _button(tester, '返回应用');
        await _key(tester, LogicalKeyboardKey.escape);
        expect(_settings, findsNothing);
        _focusedEditor(tester, _composer);
      },
      variant: windows,
    );

    testWidgets(
      '$brightness review card and expanded diff use readable additions and deletions',
      (tester) async {
        await _mountConversation(tester, brightness);
        final summary = find.descendant(
          of: find.byType(FlintTranscript),
          matching: find.text('+2 -1'),
        );
        final span = tester.renderObject<RenderParagraph>(summary).text;
        final surface = _background(tester, summary);
        for (final (label, color) in [
          ('+2', palette.diffAddFg),
          ('-1', palette.diffDelFg),
        ]) {
          final offset = span.toPlainText().indexOf(label);
          final count = span.getSpanForPosition(TextPosition(offset: offset))!;
          expect(count.toPlainText(), label);
          expect(count.style?.color, color);
          _contrast(label, color, surface, 4.5);
        }
        final expand = find.byTooltip('展开行内差异');
        _button(tester, '展开行内差异', within: expand);
        await tester.tap(expand);
        await tester.pumpAndSettle();
        _checkRendering(tester);
        expect(find.byType(FlintDiffView), findsOneWidget);
        for (final (line, fg, bg, minimum) in [
          ('已更改 1 个文件', palette.fg, palette.surface, 7.0),
          ('@@ -1,1 +1,2 @@', palette.muted, palette.diffHunkBg, 4.5),
          ('+one', palette.diffAddFg, palette.diffAddBg, 4.5),
          ('-old', palette.diffDelFg, palette.diffDelBg, 4.5),
        ]) {
          final row = find.descendant(
            of: find.byType(FlintTranscript),
            matching: find.text(line),
          );
          final richText = find.descendant(
            of: row,
            matching: find.byType(RichText),
          );
          final ink = tester
              .renderObject<RenderParagraph>(richText)
              .text
              .style!
              .color!;
          final paper = _background(tester, row);
          expect(ink, fg, reason: line);
          expect(paper, bg, reason: line);
          _contrast(line, ink, paper, minimum);
        }
      },
      variant: windows,
    );

    testWidgets(
      '$brightness zoom affects rendered replies and Ctrl+N opens a focused draft',
      (tester) async {
        await _mountConversation(tester, brightness);
        final editor = _focusedEditor(tester, _composer);
        tester.testTextInput.enterText('未发送的草稿');
        await tester.pumpAndSettle();
        _button(tester, '发送', within: _send);
        double fontSize() =>
            tester.widget<Text>(find.text('回答正文')).textSpan!.style!.fontSize!;
        final initial = fontSize();
        for (final (key, percent) in _zoomSteps) {
          await _ctrl(tester, key);
          expect(fontSize(), closeTo(initial * percent / 100, 0.001));
          expect(
            _focusedEditor(tester, _composer).style.fontSize,
            editor.style.fontSize,
          );
        }
        await _key(tester, LogicalKeyboardKey.tab);
        expect(editor.focusNode.hasFocus, isFalse);
        _button(tester, '配置模型', focused: true);
        await _ctrl(tester, LogicalKeyboardKey.keyN);
        expect(find.byType(FlintTranscript), findsNothing);
        expect(tester.widget<FlintComposer>(_composer).session, isNull);
        expect(_focusedEditor(tester, _composer).controller.text, isEmpty);
        await _ctrl(tester, LogicalKeyboardKey.digit1);
        expect(_focusedEditor(tester, _composer).controller.text, '未发送的草稿');
      },
      variant: windows,
    );
  }

  testWidgets(
    'Flint desktop: Ctrl+N, search toggle, Escape and zoom keep the editor usable',
    (tester) async {
      await _mountApp(tester);
      await _ctrl(tester, LogicalKeyboardKey.keyK);
      _focusedEditor(tester, _palette);
      await _ctrl(tester, LogicalKeyboardKey.keyN);
      expect(_palette, findsNothing);
      final editor = _focusedEditor(tester, _composer);
      tester.testTextInput.enterText('保留草稿');
      await tester.pumpAndSettle();
      for (final toggle in [true, false]) {
        await _ctrl(tester, LogicalKeyboardKey.keyK);
        expect(_palette, findsOneWidget);
        final search = _focusedEditor(tester, _palette);
        _checkRendering(tester);
        if (toggle) {
          await _key(tester, LogicalKeyboardKey.tab);
          _button(
            tester,
            '关闭',
            within: find.byTooltip('关闭 (Esc)'),
            focused: true,
          );
          await _shiftTab(tester);
          expect(primaryFocus, same(search.focusNode));
          await _shiftTab(tester);
          _button(tester, '仅收藏', focused: true);
          await _key(tester, LogicalKeyboardKey.tab);
          expect(primaryFocus, same(search.focusNode));
          await _ctrl(tester, LogicalKeyboardKey.keyK);
        } else {
          await _key(tester, LogicalKeyboardKey.escape);
        }
        expect(_palette, findsNothing);
        final restored = _focusedEditor(tester, _composer);
        expect(restored.focusNode, same(editor.focusNode));
        expect(restored.controller.text, '保留草稿');
      }
      final prefs = tester
          .widget<FlintDisplay>(find.byType(FlintDisplay))
          .notifier!;
      expect(prefs.size, ReadingSize.standard);
      for (final (key, percent) in _zoomSteps) {
        await _ctrl(tester, key);
        expect(prefs.size.percent, percent);
        _focusedEditor(tester, _composer);
      }
    },
    variant: windows,
  );

  testWidgets(
    'Flint desktop: Ctrl+/ toggles help, Tab reverses with Shift and Esc restores focus',
    (tester) async {
      await _mountApp(tester);
      await _ctrl(tester, LogicalKeyboardKey.keyN);
      final editor = _focusedEditor(tester, _composer);
      await _ctrl(tester, LogicalKeyboardKey.slash);
      expect(_help, findsOneWidget);
      expect(editor.focusNode.hasFocus, isFalse);
      await _ctrl(tester, LogicalKeyboardKey.slash);
      expect(_help, findsNothing);
      _focusedEditor(tester, _composer);

      await _ctrl(tester, LogicalKeyboardKey.slash);
      expect(_help, findsOneWidget);
      _checkRendering(tester);
      final panel = Focus.of(tester.element(_help));
      expect(primaryFocus, same(panel));
      expect(tester.getSemantics(find.text('导航')), isSemantics(isHeader: true));
      await _key(tester, LogicalKeyboardKey.tab);
      _button(
        tester,
        '关闭快捷键速查',
        within: find.byTooltip('关闭快捷键速查'),
        focused: true,
      );
      final first = primaryFocus;
      await _key(tester, LogicalKeyboardKey.tab);
      _button(tester, '自定义快捷键', focused: true);
      final last = primaryFocus;
      await _key(tester, LogicalKeyboardKey.tab);
      expect(primaryFocus, same(panel));
      await _shiftTab(tester);
      expect(primaryFocus, same(last));
      await _shiftTab(tester);
      expect(primaryFocus, same(first));
      await _key(tester, LogicalKeyboardKey.escape);
      expect(_help, findsNothing);
      expect(
        _focusedEditor(tester, _composer).focusNode,
        same(editor.focusNode),
      );
    },
    variant: windows,
  );
}
