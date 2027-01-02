import 'dart:async';
import 'dart:io';
import 'dart:math' as math;

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/remote_profiles.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/main.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/display_prefs.dart';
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
  expect(p.diffAddFg.g, greaterThan(math.max(p.diffAddFg.r, p.diffAddFg.b)));
  expect(p.diffDelFg.r, greaterThan(math.max(p.diffDelFg.g, p.diffDelFg.b)));
  _contrast('diff addition', p.diffAddFg, p.diffAddBg, 4.5);
  _contrast('diff deletion', p.diffDelFg, p.diffDelBg, 4.5);
}

void _checkSources() {
  final shadow = RegExp(r'\bBoxShadow\s*[(.]|\bboxShadow\s*:(?!\s*null\b)');
  final cursor = RegExp(r'\b(?:SystemMouseCursors|MouseCursor)\s*\.\s*(\w+)');
  final files = [
    File('lib/main.dart'),
    ...Directory('lib/ui')
        .listSync(recursive: true)
        .whereType<File>()
        .where((file) => file.path.endsWith('.dart')),
  ];
  expect(files.length, greaterThan(1));
  for (final file in files) {
    final source = file.readAsStringSync();
    expect(shadow.firstMatch(source)?.group(0), isNull, reason: file.path);
    for (final match in cursor.allMatches(source)) {
      expect(match[1], isIn(_cursors.keys), reason: file.path);
    }
  }
}

void _checkRendering(WidgetTester tester) {
  final objects = tester.allRenderObjects;
  final boxes = objects.whereType<RenderDecoratedBox>();
  final regions = objects.whereType<MouseTrackerAnnotation>();
  expect(boxes, isNotEmpty);
  expect(regions, isNotEmpty);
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

final _composer = find.byType(FlintComposer);
final _palette = find.byType(FlintSearchPalette);
final _help = find.byType(FlintShortcutsOverlay);
final _settings = find.byType(FlintSettings);
final _send = find.byKey(const ValueKey('composer-send'));

EditableText _focusedEditor(WidgetTester tester, Finder owner) {
  final field = find.descendant(of: owner, matching: find.byType(EditableText));
  final editor = tester.widget<EditableText>(field);
  expect(primaryFocus, same(editor.focusNode), reason: '$owner');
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
  expect(node.label.trim(), contains(label));
  expect(
    node,
    isSemantics(
      isButton: true,
      isEnabled: enabled,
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

// The production entry point is Flint(desktop: true). An in-memory profile
// with an unsupported transport keeps the app offline on every host.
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
        const HistoryPage(
          sessionId: 'read',
          turns: [
            HistoryTurn(
              number: 1,
              userText: '问题',
              assistantText: '回答正文',
              artifacts: [],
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
          ('inspector-toggle', '检查器'),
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
      await _ctrl(tester, LogicalKeyboardKey.keyN);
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
