import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/git_panel.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/prompt_snippets.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/syntax.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/rendering.dart' show RenderRepaintBoundary;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _path = 'lib/network/retry_policy.dart';
const _first = '@@ -6,7 +6,9 @@ class RetryPolicy {';
const _second = '@@ -21,5 +23,5 @@';
const _patch =
    '''--- a/$_path
+++ b/$_path
$_first
   const RetryPolicy();

-  static const limit = 5;
+  static const limit = 3;
+  static const cap = 8;

   bool allows(int code) {
-    return code >= 400;
+    return code == 429 ||
+        code == 503;
   }
$_second
   int delay(int attempt) {
-    const base = 2;
-    return base * attempt;
+    final s = 1 << attempt; // base/cap
+    return min(s, cap);
   }
 }
''';

Finder _code(String text) => find.text(text);

Future<void> _mount(
  WidgetTester tester,
  String patch, {
  double width = 520,
  ValueChanged<String>? quote,
  Brightness tone = Brightness.light,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(tone),
      home: Scaffold(
        body: Center(
          child: SizedBox(
            width: width,
            child: FlintGitDiff(
              path: _path,
              text: patch,
              onQuote: quote ?? (_) {},
            ),
          ),
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
  expect(tester.takeException(), isNull);
}

Future<void> _tap(WidgetTester tester, Finder target) async {
  await tester.tap(target);
  await tester.pumpAndSettle();
  expect(tester.takeException(), isNull);
}

Finder _inGit(Finder match) =>
    find.descendant(of: find.byType(FlintGitPanel), matching: match);

// Sample the rendered desktop at 1x. A theme change that paints outside the
// rounded button (including on an ancestor Material) must fail this check.
Future<ByteData> _pixels(WidgetTester tester) async {
  final boundary = tester.renderObject<RenderRepaintBoundary>(
    find.byKey(_boundary),
  );
  final data = await tester.runAsync(() async {
    final image = await boundary.toImage();
    try {
      return await image.toByteData();
    } finally {
      image.dispose();
    }
  });
  return data!;
}

void _checkHoverPixels(Rect rect, int stride, ByteData before, ByteData after) {
  final clip = RRect.fromRectAndRadius(
    rect,
    const Radius.circular(8),
  ).inflate(.75);
  var changed = 0;
  for (var y = rect.top.floor() - 5; y < rect.bottom.ceil() + 5; y++) {
    for (var x = rect.left.floor() - 5; x < rect.right.ceil() + 5; x++) {
      final offset = (y * stride + x) * 4;
      if (before.getUint32(offset) == after.getUint32(offset)) continue;
      changed++;
      if (!clip.contains(Offset(x + .5, y + .5))) {
        fail('Hover painted outside the hunk control at ($x, $y)');
      }
    }
  }
  expect(changed, greaterThan(0));
}

void _checkButton(WidgetTester tester, Finder control) {
  final clip = find.descendant(of: control, matching: find.byType(ClipRRect));
  expect(
    tester.widget<ClipRRect>(clip.first).borderRadius,
    BorderRadius.circular(8),
  );
  final button = tester.widget<TextButton>(
    find.descendant(of: control, matching: find.byType(TextButton)),
  );
  final style = button.style!;
  expect(style.splashFactory, NoSplash.splashFactory);
  for (final state in [
    WidgetState.hovered,
    WidgetState.focused,
    WidgetState.pressed,
    WidgetState.selected,
    WidgetState.disabled,
  ]) {
    final states = {state};
    expect(style.elevation!.resolve(states), 0);
    expect(style.shadowColor!.resolve(states), Colors.transparent);
    expect(style.surfaceTintColor!.resolve(states), Colors.transparent);
    expect(style.overlayColor!.resolve(states), Colors.transparent);
    expect(style.side!.resolve(states)!.width, 1);
    expect(
      style.mouseCursor!.resolve(states),
      anyOf(SystemMouseCursors.click, SystemMouseCursors.basic),
    );
  }
}

void main() {
  test(
    'word edits preserve identifiers, punctuation, and UTF-16 boundaries',
    () {
      const old = 'return send("📬", count + 1);';
      const next = 'return send("📦", attempts + 3);';
      final edits = changedWordRanges(old, next);
      expect(edits.removed.map((r) => r.textInside(old)), ['📬', 'count', '1']);
      expect(edits.added.map((r) => r.textInside(next)), [
        '📦',
        'attempts',
        '3',
      ]);
      expect(changedWordRanges('x ' * 130, 'y').removed, isEmpty);
      expect(changedWordRanges('1' * 10000, 'x').added, isEmpty);
    },
  );

  testWidgets(
    'split aligns unequal runs, context, long lines and old/new gutters',
    (tester) async {
      final wide = 'a' * 92;
      final patch =
          '@@ -41,4 +100,4 @@\r\n-$wide\r\n-old2\r\n+new\r\n same\r\n+extra\r\n next\r\n';
      await _mount(tester, patch);
      expect(_code('same'), findsOneWidget);
      expect(find.text('41'), findsOneWidget);
      expect(find.text('100'), findsOneWidget);
      await _tap(tester, find.text('并排'));
      Offset top(String text) => tester.getTopLeft(_code(text));
      expect(top(wide).dy, top('new').dy);
      expect(top(wide).dx, lessThan(top('new').dx));
      expect(top('old2').dy, greaterThan(tester.getBottomLeft(_code(wide)).dy));
      expect(_code('same'), findsNWidgets(2));
      expect(top('42').dy, lessThan(top('101').dy));
      expect(top('43').dy, top('101').dy);
      expect(top('102').dy, lessThan(top('44').dy));
      expect(top('44').dy, top('103').dy);
      expect(top('extra').dx, top('new').dx);
      expect(find.text('104'), findsNothing);
      await _tap(tester, find.text('统一'));
      expect(_code('same'), findsOneWidget);
    },
  );

  testWidgets(
    'long lines scroll horizontally without moving gutters or the opposite column',
    (tester) async {
      final long = '0123456789' * 1200;
      final patch = '@@ -8,2 +9,2 @@\n-$long\n+short\n tail';
      for (final width in [252.0, 452.0, 492.0, 640.0]) {
        await _mount(tester, patch, width: width);
        final split = width >= 492;
        final toggle = find.widgetWithText(FlintButton, '并排');
        expect(tester.widget<FlintButton>(toggle).onPressed != null, split);
        if (split) await _tap(tester, toggle);
        final line = _code(long);
        final view = find.ancestor(
          of: line,
          matching: find.byType(SingleChildScrollView),
        );
        final start = tester.getTopLeft(line);
        final gutter = tester.getTopLeft(find.text('8'));
        final other = tester.getTopLeft(_code('short'));
        expect(tester.getSize(line).height, lessThan(25));
        expect(_code('tail'), findsNWidgets(split ? 2 : 1));
        if (split) {
          expect(start.dy, other.dy);
          expect(tester.getRect(view).right, lessThan(other.dx));
        }
        await tester.drag(view, const Offset(-100, 0));
        await tester.pumpAndSettle();
        expect(tester.getTopLeft(line).dx, lessThan(start.dx - 40));
        expect(tester.getTopLeft(find.text('8')), gutter);
        expect(tester.getTopLeft(_code('short')), other);
        expect(tester.takeException(), isNull);
      }
    },
  );

  testWidgets(
    'narrow inspector falls back and restores split and folds on resize',
    (tester) async {
      await _mount(tester, _patch);
      await _tap(tester, find.text('并排'));
      await tester.ensureVisible(find.text(_second));
      await _tap(tester, find.text(_second));
      expect(_code('    return min(s, cap);'), findsNothing);
      expect(_code('  const RetryPolicy();'), findsNWidgets(2));
      await _mount(tester, _patch, width: 232);
      expect(_code('  const RetryPolicy();'), findsOneWidget);
      final button = tester.widget<FlintButton>(
        find.widgetWithText(FlintButton, '并排'),
      );
      expect(button.onPressed, isNull);
      expect(button.tooltip, contains('520'));
      await _mount(tester, _patch, width: 492);
      expect(_code('  const RetryPolicy();'), findsNWidgets(2));
      expect(_code('    return min(s, cap);'), findsNothing);
      await tester.ensureVisible(find.text(_second));
      await _tap(tester, find.text(_second));
      await tester.drag(find.byType(ListView), const Offset(0, -230));
      await tester.pumpAndSettle();
      expect(_code('    return min(s, cap);'), findsOneWidget);
    },
  );

  testWidgets(
    'quotes a folded deletion, keeps header-like code and ignores EOF markers in counts',
    (tester) async {
      final quotes = <String>[];
      const first = '@@ -14,2 +13,0 @@ removed';
      const patch =
          '--- a/x\n+++ b/x\n$first\n--- old\n-foo\n\\ No newline at end of file\n@@ -18 +17 @@\n-abc\n+++ new\n';
      await _mount(tester, patch, quote: quotes.add);
      expect(_code('-- old'), findsOneWidget);
      expect(_code('++ new'), findsOneWidget);
      expect(find.text('−3'), findsOneWidget);
      expect(find.text('+1'), findsOneWidget);
      await _tap(tester, find.text(first));
      await _tap(tester, find.text('引用').first);
      await _tap(tester, find.text('引用').last);
      expect(quotes, [
        '$_path:L14-L15\n$first\n--- old\n-foo\n\\ No newline at end of file',
        '$_path:L17\n@@ -18 +17 @@\n-abc\n+++ new',
      ]);
    },
  );

  testWidgets('EOF annotations stay on their side of an aligned replacement', (
    tester,
  ) async {
    const note = r'\ No newline at end of file';
    await _mount(tester, '@@ -2 +2 @@\n-old\n$note\n+new\n$note');
    await _tap(tester, find.text('并排'));
    final old = tester.getTopLeft(_code('old'));
    final next = tester.getTopLeft(_code('new'));
    expect(old.dy, next.dy);
    expect(tester.getTopLeft(_code(note).first).dx, old.dx);
    expect(tester.getTopLeft(_code(note).last).dx, next.dx);
  });

  testWidgets(
    'large patch builds lazily and quotes both sides within a small budget',
    (tester) async {
      final quotes = <String>[];
      final patch =
          '@@ -1,1000 +1,1000 @@\n${'-old\n' * 1000}${'+new\n' * 1000}';
      await _mount(tester, patch, quote: quotes.add);
      expect(_code('old').evaluate().length, lessThan(100));
      await _tap(tester, find.text('引用'));
      expect(quotes.single, contains('-old\n'));
      expect(quotes.single, contains('+new\n'));
      expect(quotes.single.split('\n'), hasLength(15));
    },
  );

  for (final tone in Brightness.values) {
    testWidgets('${tone.name} syntax and word backgrounds retain AA contrast', (
      tester,
    ) async {
      await _mount(tester, _patch, tone: tone);
      await _tap(tester, find.text('并排'));
      final p = tone == Brightness.dark
          ? FlintPalette.dark
          : FlintPalette.light;
      for (final (n, bg, fg) in [
        ('3', p.diffAddBg, p.diffAddFg),
        ('5', p.diffDelBg, p.diffDelFg),
      ]) {
        final line = _code('  static const limit = $n;');
        final span = tester.widget<Text>(line).textSpan! as TextSpan;
        final tokens = span.children!.cast<TextSpan>();
        expect(
          tokens.firstWhere((t) => t.text == 'const').style?.fontWeight,
          FontWeight.w600,
        );
        expect(
          tokens.firstWhere((t) => t.text == n).style?.backgroundColor,
          isNotNull,
        );
        void check(Color text, Color surface) {
          final a = text.computeLuminance() + .05;
          final b = surface.computeLuminance() + .05;
          expect(a > b ? a / b : b / a, greaterThanOrEqualTo(4.5));
        }

        check(fg, bg);
        check(p.muted, bg);
        for (final t in tokens) {
          check(t.style?.color ?? p.fg, t.style?.backgroundColor ?? bg);
        }
      }
    });
  }

  for (final (width, tone) in [
    (280, Brightness.light),
    (480, Brightness.dark),
  ]) {
    testWidgets('Git controls stay flat and unified at $width px', (
      tester,
    ) async {
      await _openReview(tester, tone, width: width, undone: true);
      final p = tone == Brightness.dark
          ? FlintPalette.dark
          : FlintPalette.light;
      final mouse = await tester.createGesture(
        kind: ui.PointerDeviceKind.mouse,
      );
      await mouse.addPointer();
      addTearDown(mouse.removePointer);
      Finder control(String text) =>
          _inGit(find.widgetWithText(FlintButton, text)).first;
      expect(tester.widget<FlintButton>(control('统一')).selected, isTrue);
      expect(tester.widget<FlintButton>(control('并排')).onPressed, isNull);
      expect(_code('  const RetryPolicy();'), findsOneWidget);
      final refresh = _inGit(
        find.byWidgetPredicate(
          (w) => w is FlintButton && w.tooltip == '刷新 Git 状态',
        ),
      );
      final header = control(_first);
      for (final target in [
        header,
        refresh,
        control(_path),
        control('统一'),
        control('并排'),
        control('引用'),
        control('新建分支'),
      ]) {
        await tester.ensureVisible(target);
        await tester.pumpAndSettle();
        final before = target == header ? await _pixels(tester) : null;
        await mouse.moveTo(tester.getCenter(target));
        await tester.pumpAndSettle();
        if (before != null) {
          _checkHoverPixels(
            tester.getRect(header),
            tester.view.physicalSize.width.toInt(),
            before,
            await _pixels(tester),
          );
        }
        _checkButton(tester, target);
        final button = tester.widget<TextButton>(
          find.descendant(of: target, matching: find.byType(TextButton)),
        );
        if (button.enabled) {
          expect(button.statesController!.value, contains(WidgetState.hovered));
          expect(
            button.style!.backgroundColor!.resolve({WidgetState.hovered}),
            tester.widget<FlintButton>(target).selected
                ? p.accentSurface
                : p.hover,
          );
        }
        expect(tester.takeException(), isNull);
      }
      await _tap(tester, control('新建分支'));
      final field = _inGit(find.widgetWithText(TextField, '新分支名称，例如 feat/ui'));
      await tester.ensureVisible(field);
      await mouse.moveTo(tester.getCenter(field));
      await _tap(tester, field);
      final input = tester.widget<TextField>(field);
      expect(input.focusNode!.hasFocus, isTrue);
      expect(input.decoration!.isCollapsed, isTrue);
      expect(input.decoration!.filled, isFalse);
      expect(input.decoration!.hoverColor, isNull);
      final frame = tester.widget<FlintFieldFrame>(
        find.ancestor(of: field, matching: find.byType(FlintFieldFrame)),
      );
      expect(frame.color, p.elevated);
      expect(frame.outlined, isTrue);
      expect(
        find.ancestor(of: field, matching: find.byType(ClipRRect)),
        findsWidgets,
      );
    });
  }

  for (final fromCard in [false, true]) {
    final panel = fromCard ? 'Changes' : 'Git';
    testWidgets(
      '$panel inspector attaches the selected hunk to the active draft',
      (tester) async {
        final prompts = <String>[];
        await _openReview(
          tester,
          Brightness.light,
          prompts: prompts,
          fromCard: fromCard,
        );
        FlintComposer composer() =>
            tester.widget<FlintComposer>(find.byType(FlintComposer));
        composer().controller.text = '检查这段代码';
        await tester.pumpAndSettle();
        expect(_code('  const RetryPolicy();'), findsOneWidget);
        await _tap(tester, find.text('并排'));
        expect(_code('  const RetryPolicy();'), findsNWidgets(2));
        await _tap(tester, find.text(_first));
        expect(_code('  const RetryPolicy();'), findsNothing);
        await _tap(tester, find.text('引用').last);
        final quotes = composer().attachedQuotes;
        expect(composer().controller.text, '检查这段代码');
        expect(composer().focusNode.hasFocus, isTrue);
        expect(quotes.single.label, 'retry_policy.dart:L23-L27');
        expect(quotes.single.isFile, isFalse);
        expect(
          quotes.single.text,
          '$_path:L23-L27\n${_patch.substring(_patch.indexOf(_second)).trimRight()}',
        );
        expect(quotes.single.text, isNot(contains('limit')));
        expect(find.text('并排'), findsOneWidget);
        await _tap(tester, find.byKey(const ValueKey('composer-send')));
        expect(prompts.single, '[引用]\n${quotes.single.text}\n\n检查这段代码');
      },
    );
  }

  testWidgets('Changes resumes a partial hunk after a failed page at 260 px', (
    tester,
  ) async {
    final offsets = <int>[];
    await _openReview(
      tester,
      Brightness.dark,
      fromCard: true,
      width: 260,
      offsets: offsets,
      failOnce: true,
    );
    expect(
      tester
          .widget<FlintButton>(find.widgetWithText(FlintButton, '并排'))
          .onPressed,
      isNull,
    );
    await _tap(tester, find.text('retry_policy.dart'));
    await _tap(tester, find.text('retry_policy_test.dart'));
    expect(offsets, [0]);
    expect(_code('const label = "旧";'), findsOneWidget);
    expect(_code('const lab'), findsNothing);
    await _tap(tester, find.text('引用'));
    expect(
      tester
          .widget<FlintComposer>(find.byType(FlintComposer))
          .attachedQuotes
          .single
          .text,
      '$_other:L4\n@@ -4 +4 @@\n-const label = "旧";\n…',
    );
    final readMore = tester
        .widget<FlintButton>(find.widgetWithText(FlintButton, '继续读取'))
        .onPressed!;
    // Two clicks before the next frame must share the same byte request.
    readMore();
    readMore();
    await tester.pumpAndSettle();
    await _tap(tester, find.text('读取失败，重试'));
    // A stale callback must not restart the completed blob at offset zero.
    readMore();
    await tester.pumpAndSettle();
    final next = utf8.encode(_page).length;
    expect(offsets, [0, next, next]);
    expect(_code('const label = "新";'), findsOneWidget);
    expect(find.text('继续读取'), findsNothing);
  });

  testWidgets(
    'external files load on selection, paginating at UTF-8 byte offsets',
    (tester) async {
      final offsets = <int>[];
      await _openReview(tester, Brightness.dark, offsets: offsets);
      expect(offsets, isEmpty);
      await _tap(tester, find.text('并排'));
      await _tap(tester, _inGit(find.text(_path)));
      expect(
        find.ancestor(
          of: find.text(_other),
          matching: find.byWidgetPredicate(
            (w) =>
                w is ClipRRect && w.borderRadius == BorderRadius.circular(10),
          ),
        ),
        findsWidgets,
      );
      final menu = _inGit(find.widgetWithText(FlintButton, _path));
      _checkButton(tester, menu);
      expect(tester.widget<FlintButton>(menu).selected, isTrue);
      await _tap(tester, find.text(_other));
      expect(offsets, [0]);
      expect(
        tester
            .widget<FlintButton>(find.widgetWithText(FlintButton, '并排'))
            .selected,
        isTrue,
      );
      expect(_code('const label = "旧";'), findsOneWidget);
      expect(_code('const label = "新";'), findsNothing);
      await _tap(tester, find.text('引用'));
      expect(
        tester
            .widget<FlintComposer>(find.byType(FlintComposer))
            .attachedQuotes
            .single
            .text,
        '$_other:L4\n@@ -4 +4 @@\n-const label = "旧";\n…',
      );
      await _tap(tester, find.text('继续读取'));
      expect(offsets, [0, utf8.encode(_page).length]);
      expect(_code('const label = "新";'), findsOneWidget);
      expect(find.text('继续读取'), findsNothing);
    },
  );

  if (const bool.fromEnvironment('FLINT_DIFF_PREVIEW')) {
    setUpAll(() async {
      for (final family in ['Segoe UI', 'Noto Sans SC', 'Cascadia Mono']) {
        final file = File('../../TMP/preview_fonts/$family.ttf');
        await (FontLoader(
          family,
        )..addFont(file.readAsBytes().then(ByteData.sublistView))).load();
      }
    });
    for (final (name, tone) in [
      for (final tone in Brightness.values) ('diff_review_${tone.name}', tone),
      ('changes_split_dark', Brightness.dark),
    ]) {
      testWidgets('Diff preview $name', (tester) async {
        await _openReview(tester, tone, fromCard: name == 'changes_split_dark');
        await _tap(tester, find.text('并排'));
        expect(_code('  const RetryPolicy();'), findsNWidgets(2));
        final boundary = tester.renderObject<RenderRepaintBoundary>(
          find.byKey(_boundary),
        );
        await tester.runAsync(() async {
          final image = await boundary.toImage();
          expect(image.width, 1440);
          expect(image.height, 900);
          final data = await image.toByteData(format: ui.ImageByteFormat.png);
          image.dispose();
          final file = File('../../TMP/ui_preview_shots/$name.png');
          await file.parent.create(recursive: true);
          await file.writeAsBytes(data!.buffer.asUint8List());
        });
      });
    }
  }
}

const _boundary = ValueKey('review-desktop');
const _model = ModelRef(providerId: 'local', modelId: 'atlas');
DesktopSettings _settings(int width) => DesktopSettings(
  providers: const [
    ProviderConfig(
      id: 'local',
      name: '本地',
      enabled: true,
      format: ByokFormat.openAiCompatible,
      baseUrl: '',
    ),
  ],
  models: const [
    ModelConfig(
      providerId: 'local',
      modelId: 'atlas',
      displayName: 'Atlas Pro',
      enabled: true,
      supportsReasoning: false,
      contextLimit: 128000,
      multiplier: '1',
    ),
  ],
  routing: const RoleRouting(executor: _model, planner: _model),
  leftWidth: 248,
  rightWidth: width,
);
const _other = 'test/retry_policy_test.dart';
const _page = '@@ -4 +4 @@\n-const label = "旧";\n+const lab';
const _tail = 'el = "新";\n';
const _title = '调整重试策略与退避上限';

class _Snippets extends PromptSnippetStore {
  @override
  Future<PromptSnippets> load() async => PromptSnippets.defaults;
}

Future<void> _openReview(
  WidgetTester tester,
  Brightness tone, {
  List<int>? offsets,
  List<String>? prompts,
  int width = 520,
  bool undone = false,
  bool fromCard = false,
  bool failOnce = false,
}) async {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = const Size(1440, 900);
  addTearDown(tester.view.reset);

  final number = undone ? 123456789 : 1;
  final files = [
    FileChange(
      turnId: 'edit',
      number: number,
      path: _path,
      undone: undone,
      diff: HistoryArtifact(
        callId: 'policy',
        kind: ArtifactKind.diff,
        body: HistoryBodyInline(text: InlineText(_patch)),
      ),
    ),
    FileChange(
      turnId: 'edit',
      number: number,
      path: _other,
      undone: undone,
      diff: HistoryArtifact(
        callId: 'test',
        kind: ArtifactKind.diff,
        body: HistoryBodyExternal(
          blob: BlobRef(
            bytes: WireU64('${utf8.encode(_page + _tail).length}'),
            preview: InlineText('@@ -4 +4 @@'),
            hash: 'diff',
            mediaType: 'text/plain',
          ),
        ),
      ),
    ),
  ];
  const titles = [_title, '统一请求错误类型', '整理客户端超时配置', '缓存读写边界测试'];
  await tester.pumpWidget(
    RepaintBoundary(
      key: _boundary,
      child: MaterialApp(
        theme: buildFlintTheme(tone),
        home: FlintShell(
          dark: tone == Brightness.dark,
          onToggleTheme: () {},
          snippetStore: _Snippets(),
          feedFactory: (meta) {
            final feed = SessionFeed(
              '',
              SessionCursor(sessionId: meta.sessionId),
            );
            unawaited(feed.close());
            return feed;
          },
          command: (cmd) async => switch (cmd) {
            DesktopCommandSessions() => DesktopReplySessions(
              settings: _settings(width),
              workspaces: const [
                Workspace(workspaceId: 1, name: 'Atlas SDK', rootPath: 'atlas'),
              ],
              sessions: [
                for (final (i, title) in titles.indexed)
                  ChatSession(
                    sessionId: 's$i',
                    label: title,
                    workspaceId: 1,
                    after: WireU64('0'),
                    model: _model,
                    pinned: i == 0,
                  ),
              ],
            ),
            DesktopCommandWorkspaceStatus() =>
              const DesktopReplyWorkspaceStatus(branch: 'feat/retry-policy'),
            DesktopCommandChanges() => DesktopReplyChanges(files: files),
            DesktopCommandSend(:final prompt) => () {
              prompts?.add(prompt);
              return const DesktopReplyAccepted();
            }(),
            DesktopCommandGitBranches() => const DesktopReplyGitBranches(
              branches: [
                GitBranch(
                  name: 'feat/retry-policy',
                  current: true,
                  remote: false,
                  ahead: 1,
                  behind: 0,
                ),
              ],
            ),
            DesktopCommandGitRemotes() => const DesktopReplyGitRemotes(
              remotes: [],
            ),
            DesktopCommandReadArtifact(:final offset) => () {
              offsets?.add(offset);
              if (failOnce && offset > 0) {
                failOnce = false;
                return const DesktopReplyAccepted();
              }
              return offset == 0
                  ? DesktopReplyArtifactPage(
                      text: _page,
                      nextOffset: utf8.encode(_page).length,
                    )
                  : const DesktopReplyArtifactPage(text: _tail);
            }(),
            _ => const DesktopReplyAccepted(),
          },
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
  await _tap(tester, find.text(_title));
  final session = tester
      .widget<FlintComposer>(find.byType(FlintComposer))
      .session!;
  session.synchronize(
    HistoryPage(
      sessionId: 's0',
      turns: [
        HistoryTurn(
          number: number,
          turnId: 'edit',
          askState: AskState.answered,
          userText: '把客户端的固定间隔重试换成指数退避，只重试限流和服务暂时不可用的请求。',
          assistantText:
              '已更新 `RetryPolicy`，把重试判断和等待时间放在一起。\n\n'
              '- **触发条件**  仅重试 HTTP 429 和 503。其他错误直接返回。\n'
              '- **次数上限**  从 5 次降到 3 次，避免持续占用连接。\n'
              '- **退避间隔**  从 1 秒开始，每次翻倍，最长等待 8 秒。\n\n'
              '建议重点检查 `delay` 的起始值，调用方从第 0 次开始计数。',
          artifacts: [for (final file in files) file.diff],
        ),
      ],
    ),
  );
  session.setCaughtUp(true);
  await tester.pumpAndSettle();
  if (fromCard) {
    await _tap(tester, find.text(_path));
    expect(tester.widget<FlintGitDiff>(find.byType(FlintGitDiff)).path, _path);
    expect(find.byType(FlintGitPanel), findsNothing);
    return;
  }
  await _tap(tester, find.byKey(const ValueKey('inspector-toggle')));
  await _tap(tester, find.byKey(const ValueKey('inspector-panel-picker')));
  await _tap(tester, find.text('Git · 分支与远端推送'));
  expect(find.byType(FlintGitDiff), findsOneWidget);
  expect(
    tester.getSize(find.byType(FlintGitPanel)).width,
    closeTo(width, 0.01),
  );
}
