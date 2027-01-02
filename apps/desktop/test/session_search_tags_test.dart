import 'dart:async';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/search_palette.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

SessionSearchHit _hit(String id, {String title = '中文会话', String tag = '项目'}) =>
    SessionSearchHit(
      sessionId: id,
      title: title,
      snippet: '正文 \u0002关键词\u0003',
      turnNo: 1,
      matchOffset: 3,
      updatedAt: WireU64('42'),
      workspaceId: 7,
      tags: [tag],
      pinned: false,
      archived: false,
    );

Future<void> _mount(
  WidgetTester tester, {
  Future<List<SessionSearchHit>> Function(String, int?, String?, bool)?
  onSearch,
  List<String> tags = const ['项目', '调试'],
  ValueChanged<SessionSearchHit>? onSelect,
  VoidCallback? onClose,
  Workspace? workspace,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(Brightness.light),
      home: Scaffold(
        body: FlintSearchPalette(
          activeWorkspace: workspace,
          commands: const [],
          tags: tags,
          onSearch: onSearch ?? (_, _, _, _) async => [_hit('chat-1')],
          onSelectHit: onSelect ?? (_) {},
          onClose: onClose ?? () {},
        ),
      ),
    ),
  );
  await tester.pump();
}

void main() {
  testWidgets('renders the session search input', (tester) async {
    await _mount(tester);
    expect(find.byKey(const ValueKey('search-palette-input')), findsOneWidget);
  });

  testWidgets('debounces a query before searching', (tester) async {
    var calls = 0;
    await _mount(
      tester,
      onSearch: (_, _, _, _) async {
        calls++;
        return [_hit('chat-1')];
      },
    );
    await tester.enterText(
      find.byKey(const ValueKey('search-palette-input')),
      '中',
    );
    await tester.pump(const Duration(milliseconds: 100));
    expect(calls, 0);
    await tester.pump(const Duration(milliseconds: 80));
    await tester.pump();
    expect(calls, 1);
  });

  testWidgets('renders bounded marked snippets', (tester) async {
    await _mount(tester);
    await tester.enterText(
      find.byKey(const ValueKey('search-palette-input')),
      '中',
    );
    await tester.pump(const Duration(milliseconds: 200));
    expect(find.text('中文会话'), findsOneWidget);
    expect(
      find.byWidgetPredicate(
        (widget) =>
            widget is RichText && widget.text.toPlainText().contains('关键词'),
      ),
      findsOneWidget,
    );
  });

  testWidgets('shows tag filters', (tester) async {
    await _mount(tester);
    expect(find.text('项目'), findsOneWidget);
    expect(find.text('调试'), findsOneWidget);
    expect(find.text('全部标签'), findsOneWidget);
  });

  testWidgets('passes the selected tag to the query', (tester) async {
    String? selected;
    await _mount(
      tester,
      onSearch: (_, _, tag, _) async {
        selected = tag;
        return [_hit('chat-1')];
      },
    );
    await tester.tap(find.text('项目'));
    await tester.enterText(
      find.byKey(const ValueKey('search-palette-input')),
      '中',
    );
    await tester.pump(const Duration(milliseconds: 200));
    expect(selected, '项目');
  });

  testWidgets('passes the pinned filter to the query', (tester) async {
    var pinned = false;
    await _mount(
      tester,
      onSearch: (_, _, _, value) async {
        pinned = value;
        return [_hit('chat-1')];
      },
    );
    await tester.tap(find.text('仅收藏'));
    await tester.enterText(
      find.byKey(const ValueKey('search-palette-input')),
      '中',
    );
    await tester.pump(const Duration(milliseconds: 200));
    expect(pinned, true);
  });

  for (final (key, id) in [
    (LogicalKeyboardKey.arrowDown, 'b'),
    (LogicalKeyboardKey.arrowUp, 'c'),
  ]) {
    testWidgets('selects $id after ${key.keyLabel} and Enter', (tester) async {
      SessionSearchHit? selected;
      await _mount(
        tester,
        onSearch: (_, _, _, _) async => [_hit('a'), _hit('b'), _hit('c')],
        onSelect: (hit) => selected = hit,
      );
      await tester.enterText(
        find.byKey(const ValueKey('search-palette-input')),
        '中',
      );
      await tester.pump(const Duration(milliseconds: 200));
      await tester.sendKeyEvent(key);
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(selected?.sessionId, id);
    });
  }

  testWidgets('Enter selects the active result', (tester) async {
    SessionSearchHit? selected;
    await _mount(tester, onSelect: (hit) => selected = hit);
    await tester.enterText(
      find.byKey(const ValueKey('search-palette-input')),
      '中',
    );
    await tester.pump(const Duration(milliseconds: 200));
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(selected?.sessionId, 'chat-1');
  });

  testWidgets('Escape closes the dialog', (tester) async {
    var closed = false;
    await _mount(tester, onClose: () => closed = true);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    expect(closed, true);
  });

  testWidgets(
    'IME composition leaves navigation and submission to the editor',
    (tester) async {
      var calls = 0;
      var closed = false;
      await _mount(
        tester,
        onSearch: (_, _, _, _) async {
          calls++;
          return [_hit('chat-1')];
        },
        onClose: () => closed = true,
        onSelect: (_) => fail('selected during composition'),
      );
      final field = find.byKey(const ValueKey('search-palette-input'));
      await tester.tap(field);
      final controller = tester.widget<TextField>(field).controller!;
      controller.value = const TextEditingValue(
        text: '中',
        selection: TextSelection.collapsed(offset: 1),
        composing: TextRange(start: 0, end: 1),
      );
      await tester.pump(const Duration(milliseconds: 200));
      for (final key in [
        LogicalKeyboardKey.arrowDown,
        LogicalKeyboardKey.arrowUp,
        LogicalKeyboardKey.enter,
        LogicalKeyboardKey.escape,
      ]) {
        await tester.sendKeyEvent(key);
      }
      expect(closed, isFalse);
      expect(calls, 0);
      controller.clearComposing();
      await tester.pump(const Duration(milliseconds: 200));
      expect(calls, 1);
    },
  );

  for (final next in ['', '新']) {
    testWidgets(
      'discards old response immediately when query changes to "$next"',
      (tester) async {
        final pending = Completer<List<SessionSearchHit>>();
        await _mount(tester, onSearch: (_, _, _, _) => pending.future);
        final field = find.byKey(const ValueKey('search-palette-input'));
        await tester.enterText(field, '旧');
        await tester.pump(const Duration(milliseconds: 200));
        await tester.enterText(field, next);
        pending.complete([_hit('old', title: '旧结果')]);
        await tester.pump();
        expect(find.text('旧结果'), findsNothing);
        await tester.pumpWidget(const SizedBox());
      },
    );
  }

  testWidgets('filter changes cancel the timer and invalidate old results', (
    tester,
  ) async {
    final calls = <(int?, String?, bool)>[];
    final first = Completer<List<SessionSearchHit>>();
    await _mount(
      tester,
      workspace: const Workspace(workspaceId: 7, name: '测试', rootPath: 'local'),
      onSearch: (_, ws, tag, pinned) async {
        calls.add((ws, tag, pinned));
        if (calls.length == 1) return first.future;
        return [_hit('new', title: '新结果')];
      },
    );
    await tester.enterText(
      find.byKey(const ValueKey('search-palette-input')),
      '中',
    );
    for (final label in ['全部工作区', '项目', '仅收藏']) {
      await tester.tap(find.text(label));
      await tester.pump();
    }
    first.complete([_hit('old', title: '旧结果')]);
    await tester.pump(const Duration(milliseconds: 250));
    expect(calls, [(7, null, false), (7, '项目', false), (7, '项目', true)]);
    expect(find.text('新结果'), findsOneWidget);
    expect(find.text('旧结果'), findsNothing);
  });

  testWidgets('ignores a stale asynchronous result', (tester) async {
    final first = Completer<List<SessionSearchHit>>();
    final second = Completer<List<SessionSearchHit>>();
    var calls = 0;
    await _mount(
      tester,
      onSearch: (_, _, _, _) {
        calls++;
        return calls == 1 ? first.future : second.future;
      },
    );
    final field = find.byKey(const ValueKey('search-palette-input'));
    await tester.enterText(field, '一');
    await tester.pump(const Duration(milliseconds: 200));
    await tester.enterText(field, '二');
    await tester.pump(const Duration(milliseconds: 200));
    second.complete([_hit('new', title: '新结果')]);
    await tester.pump();
    first.complete([_hit('old', title: '旧结果')]);
    await tester.pump();
    expect(find.text('新结果'), findsOneWidget);
    expect(find.text('旧结果'), findsNothing);
  });

  testWidgets('empty query clears results', (tester) async {
    await _mount(tester);
    final field = find.byKey(const ValueKey('search-palette-input'));
    await tester.enterText(field, '中');
    await tester.pump(const Duration(milliseconds: 200));
    await tester.enterText(field, '');
    await tester.pump();
    expect(find.text('中文会话'), findsNothing);
  });

  testWidgets('supports a narrow surface without overflow', (tester) async {
    await tester.binding.setSurfaceSize(const Size(360, 500));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await _mount(tester);
    await tester.pump(const Duration(milliseconds: 100));
    expect(tester.takeException(), isNull);
  });

  testWidgets('supports a wide surface without overflow', (tester) async {
    await tester.binding.setSurfaceSize(const Size(1440, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await _mount(tester);
    await tester.pump(const Duration(milliseconds: 100));
    expect(tester.takeException(), isNull);
  });

  testWidgets('does not expose raw highlight control characters', (
    tester,
  ) async {
    await _mount(tester);
    await tester.enterText(
      find.byKey(const ValueKey('search-palette-input')),
      '中',
    );
    await tester.pump(const Duration(milliseconds: 200));
    final rich = tester.widget<RichText>(
      find.byWidgetPredicate(
        (widget) =>
            widget is RichText && widget.text.toPlainText().contains('关键词'),
      ),
    );
    expect(rich.text.toPlainText(), '正文 关键词');
    final spans = (rich.text as TextSpan).children!.whereType<TextSpan>();
    expect(
      spans.singleWhere((span) => span.text == '关键词').style?.backgroundColor,
      isNotNull,
    );
  });
}
