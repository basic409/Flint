import 'package:flint/ui/mcp_templates.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

Widget _host(
  ValueChanged<FlintMcpTemplate> onSelect, {
  Brightness brightness = Brightness.light,
  double width = 640,
}) => MaterialApp(
  theme: buildFlintTheme(brightness),
  home: Scaffold(
    body: SizedBox(
      width: width,
      child: SingleChildScrollView(
        child: FlintMcpTemplatePicker(onSelect: onSelect),
      ),
    ),
  ),
);

void main() {
  test('all seven categories have immutable, named drafts', () {
    final ids = <String>{};
    final categories = <String>{};
    for (final t in kFlintMcpTemplates) {
      expect(t.id, matches(RegExp(r'^[a-z][a-z0-9-]{0,19}$')));
      expect(ids.add(t.id), isTrue, reason: t.id);
      categories.add(t.category);
      for (final field in [
        t.category,
        t.title,
        t.summary,
        t.prerequisites,
        t.safetyNote,
      ]) {
        expect(field.trim(), isNotEmpty, reason: t.id);
      }
      expect(() => t.args.add('extra'), throwsUnsupportedError);
    }
    expect(
      categories,
      unorderedEquals([
        '办公文档',
        '数据分析',
        '科研仿真',
        '多媒体',
        'Git 仓库',
        'SQLite',
        '前端调试',
      ]),
    );
    expect(() => kFlintMcpTemplates.clear(), throwsUnsupportedError);
    expect(
      kFlintMcpTemplates
          .singleWhere((t) => t.id == 'media-batch')
          .suggestedReadOnly,
      isFalse,
    );
  });

  test(
    'stdio arguments round-trip through the form and SSE is loopback only',
    () {
      expect(kFlintMcpTemplates.any((t) => t.useSse), isTrue);
      expect(kFlintMcpTemplates.any((t) => !t.useSse), isTrue);
      for (final t in kFlintMcpTemplates) {
        if (t.useSse) {
          expect(t.program, isEmpty);
          expect(t.args, isEmpty);
          final port = Uri.parse(t.endpoint).port;
          expect(port, inInclusiveRange(1, 65535));
          expect(t.endpoint, 'http://127.0.0.1:$port/sse');
        } else {
          expect(t.endpoint, isEmpty);
          expect(t.program, matches(RegExp(r'^<MCP>/[a-z-]+\.exe$')));
          expect(t.args, everyElement(matches(RegExp(r'^[a-zA-Z0-9_.-]+$'))));
          if (t.args.isNotEmpty) {
            expect(t.args.join(' ').split(RegExp(r'\s+')), t.args);
          }
        }
      }
    },
  );

  testWidgets('opening, filtering and rebuilding never submit a draft', (
    tester,
  ) async {
    final selections = <FlintMcpTemplate>[];
    await tester.pumpWidget(_host(selections.add));
    expect(find.text(kFlintMcpTemplates.first.title), findsOneWidget);
    for (final t in kFlintMcpTemplates.reversed) {
      await tester.tap(find.text(t.category));
      await tester.pumpAndSettle();
      for (final other in kFlintMcpTemplates) {
        expect(
          find.text(other.title),
          other.category == t.category ? findsOneWidget : findsNothing,
        );
      }
    }
    await tester.pumpWidget(_host(selections.add, width: 320));
    await tester.pumpAndSettle();
    expect(selections, isEmpty);
  });

  testWidgets(
    'only the fill action returns the exact previewed template once',
    (tester) async {
      final selections = <FlintMcpTemplate>[];
      await tester.pumpWidget(_host(selections.add));
      for (final t in kFlintMcpTemplates) {
        await tester.tap(find.text(t.category));
        await tester.pumpAndSettle();
        expect(find.text(t.title), findsOneWidget);
        expect(find.text(t.summary), findsOneWidget);
        expect(find.text(t.prerequisites), findsOneWidget);
        expect(find.text(t.safetyNote), findsOneWidget);
        expect(find.textContaining(t.id), findsOneWidget);
        expect(find.textContaining(t.useSse ? 'SSE' : 'stdio'), findsWidgets);
        expect(
          find.textContaining(t.useSse ? t.endpoint : t.program),
          findsOneWidget,
        );
        if (t.args.isNotEmpty) {
          expect(find.textContaining(t.args.join(' ')), findsOneWidget);
        }
        expect(
          find.textContaining(t.suggestedReadOnly ? '建议只读' : '不声明只读'),
          findsOneWidget,
        );
        await tester.tap(find.text(t.title));
        await tester.pumpAndSettle();
        expect(selections, isEmpty);
        await tester.tap(find.text('填充到表单'));
        await tester.pumpAndSettle();
        expect(selections, [same(t)]);
        selections.clear();
      }
    },
  );

  for (final brightness in Brightness.values) {
    testWidgets(
      'flat, plain-language previews at narrow width in $brightness',
      (tester) async {
        await tester.pumpWidget(
          _host(
            (_) => fail('Preview must not select or register a server'),
            brightness: brightness,
            width: 320,
          ),
        );
        final picker = find.byType(FlintMcpTemplatePicker);
        for (final t in kFlintMcpTemplates) {
          await tester.tap(find.text(t.category));
          await tester.pumpAndSettle();
          expect(find.textContaining('填充只会生成草稿，不会启动或连接服务'), findsOneWidget);
          expect(
            find.textContaining(
              RegExp(r'L[1-3]|4\s*KiB', caseSensitive: false),
              findRichText: true,
            ),
            findsNothing,
          );
          final boxes = find.descendant(
            of: picker,
            matching: find.byType(DecoratedBox),
          );
          expect(boxes, findsWidgets);
          for (final box in tester.widgetList<DecoratedBox>(boxes)) {
            final decoration = box.decoration;
            if (decoration is BoxDecoration) {
              expect(decoration.boxShadow, isNull);
              expect(decoration.gradient, isNull);
            } else if (decoration is ShapeDecoration) {
              expect(decoration.shadows, isNull);
              expect(decoration.gradient, isNull);
            }
          }
          final surfaces = find.descendant(
            of: picker,
            matching: find.byType(Material),
          );
          for (final surface in tester.widgetList<Material>(surfaces)) {
            expect(surface.elevation, 0);
          }
        }
      },
    );
  }
}
