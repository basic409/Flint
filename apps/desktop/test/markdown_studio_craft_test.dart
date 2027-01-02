import 'dart:ui' show PointerDeviceKind;

import 'package:flint/ui/markdown.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _table = '''
| 模块 | 阶段 | 需要特别关注的运行参数 | 默认值 | 命令 | 结果 |
| --- | --- | --- | --- | --- | --- |
| 读取 | 准备 | `workspace.session.search.rebuildIncrementalIndex` | 32 | `load()` | 完成 |
| 写入 | 同步 | 合并 | 16 | `save()` | 已保存 |''';

Future<void> _mount(
  WidgetTester tester,
  String text, {
  double width = 520,
  Brightness brightness = Brightness.light,
  ValueChanged<String>? onSelection,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(brightness),
      home: Scaffold(
        body: SingleChildScrollView(
          child: Center(
            child: SizedBox(
              width: width,
              child: SelectionArea(
                onSelectionChanged: (value) =>
                    onSelection?.call(value?.plainText ?? ''),
                child: FlintMarkdown(text: text),
              ),
            ),
          ),
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

Finder get _inMarkdown => find.byType(FlintMarkdown);

void _expectFlat(WidgetTester tester) {
  final children = find.descendant(
    of: _inMarkdown,
    matching: find.byWidgetPredicate(
      (w) => w is DecoratedBox || w is Material || w is MouseRegion,
    ),
  );
  for (final widget in tester.widgetList(children)) {
    if (widget is DecoratedBox && widget.decoration is BoxDecoration) {
      expect(
        (widget.decoration as BoxDecoration).boxShadow,
        anyOf(isNull, isEmpty),
      );
    }
    if (widget is Material) expect(widget.elevation, 0);
    if (widget is MouseRegion) {
      expect(widget.cursor, isNot(SystemMouseCursors.forbidden));
    }
  }
}

void _expectNeutral(Color color) {
  expect(color.r, color.g);
  expect(color.g, color.b);
}

void _mockClipboard(WidgetTester tester, ValueChanged<String> onCopy) {
  final messenger = tester.binding.defaultBinaryMessenger;
  messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
    if (call.method == 'Clipboard.setData') {
      onCopy((call.arguments as Map)['text'] as String);
    }
    return null;
  });
  addTearDown(
    () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
  );
}

void main() {
  for (final width in [520.0, 720.0]) {
    testWidgets('six columns scroll without squeezing cells at $width', (
      tester,
    ) async {
      await _mount(tester, _table, width: width);
      final table = find.byType(Table);
      expect(tester.getSize(table).width, greaterThan(width));
      expect(tester.getSize(find.text('模块')).width, greaterThanOrEqualTo(90));
      final identifier = find.textContaining('rebuildIncrementalIndex');
      expect(tester.getSize(identifier).width, inInclusiveRange(160, 310));
      final frames = find.ancestor(
        of: table,
        matching: find.byType(DecoratedBox),
      );
      final frame =
          tester.widget<DecoratedBox>(frames.first).decoration as BoxDecoration;
      expect(frame.borderRadius, BorderRadius.circular(10));
      expect(frame.border!.top.width, 1);
      _expectNeutral(frame.border!.top.color);
      final position = Scrollable.of(tester.element(table)).position;
      expect(position.axis, Axis.horizontal);
      expect(position.maxScrollExtent, greaterThan(0));
      await tester.dragFrom(
        tester.getCenter(find.text('阶段')),
        const Offset(-220, 0),
      );
      await tester.pumpAndSettle();
      expect(position.pixels, greaterThan(0));
      await tester.ensureVisible(find.text('已保存'));
      expect(find.text('已保存').hitTestable(), findsOneWidget);
      _expectFlat(tester);
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('dragging the scrollbar with a mouse reveals later columns', (
    tester,
  ) async {
    await _mount(tester, _table);
    final table = find.byType(Table);
    final bar = find.descendant(
      of: _inMarkdown,
      matching: find.byType(RawScrollbar),
    );
    final thumb = tester.widget<RawScrollbar>(bar);
    final start =
        tester.getBottomLeft(bar) +
        Offset(40, -thumb.crossAxisMargin - thumb.thickness! / 2);
    final before = tester.getTopLeft(table);
    await tester.dragFrom(
      start,
      const Offset(120, 0),
      kind: PointerDeviceKind.mouse,
    );
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(table).dx, lessThan(before.dx));
    expect(tester.getTopLeft(table).dy, before.dy);
    expect(tester.takeException(), isNull);
  });

  testWidgets('literal pipes do not shift code or adjacent table cells', (
    tester,
  ) async {
    await _mount(tester, r'''| 选项 | 类型 | 状态 |
| --- | --- | --- |
| 本地 \| 远程 | `Future<String | null>` | 可用 |''');
    expect(find.text('本地 | 远程'), findsOneWidget);
    expect(find.textContaining('Future<String | null>'), findsOneWidget);
    expect(find.text('可用'), findsOneWidget);
    expect(
      tester.getTopLeft(find.text('可用')).dx,
      tester.getTopLeft(find.text('状态')).dx,
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('a mouse selection spans neighboring cells', (tester) async {
    var selection = '';
    await _mount(tester, _table, onSelection: (value) => selection = value);
    final start = tester.getRect(find.text('读取')).centerLeft;
    final end = tester.getRect(find.text('准备')).centerRight;
    final mouse = await tester.startGesture(
      start,
      kind: PointerDeviceKind.mouse,
    );
    await mouse.moveTo(end);
    await tester.pump();
    await mouse.up();
    await tester.pump();
    expect(selection, contains('读取'));
    expect(selection, contains('准备'));
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'short tables fill the column and preserve nested inline styles',
    (tester) async {
      await _mount(
        tester,
        '| 模块 | 详情 |\n| - | - |\n| 读取 | **调用 `read()` 完成** |',
      );
      final table = find.byType(Table);
      expect(Scrollable.of(tester.element(table)).position.maxScrollExtent, 0);
      final text = tester.widget<Text>(find.textContaining('read()'));
      final bold = (text.textSpan! as TextSpan).children!.single as TextSpan;
      expect(bold.style!.fontWeight, FontWeight.w600);
      expect(bold.toPlainText(), '调用 \u202Fread()\u202F 完成');
      final code = bold.children![1] as TextSpan;
      expect(code.style!.fontFamily, FlintText.mono);
      expect(code.style!.fontFamilyFallback, FlintText.monoFallback);
      expect(code.style!.backgroundColor!.a, lessThan(.5));
    },
  );

  for (final brightness in Brightness.values) {
    testWidgets(
      'neutral code and fixed gutter stay clear of the thumb in $brightness',
      (tester) async {
        final code = 'final label = "${'x' * 100}";\n// 中文\nreturn label;';
        await _mount(tester, '```dart\n$code\n```', brightness: brightness);
        final body = find.text(code);
        final numbers = find.text('1\n2\n3');
        final gutter = tester.getRect(numbers);
        expect(gutter.top, tester.getTopLeft(body).dy);
        expect(gutter.height, tester.getSize(body).height);
        _expectNeutral(tester.widget<Text>(numbers).style!.color!);
        final syntax = tester.widget<Text>(body).textSpan! as TextSpan;
        _expectNeutral(syntax.style!.color!);
        for (final token in syntax.children!.whereType<TextSpan>()) {
          if (token.style?.color case final color?) _expectNeutral(color);
        }
        final bar = find.descendant(
          of: _inMarkdown,
          matching: find.byType(RawScrollbar),
        );
        final thumb = tester.widget<RawScrollbar>(bar);
        expect(
          tester.getBottomLeft(bar).dy - tester.getBottomLeft(body).dy,
          greaterThan(thumb.thickness! + thumb.crossAxisMargin),
        );
        await tester.dragFrom(tester.getCenter(bar), const Offset(-180, 0));
        await tester.pumpAndSettle();
        expect(tester.getRect(numbers), gutter);
        expect(
          Scrollable.of(tester.element(body)).position.pixels,
          greaterThan(0),
        );
        _expectFlat(tester);
        expect(tester.takeException(), isNull);
      },
    );
  }

  testWidgets('hover stays flat and copy crossfades for 160 ms then resets', (
    tester,
  ) async {
    final copies = <String>[];
    _mockClipboard(tester, copies.add);
    const code = 'final count = 3;\nprint(count);';
    await _mount(tester, '$_table\n\n```dart\n$code\n```');
    expect(find.text('dart'), findsOneWidget);
    expect(find.text('2 行'), findsOneWidget);
    final copy = find.text('复制');
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer();
    addTearDown(mouse.removePointer);
    await mouse.moveTo(tester.getCenter(find.text('读取')));
    await tester.pumpAndSettle();
    _expectFlat(tester);
    final center = tester.getCenter(copy);
    await mouse.moveTo(center);
    await tester.pumpAndSettle();
    _expectFlat(tester);
    await mouse.down(center);
    await mouse.up();
    await tester.pump(); // Complete the platform clipboard call.
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 80));
    final copied = find.text('已复制');
    expect(copy, findsOneWidget);
    expect(copied, findsOneWidget);
    final fade = find
        .ancestor(of: copied, matching: find.byType(FadeTransition))
        .first;
    expect(tester.widget<FadeTransition>(fade).opacity.value, closeTo(.5, .01));
    _expectFlat(tester);
    await tester.pump(const Duration(milliseconds: 80));
    expect(tester.widget<FadeTransition>(fade).opacity.value, closeTo(1, .001));
    await tester.pumpAndSettle();
    expect(copy, findsNothing);
    expect(
      tester.widget<FlintIcon>(find.byType(FlintIcon)).glyph,
      FlintGlyph.check,
    );
    expect(copies, [code]);
    await tester.pump(const Duration(milliseconds: 600));
    await tester.tap(copied);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 700));
    expect(copied, findsOneWidget);
    expect(copies, [code, code]);
    await tester.pump(const Duration(milliseconds: 500));
    await tester.pumpAndSettle();
    expect(copy, findsOneWidget);
    expect(copied, findsNothing);
    _expectFlat(tester);
    expect(tester.takeException(), isNull);
  });

  testWidgets('long table and fence survive incremental parser boundaries', (
    tester,
  ) async {
    final rows = '| 读取 | 准备 | ${'a' * 160} | 32 | load | 完成 |\n' * 14;
    await _mount(tester, '$_table\n$rows| 末行 | 同步 | 完成 | 16 | save | 已保存 |');
    expect(
      find.descendant(of: find.byType(Table), matching: find.text('末行')),
      findsOneWidget,
    );
    final code = 'final data = "${'b' * 2050}";\nreturn data;';
    await _mount(tester, '```dart\n$code\n```');
    expect(find.text('2 行'), findsOneWidget);
    expect(find.text('复制'), findsOneWidget);
    expect(find.text(code), findsOneWidget);
    expect(tester.takeException(), isNull);
  });
}
