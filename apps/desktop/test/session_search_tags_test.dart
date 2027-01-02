import 'dart:async';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/search_palette.dart';
import 'package:flint/ui/session_tags.dart';
import 'package:flint/ui/sidebar.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

SessionSearchHit _hit(
  String id, {
  String title = '中文会话',
  String tag = '项目',
  bool archived = false,
}) => SessionSearchHit(
  sessionId: id,
  title: title,
  snippet: '正文 \u0002关键词\u0003',
  turnNo: 1,
  matchOffset: 3,
  updatedAt: WireU64('42'),
  workspaceId: 7,
  tags: [tag],
  pinned: false,
  archived: archived,
);

Future<void> _mount(
  WidgetTester tester, {
  Brightness brightness = Brightness.light,
  Future<List<SessionSearchHit>?> Function(String, int?, String?, bool)?
  onSearch,
  List<String> tags = const ['项目', '调试'],
  ValueChanged<SessionSearchHit>? onSelect,
  VoidCallback? onClose,
  Workspace? workspace,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(brightness),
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

Future<void> _chooseTag(WidgetTester tester, String tag) async {
  await tester.tap(find.byType(FlintSessionTagFilter));
  await tester.pumpAndSettle();
  await tester.tap(find.text(tag));
  await tester.pumpAndSettle();
}

void main() {
  final input = find.byKey(const ValueKey('search-palette-input'));
  const debounce = Duration(milliseconds: 180);
  final rejected = find.textContaining('无法搜索历史记录');

  for (final brightness in Brightness.values) {
    testWidgets('search and tag overlays use the $brightness palette', (
      tester,
    ) async {
      final p = brightness == Brightness.dark
          ? FlintPalette.dark
          : FlintPalette.light;
      await _mount(
        tester,
        brightness: brightness,
        onSearch: (_, _, _, _) async =>
            throw const BackendErrorRejected(reason: '无效搜索词'),
      );
      final surfaces = tester.widgetList<Material>(
        find.ancestor(of: input, matching: find.byType(Material)),
      );
      expect(
        surfaces.any(
          (m) => m.color == p.popover && m.shape == p.popoverShape(16),
        ),
        isTrue,
      );
      expect(find.byType(FlintSessionTagFilter), findsOneWidget);
      await tester.enterText(input, '拒绝');
      await tester.pump(debounce);
      expect(tester.widget<Text>(rejected).style?.color, p.fg);

      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(brightness),
          home: const Scaffold(body: FlintSessionTagsDialog(initial: ['项目'])),
        ),
      );
      await tester.pumpAndSettle();
      final editor = tester.widget<AlertDialog>(find.byType(AlertDialog));
      expect(editor.backgroundColor, p.popover);
      expect(editor.shape, p.popoverShape(16));
      expect(editor.elevation, 0);
      expect(tester.widget<Text>(find.text('项目')).style?.color, p.fg);
    });
  }

  testWidgets(
    'keyboard focus, selection semantics and archived state follow navigation',
    (tester) async {
      SessionSearchHit? selected;
      await _mount(
        tester,
        onSelect: (hit) => selected = hit,
        onSearch: (_, _, _, _) async => [
          _hit('a', title: '当前会话'),
          _hit('b', title: '旧会话', archived: true),
        ],
      );
      await tester.enterText(input, '中文');
      await tester.pump(debounce);
      expect(find.text('已归档'), findsOneWidget);
      final ring = find.ancestor(
        of: input,
        matching: find.byWidgetPredicate(
          (w) =>
              w is DecoratedBox &&
              w.position == DecorationPosition.foreground &&
              w.decoration is BoxDecoration &&
              (w.decoration as BoxDecoration).border != null,
        ),
      );
      expect(ring, findsNothing);
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
      await tester.pump();
      expect(ring, findsOneWidget);
      expect(
        find.ancestor(
          of: find.text('旧会话'),
          matching: find.byWidgetPredicate(
            (w) =>
                w is Semantics &&
                w.properties.selected == true &&
                w.properties.button == true,
          ),
        ),
        findsOneWidget,
      );
      await tester.sendKeyEvent(LogicalKeyboardKey.numpadEnter);
      expect(selected?.sessionId, 'b');
    },
  );

  testWidgets('Tab stays inside search and Escape works from a filter', (
    tester,
  ) async {
    var closed = false;
    await _mount(tester, onClose: () => closed = true);
    final focus = tester.widget<TextField>(input).focusNode!;
    expect(focus.hasPrimaryFocus, isTrue);
    // Input, close, favorites, and a single tag menu regardless of tag count.
    for (var i = 0; i < 4; i++) {
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      expect(focus.hasPrimaryFocus, i == 3);
    }
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    expect(focus.hasPrimaryFocus, isFalse);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    expect(closed, isTrue);
  });

  testWidgets(
    'Latin composition cancels a pending request and discards its late rejection',
    (tester) async {
      final old = Completer<List<SessionSearchHit>>();
      final queries = <String>[];
      await _mount(
        tester,
        onSearch: (q, _, _, _) async {
          queries.add(q);
          if (queries.length == 1) return old.future;
          return [_hit('new', title: '最新')];
        },
      );
      await tester.enterText(input, 'old');
      await tester.pump(debounce);
      final controller = tester.widget<TextField>(input).controller!;
      controller.value = const TextEditingValue(
        text: 'zhong',
        composing: TextRange(start: 0, end: 5),
        selection: TextSelection.collapsed(offset: 5),
      );
      await tester.pump(debounce);
      expect(queries, ['old']);
      await tester.enterText(input, '中');
      await tester.pump(debounce);
      old.completeError(const BackendErrorRejected(reason: '过时错误'));
      await tester.pump();
      expect(find.text('过时错误'), findsNothing);
      expect(find.text('最新'), findsOneWidget);
      expect(queries, ['old', '中']);
    },
  );

  testWidgets(
    'a removed tag invalidates its pending request; a case-only change retains selection',
    (tester) async {
      final first = Completer<List<SessionSearchHit>>();
      final scopes = <String?>[];
      Future<List<SessionSearchHit>> search(
        String q,
        int? workspace,
        String? tag,
        bool pinned,
      ) async {
        scopes.add(tag);
        if (tag != null) return first.future;
        return [_hit('new', title: '全部匹配')];
      }

      await _mount(tester, tags: ['Dev'], onSearch: search);
      await _chooseTag(tester, 'Dev');
      await tester.enterText(input, '中文');
      await tester.pump(debounce);
      await _mount(tester, tags: ['dev'], onSearch: search);
      await tester.pump(debounce);
      expect(scopes, ['Dev']);
      await _mount(tester, tags: [], onSearch: search);
      await tester.pump(debounce);
      first.completeError(StateError('stale'));
      await tester.pump();
      expect(scopes, ['Dev', null]);
      expect(find.text('全部匹配'), findsOneWidget);
      expect(find.textContaining('搜索失败'), findsNothing);
    },
  );

  testWidgets(
    'current rejection clears on edit; disposed searches cannot update state',
    (tester) async {
      final pending = Completer<List<SessionSearchHit>>();
      await _mount(
        tester,
        onSearch: (q, _, _, _) async {
          if (q == '拒绝') throw const BackendErrorRejected(reason: '无效搜索词');
          return pending.future;
        },
      );
      await tester.enterText(input, '拒绝');
      await tester.pump(debounce);
      expect(rejected, findsOneWidget);
      expect(find.text('无效搜索词'), findsNothing);
      await tester.enterText(input, '有效');
      await tester.pump(debounce);
      expect(rejected, findsNothing);
      await tester.pumpWidget(const SizedBox());
      pending.complete([_hit('late')]);
      await tester.pump();
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'tag editor preserves case, checks input before folding and counts Unicode scalars',
    (tester) async {
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: const Scaffold(
            body: FlintSessionTagsDialog(
              initial: ['Café A', 'a', 'b', 'c', 'd', 'e', 'f'],
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final field = tester.widget<TextField>(find.byType(TextField));
      final controller = field.controller!;
      controller.value = const TextEditingValue(
        text: 'pin',
        composing: TextRange(start: 0, end: 3),
        selection: TextSelection.collapsed(offset: 3),
      );
      field.onSubmitted!('pin');
      await tester.pump();
      expect(controller.text, 'pin');
      Future<void> add(String text) async {
        await tester.enterText(find.byType(TextField), text);
        await tester.testTextInput.receiveAction(TextInputAction.done);
        await tester.pumpAndSettle();
      }

      await add('  CAFÉ　 a ');
      expect(find.text('7/8 个标签'), findsOneWidget);
      expect(find.text('Café A'), findsOneWidget);
      await add('bad\u200btag');
      expect(find.textContaining('不可见格式字符'), findsOneWidget);
      final limit = List.filled(24, '🙂').join();
      await add('$limit🙂');
      expect(find.textContaining('最多 8 个标签'), findsOneWidget);
      await add(limit);
      expect(find.text('8/8 个标签'), findsOneWidget);
      await add('ninth');
      expect(find.textContaining('最多 8 个标签'), findsOneWidget);
      expect(
        tester
            .widgetList<InputChip>(find.byType(InputChip))
            .every((chip) => chip.side == BorderSide.none),
        isTrue,
      );
    },
  );

  testWidgets(
    'sidebar navigation and archives use the same tag and committed IME filter',
    (tester) async {
      final search = TextEditingController();
      final focus = FocusNode();
      addTearDown(search.dispose);
      addTearDown(focus.dispose);
      ChatSession? selected;
      ChatSession session(
        String id,
        String label,
        String tag, {
        bool archived = false,
      }) => ChatSession(
        sessionId: id,
        label: label,
        tags: [tag],
        after: WireU64('0'),
        archived: archived,
      );
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.dark),
          home: Scaffold(
            body: SizedBox(
              width: 250,
              child: FlintSidebar(
                workspaces: const [],
                sessions: [
                  session('a', '当前会话', 'dev'),
                  session('b', '其他会话', 'other'),
                ],
                archivedSessions: [
                  session('c', '历史会话', 'DEV', archived: true),
                  session('d', '其他历史', 'other', archived: true),
                ],
                archivedExpanded: true,
                onToggleArchived: () {},
                selectedTag: 'Dev',
                availableTags: const ['Dev', 'other'],
                selectedSessionId: 'a',
                pendingSessionIds: const {},
                searchController: search,
                searchFocus: focus,
                hasMoreSessions: false,
                loadingMore: false,
                dark: true,
                onNewSession: () {},
                onSelectSession: (s) => selected = s,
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
      expect(find.text('当前会话'), findsOneWidget);
      expect(find.text('历史会话'), findsOneWidget);
      expect(find.textContaining('其他'), findsNothing);
      expect(
        find.ancestor(
          of: find.text('Dev'),
          matching: find.byType(FlintFocusRing),
        ),
        findsWidgets,
      );
      search.value = const TextEditingValue(
        text: '历史',
        composing: TextRange(start: 0, end: 2),
        selection: TextSelection.collapsed(offset: 2),
      );
      await tester.pump();
      expect(find.text('当前会话'), findsOneWidget);
      final sidebar = tester.state<FlintSidebarState>(
        find.byType(FlintSidebar),
      );
      expect(sidebar.selectAdjacent(forward: true), isTrue);
      expect(selected?.sessionId, 'c');
      search.clearComposing();
      await tester.pumpAndSettle();
      expect(find.text('当前会话'), findsNothing);
      expect(find.text('历史会话'), findsOneWidget);
      expect(find.text('其他历史'), findsNothing);
    },
  );

  testWidgets('index preparation retries only the current committed query', (
    tester,
  ) async {
    final calls = <String>[];
    await _mount(
      tester,
      onSearch: (query, _, _, _) async {
        calls.add(query);
        return calls.length < 3 ? null : [_hit('ready')];
      },
    );
    await tester.enterText(input, '旧');
    await tester.pump(debounce);
    expect(find.text('正在准备历史索引…'), findsOneWidget);
    await tester.enterText(input, '新');
    await tester.pump(debounce);
    await tester.pump(const Duration(milliseconds: 250));
    expect(calls, ['旧', '新', '新']);
    expect(find.text('中文会话'), findsOneWidget);
    expect(find.text('正在准备历史索引…'), findsNothing);
  });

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

  testWidgets('keeps tag filters in one menu and returns focus to search', (
    tester,
  ) async {
    await _mount(tester);
    expect(find.text('项目'), findsNothing);
    expect(find.text('调试'), findsNothing);
    expect(find.text('全部标签'), findsOneWidget);
    await _chooseTag(tester, '调试');
    expect(find.text('调试'), findsOneWidget);
    expect(tester.widget<TextField>(input).focusNode!.hasPrimaryFocus, isTrue);
    await _chooseTag(tester, '全部标签');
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
    await _chooseTag(tester, '项目');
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
    await tester.tap(find.text('全部工作区'));
    await tester.pump();
    await _chooseTag(tester, '项目');
    await tester.tap(find.text('仅收藏'));
    await tester.pump();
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
