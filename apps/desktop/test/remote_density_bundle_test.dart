import 'dart:async';
import 'dart:io';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/remote_profiles.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/display_prefs.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/remote_daemon_panel.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/shortcuts_overlay.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'visual_matchers.dart';
import 'loopback_test_server.dart';
import 'settings_navigation.dart';

const _catalog = DesktopReplySessions(
  sessions: [],
  settings: DesktopSettings(
    providers: [],
    models: [],
    routing: RoleRouting(),
    leftWidth: 268,
    rightWidth: 380,
  ),
);
const _preedit = TextEditingValue(
  text: 'midu',
  selection: TextSelection.collapsed(offset: 4),
  composing: TextRange(start: 0, end: 4),
);
const _templates = DesktopReplyPromptTemplates(
  templates: [PromptTemplate(name: 'demo', content: '测试')],
);
const _tags = DesktopReplySessionTags(tags: []);

bool _templatesReceived(WidgetTester tester) => tester
    .widget<FlintComposer>(find.byType(FlintComposer))
    .promptTemplates
    .isNotEmpty;

final _retry = find.text('立即重连');
final _toolbar = find.byKey(const ValueKey('workspace-top-bar'));
final _input = find.byKey(const ValueKey('search-palette-input'));
final _inspector = find.byKey(const ValueKey('inspector-toggle'));
final _composer = find.descendant(
  of: find.byType(FlintComposer),
  matching: find.byType(TextField),
);

DaemonEndpointProfile _profile(int port, {String name = '开发机'}) =>
    DaemonEndpointProfile(
      id: 'dev',
      name: name,
      kind: DaemonEndpointKind.loopbackTcp,
      host: '127.0.0.1',
      port: port,
    );

Future<DesktopReply> _reply(DesktopCommand command) async => switch (command) {
  DesktopCommandSessions() => _catalog,
  DesktopCommandListSessionTags() => _tags,
  DesktopCommandSearchSessions() => const DesktopReplySessionSearchResults(
    results: [],
  ),
  _ => const DesktopReplyPromptTemplates(templates: []),
};

Future<DaemonProfileStore> _mount(
  WidgetTester tester, {
  Brightness brightness = Brightness.light,
  File? file,
  bool local = false,
  int port = 1234,
  String name = '开发机',
  Future<DesktopReply> Function(DesktopCommand)? command = _reply,
}) async {
  final store = DaemonProfileStore.memory(
    probe: (_) async =>
        const DaemonHealth(DaemonHealthState.reachable, latencyMs: 9999),
  );
  addTearDown(store.dispose);
  await store.upsert(_profile(port, name: name));
  if (!local) await store.setActive('dev');
  await tester.binding.setSurfaceSize(const Size(960, 680));
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(brightness),
      home: FlintShell(
        dark: brightness == Brightness.dark,
        onToggleTheme: () {},
        profiles: store,
        displayFile: file,
        command: command,
      ),
    ),
  );
  await tester.pump();
  await tester.pump();
  return store;
}

DisplayPrefs _prefs(WidgetTester tester) =>
    tester.widget<FlintDisplay>(find.byType(FlintDisplay).first).notifier!;

Future<void> _tap(WidgetTester tester, Finder target) async {
  await tester.tap(target);
  await tester.pump();
}

Future<void> _ctrl(
  WidgetTester tester,
  LogicalKeyboardKey key, {
  bool shift = false,
}) async {
  await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  if (shift) await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
  await tester.sendKeyEvent(key);
  if (shift) await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await tester.pump();
  await tester.pump();
}

Future<void> _ctrlK(WidgetTester tester) =>
    _ctrl(tester, LogicalKeyboardKey.keyK);

Future<void> _run(WidgetTester tester, String query) async {
  await _ctrlK(tester);
  await tester.enterText(_input, query);
  await tester.pump();
  await tester.sendKeyEvent(LogicalKeyboardKey.enter);
  await tester.pump();
  expect(_input, findsNothing);
}

// Allow real socket/file completion while keeping retry deadlines on fake time.
Future<void> _until(WidgetTester tester, bool Function() ready) async {
  for (var i = 0; i < 200; i++) {
    await tester.pump();
    if (ready()) return;
    await tester.runAsync(
      () => Future<void>.delayed(const Duration(milliseconds: 10)),
    );
  }
  fail('Timed out waiting for local I/O');
}

void _expectFlat(WidgetTester tester, Finder root) {
  final widgets = tester.widgetList<Widget>(
    find.descendant(of: root, matching: find.byWidgetPredicate((_) => true)),
  );
  expect(widgets.whereType<Material>(), isNotEmpty);
  for (final widget in widgets) {
    if (widget is Material) {
      expect(widget.elevation, 0);
    } else if (widget is MouseRegion) {
      expect(widget.cursor, isDesktopCursor);
    } else if (widget is DecoratedBox) {
      final decoration = widget.decoration;
      if (decoration is BoxDecoration) {
        if (decoration.border case final Border border) {
          expect(border, FlintPalette.of(tester.element(root)).hairline);
        }
        expect(decoration.boxShadow, anyOf(isNull, isEmpty));
        expect(decoration.gradient, isNull);
      } else if (decoration is ShapeDecoration) {
        expect(decoration.shadows, anyOf(isNull, isEmpty));
        expect(decoration.gradient, isNull);
      }
    }
  }
}

void main() {
  testWidgets('本机与远端共用同一顶栏，缩放不增加控件、不挤占标题', (tester) async {
    final store = await _mount(tester, local: true);
    final rect = tester.getRect(_toolbar);
    expect(rect.height, 44);
    final buttons = find.descendant(
      of: _toolbar,
      matching: find.byType(FlintButton),
    );
    final initial = tester
        .widgetList<FlintButton>(buttons)
        .map((b) => b.icon)
        .toList();
    expect(initial, [
      FlintGlyph.sidebarLeft,
      FlintGlyph.search,
      FlintGlyph.keyboard,
      FlintGlyph.sidebarRight,
    ]);
    await store.setActive('dev');
    await tester.pumpAndSettle();
    await _ctrl(tester, LogicalKeyboardKey.equal);
    expect(_prefs(tester).size, ReadingSize.large);
    expect(tester.getRect(_toolbar), rect);
    expect(tester.widgetList<FlintButton>(buttons).map((b) => b.icon), initial);
    expect(find.text('Aa'), findsNothing);
    expect(find.textContaining('开发机'), findsNothing);
    expect(find.textContaining('未检测'), findsNothing);
    expect(find.textContaining('已连接'), findsNothing);
  });

  testWidgets('本机断线显示重连入口，手动恢复后再次静默', (tester) async {
    var attempts = 0;
    await _mount(
      tester,
      local: true,
      command: (command) async {
        if (command is DesktopCommandSessions && ++attempts == 1) {
          throw const PipeDisconnected();
        }
        return _reply(command);
      },
    );
    expect(_retry, findsNothing);
    await openSettingsSection(tester, '远端连接');
    await _tap(tester, _retry);
    await tester.pump(const Duration(seconds: 1));
    expect(_retry, findsNothing);
    expect(find.text('已连接'), findsOneWidget);
    expect(attempts, 2);
  });

  testWidgets('TCP 请求耗时与独立可达性检测分开显示，断开时清除旧值', (tester) async {
    final server = (await tester.runAsync(
      () => LoopbackTestServer.bind((peer, request) {
        if (request['type'] == 'Sessions') peer.add(testFrame(_catalog));
        if (request['type'] == 'ListSessionTags') peer.add(testFrame(_tags));
      }),
    ))!;
    addTearDown(server.close);
    final store = await _mount(tester, command: null, port: server.port);
    await _until(tester, () => server.requests.length == 3);
    expect(server.requests.last['type'], 'PromptTemplates');
    await store.probe('dev');
    // Hold a real control request open to distinguish it from the probe.
    await tester.runAsync(
      () => Future<void>.delayed(const Duration(milliseconds: 40)),
    );
    server.peers.single.add(testFrame(_templates));
    await _until(tester, () => _templatesReceived(tester));
    final time = find.textContaining('最近请求往返');
    expect(time, findsNothing);
    expect(find.textContaining('可达 · 9999 ms'), findsNothing);
    await openSettingsSection(tester, '远端连接');
    final text = tester.widget<Text>(time);
    final ms = int.parse(
      RegExp(r'([0-9]+) ms').firstMatch(text.data!)!.group(1)!,
    );
    expect(ms, greaterThanOrEqualTo(35));
    expect(ms, isNot(9999));
    expect(
      text.style?.fontFeatures,
      contains(const FontFeature.tabularFigures()),
    );
    expect(find.textContaining('可达 · 9999 ms'), findsOneWidget);
    server.peers.single.destroy();
    await _until(tester, () => _retry.evaluate().isNotEmpty);
    expect(find.textContaining('可达 · 9999 ms'), findsOneWidget);
    expect(time, findsNothing);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('真实环回 TCP 中断和连续失败按 500/1000/2000 ms 退避，偏好和草稿保持', (tester) async {
    var attempts = 0;
    final server = (await tester.runAsync(
      () => LoopbackTestServer.bind((peer, request) {
        if (request['type'] == 'Sessions') {
          attempts++;
          if (attempts == 2 || attempts == 3) {
            peer.destroy();
          } else {
            peer.add(testFrame(_catalog));
          }
        } else if (request['type'] == 'ListSessionTags') {
          peer.add(testFrame(_tags));
        } else {
          peer.add(testFrame(_templates));
        }
      }),
    ))!;
    addTearDown(server.close);
    await _mount(tester, command: null, port: server.port);
    await _until(tester, () => _templatesReceived(tester));
    await tester.enterText(_composer, '重连时保留的草稿');

    await openSettingsSection(tester, '远端连接');
    final prefs = _prefs(tester);
    server.peers.single.destroy();
    for (final (i, delay) in [500, 1000, 2000].indexed) {
      await _until(
        tester,
        () => find
            .text('正在重连 · 第 ${i + 1} 次 · 间隔 $delay ms')
            .evaluate()
            .isNotEmpty,
      );
      await _ctrl(
        tester,
        [
          LogicalKeyboardKey.minus,
          LogicalKeyboardKey.digit0,
          LogicalKeyboardKey.equal,
        ][i],
      );
      await tester.pump(Duration(milliseconds: delay - 1));
      expect(attempts, i + 1);
      expect(prefs.size, ReadingSize.values[i]);
      await tester.pump(const Duration(milliseconds: 1));
    }
    await _until(
      tester,
      () =>
          find.text('已连接').evaluate().isNotEmpty && server.requests.length == 7,
    );
    expect(server.connections, 4);
    expect(server.requests.map((r) => r['type']), [
      'Sessions',
      'ListSessionTags',
      'PromptTemplates',
      'Sessions',
      'Sessions',
      'Sessions',
      'ListSessionTags',
    ]);
    await _tap(tester, find.text('返回应用'));
    await tester.pumpAndSettle();
    expect(_prefs(tester), same(prefs));
    expect(prefs.size, ReadingSize.large);
    expect(tester.widget<TextField>(_composer).controller!.text, '重连时保留的草稿');
    expect(tester.takeException(), isNull);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('真实远端历史与订阅保持在线，字号更新同时作用于正文、提问和代码', (tester) async {
    final catalog = DesktopReplySessions(
      settings: _catalog.settings,
      sessions: [
        ChatSession(sessionId: 'read', label: '在线阅读', after: WireU64('0')),
      ],
    );
    const page = HistoryPage(
      sessionId: 'read',
      turns: [
        HistoryTurn(
          number: 1,
          userText: '查看代码',
          assistantText: '远端正文\n\n```dart\nfinal n = 42;\n```',
          artifacts: [],
        ),
      ],
    );
    final server = (await tester.runAsync(
      () => LoopbackTestServer.bind((peer, request) {
        if (request.containsKey('cursor')) return;
        final response = switch (request['type']) {
          'Sessions' => catalog,
          'ListSessionTags' => _tags,
          'PromptTemplates' => _templates,
          _ => page,
        };
        peer.add(testFrame(response));
      }),
    ))!;
    addTearDown(server.close);
    await _mount(tester, command: null, port: server.port);
    await _until(tester, () => _templatesReceived(tester));
    await _tap(tester, find.text('在线阅读'));
    await _until(
      tester,
      () => server.requests.any((r) => r.containsKey('cursor')),
    );
    await tester.pumpAndSettle();
    final before = server.requests.length;

    await _ctrl(tester, LogicalKeyboardKey.equal, shift: true);
    await tester.pumpAndSettle();
    expect(tester.widget<Text>(find.text('查看代码')).style!.fontSize, 16.5);
    final body = tester.widget<Text>(find.text('远端正文'));
    final code = tester.widget<Text>(find.textContaining('final n'));
    expect(body.textSpan!.style!.fontSize, 16.5);
    expect(code.textSpan!.style!.fontSize, closeTo(13.5 * 1.1, .001));
    await _ctrl(tester, LogicalKeyboardKey.digit0);
    expect(tester.widget<Text>(find.text('查看代码')).style!.fontSize, 15);
    expect(server.requests, hasLength(before));
    expect(server.connections, 2);
    expect(server.peers, hasLength(2));
    await tester.pumpWidget(const SizedBox.shrink());
    await _until(tester, () => server.peers.isEmpty);
  });

  testWidgets('远端会话缩放后打开快捷键速查，再通过命令面板读取当前会话的快照', (tester) async {
    final catalog = DesktopReplySessions(
      settings: _catalog.settings,
      sessions: [
        ChatSession(sessionId: 'remote', label: '远端会话', after: WireU64('0')),
      ],
    );
    var subscriptions = 0;
    final server = (await tester.runAsync(
      () => LoopbackTestServer.bind((peer, request) {
        if (request.containsKey('cursor')) {
          if (++subscriptions == 1) {
            peer.add(testFrame(EventPage(head: WireU64('0'), events: [])));
          }
          return;
        }
        final response = switch (request['type']) {
          'Sessions' => catalog,
          'ListSessionTags' => _tags,
          'PromptTemplates' => _templates,
          'ListSessionSnapshots' => const DesktopReplySessionSnapshots(
            snapshots: [],
            truncated: false,
          ),
          _ => const HistoryPage(sessionId: 'remote', turns: []),
        };
        peer.add(testFrame(response));
      }),
    ))!;
    addTearDown(server.close);
    await _mount(tester, command: null, port: server.port);
    await _until(tester, () => _templatesReceived(tester));
    await _tap(tester, find.text('远端会话'));
    await _until(tester, () => subscriptions == 2);
    await tester.pumpAndSettle();
    await _ctrl(tester, LogicalKeyboardKey.equal);
    await _ctrl(tester, LogicalKeyboardKey.slash);
    await tester.pumpAndSettle();
    for (final chord in ['Ctrl+=', 'Ctrl+-', 'Ctrl+0']) {
      expect(find.text(chord), findsOneWidget);
    }
    expect(find.byType(FlintShortcutsOverlay), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    await _run(tester, 'rollback');
    await _until(
      tester,
      () => find.textContaining('暂无快照').evaluate().isNotEmpty,
    );
    await tester.pumpAndSettle();
    final requests = server.requests.where(
      (r) => r['type'] == 'ListSessionSnapshots',
    );
    expect(requests.single['session_id'], 'remote');
    expect(_prefs(tester).size, ReadingSize.large);
    expect(server.connections, 2);
    await tester.pumpWidget(const SizedBox.shrink());
    await _until(tester, () => server.peers.isEmpty);
  });

  testWidgets('不可重试错误不自动重启，在设置手动重试只发起一次新连接', (tester) async {
    var attempts = 0;
    await _mount(
      tester,
      command: (command) async {
        if (command is DesktopCommandSessions && ++attempts == 1) {
          throw const BackendErrorRejected(reason: '服务不可用');
        }
        return _reply(command);
      },
    );
    await openSettingsSection(tester, '远端连接');
    expect(find.textContaining('已断开'), findsOneWidget);
    await tester.pump(const Duration(seconds: 2));
    expect(attempts, 1);
    await _tap(tester, _retry);
    await tester.pumpAndSettle();
    expect(attempts, 2);
    expect(find.text('已连接'), findsOneWidget);
    expect(_retry, findsNothing);
  });

  testWidgets('等待重连时可直接管理连接并切回本机，不遗留旧计时器', (tester) async {
    var attempts = 0;
    final store = await _mount(
      tester,
      command: (command) async {
        if (command is DesktopCommandSessions && ++attempts == 1) {
          throw const PipeDisconnected();
        }
        return _reply(command);
      },
    );
    await openSettingsSection(tester, '远端连接');
    expect(find.text('连接管理'), findsOneWidget);
    await _tap(tester, find.text('设为默认'));
    await tester.pumpAndSettle();
    expect(store.active.id, 'local');
    expect(_retry, findsNothing);
    expect(find.text('当前连接 · 本机内置服务'), findsOneWidget);
    await tester.pump(const Duration(seconds: 10));
    expect(attempts, 2);
  });

  testWidgets('更换服务保留阅读偏好，清空服务专属的草稿', (tester) async {
    final store = await _mount(tester);
    await tester.enterText(_composer, '仅限当前服务');

    await _ctrl(tester, LogicalKeyboardKey.equal);
    final prefs = _prefs(tester);
    for (final id in ['local', 'dev']) {
      await store.setActive(id);
      await tester.pumpAndSettle();
      expect(_prefs(tester), same(prefs));
      expect(prefs.size, ReadingSize.large);
      expect(tester.widget<TextField>(_composer).controller!.text, isEmpty);
      expect(find.byType(FlintSettings), findsNothing);
    }
  });

  testWidgets('快速切换后磁盘只保留最后一次排版选择', (tester) async {
    final dir = Directory('build').createTempSync('bundle-prefs-');
    addTearDown(() => dir.deleteSync(recursive: true));
    final file = File('${dir.path}/prefs.json');
    final store = await _mount(tester, file: file);
    await _ctrl(tester, LogicalKeyboardKey.minus);

    await store.setActive('local');
    await tester.pumpAndSettle();
    await _ctrl(tester, LogicalKeyboardKey.digit0);
    await _ctrl(tester, LogicalKeyboardKey.equal);
    var saved = false;
    unawaited(_prefs(tester).saved.then((_) => saved = true));
    await _until(tester, () => saved);
    final restored = DisplayPrefs(file: file);
    addTearDown(restored.dispose);
    expect(restored.size, ReadingSize.large);
    expect(dir.listSync(), hasLength(1));
  });

  testWidgets('在设置页缩放阅读字号，不发送任何服务请求', (tester) async {
    final commands = <DesktopCommand>[];
    await _mount(
      tester,
      command: (command) {
        commands.add(command);
        return _reply(command);
      },
    );
    final count = commands.length;
    final initial = tester.getRect(_inspector);
    await openSettingsSection(tester, '通用');
    for (final (key, size) in [
      (LogicalKeyboardKey.minus, ReadingSize.small),
      (LogicalKeyboardKey.digit0, ReadingSize.standard),
      (LogicalKeyboardKey.equal, ReadingSize.large),
    ]) {
      await _ctrl(tester, key);
      expect(_prefs(tester).size, size);
      expect(tester.getRect(_inspector), initial);
    }
    expect(commands, hasLength(count));
    expect(tester.takeException(), isNull);
  });

  testWidgets('Ctrl 缩放支持主键盘和数字键盘，边界幂等且保留草稿与焦点', (tester) async {
    await _mount(tester);
    await tester.enterText(_composer, '草稿');
    final prefs = _prefs(tester);
    var changes = 0;
    prefs.addListener(() => changes++);
    for (final (key, size) in [
      (LogicalKeyboardKey.minus, ReadingSize.small),
      (LogicalKeyboardKey.numpadSubtract, ReadingSize.small),
      (LogicalKeyboardKey.numpadAdd, ReadingSize.standard),
      (LogicalKeyboardKey.equal, ReadingSize.large),
      (LogicalKeyboardKey.equal, ReadingSize.large),
      (LogicalKeyboardKey.numpad0, ReadingSize.standard),
    ]) {
      await _ctrl(tester, key);
      expect(prefs.size, size);
    }
    expect(changes, 4);
    final field = tester.widget<TextField>(_composer);
    expect(field.controller!.text, '草稿');
    expect(field.focusNode!.hasFocus, isTrue);
    await _ctrlK(tester);
    expect(find.text('当前 100%'), findsNothing);
    await _ctrl(tester, LogicalKeyboardKey.minus);
    expect(prefs.size, ReadingSize.small);
    expect(find.text('当前 92%'), findsNothing);
  });

  testWidgets('命令面板打开时缩放保留查询和当前命令', (tester) async {
    await _mount(tester);
    await _ctrlK(tester);
    await tester.enterText(_input, 'rollback');
    await tester.pump();
    await _ctrl(tester, LogicalKeyboardKey.equal);
    expect(_prefs(tester).size, ReadingSize.large);
    expect(tester.widget<TextField>(_input).controller!.text, 'rollback');
    expect(tester.widget<TextField>(_input).focusNode!.hasFocus, isTrue);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(_input, findsNothing);
    expect(tester.widget<FlintButton>(_inspector).selected, isTrue);
  });

  testWidgets('常规设置只列出字号快捷键，不重复提供排版控制', (tester) async {
    await _mount(tester);
    await _ctrl(tester, LogicalKeyboardKey.equal);
    await openSettingsSection(tester, '通用');
    await tester.pumpAndSettle();
    for (final chord in ['Ctrl+=', 'Ctrl+-', 'Ctrl+0']) {
      expect(find.text(chord), findsOneWidget);
    }
    expect(find.text('界面密度'), findsNothing);
    expect(find.text('大 (110%)'), findsNothing);
    await _ctrl(tester, LogicalKeyboardKey.digit0);
    expect(_prefs(tester).size, ReadingSize.standard);
  });

  testWidgets('远端设置读取当前工作区运行环境，MCP 登记和确认共用独立连接', (tester) async {
    final catalog = DesktopReplySessions(
      settings: _catalog.settings,
      sessions: const [],
      workspaces: const [
        Workspace(workspaceId: 7, name: '项目', rootPath: '/project'),
      ],
    );
    final peers = <String, Socket>{};
    final server = (await tester.runAsync(
      () => LoopbackTestServer.bind((peer, request) {
        peers[request['type'] as String] = peer;
        final reply = switch (DesktopCommand.fromJson(request)) {
          DesktopCommandSessions() => catalog,
          DesktopCommandListSessionTags() => _tags,
          DesktopCommandWorkspaceStatus() =>
            const DesktopReplyWorkspaceStatus(),
          DesktopCommandPromptTemplates() => _templates,
          DesktopCommandGetWorkspaceRuntimeEnv(:final workspaceId) =>
            DesktopReplyWorkspaceRuntimeEnv(
              workspaceId: workspaceId,
              env: const WorkspaceRuntimeEnvWsl2(distro: 'Ubuntu'),
            ),
          DesktopCommandMcpServers() => const DesktopReplyMcpServers(
            servers: [],
          ),
          DesktopCommandRegisterMcp(:final server) => DesktopReplyMcpApproval(
            requestId: 'review',
            server: server,
            digest: '1234abcd' * 8,
            risk: '本地程序',
            expiresAtMs: WireU64('9999999999'),
          ),
          _ => const DesktopReplyAccepted(),
        };
        peer.add(testFrame(reply));
      }),
    ))!;
    addTearDown(server.close);
    await _mount(tester, command: null, port: server.port);
    await _until(tester, () => _templatesReceived(tester));
    await openSettingsSection(tester, '远端连接');
    expect(find.text('连接管理'), findsOneWidget);
    expect(find.text('应用更新'), findsOneWidget);
    await _tap(tester, find.text('工作区'));
    await tester.pumpAndSettle();
    await _until(tester, () => find.text('Ubuntu').evaluate().isNotEmpty);
    expect(peers['GetWorkspaceRuntimeEnv'], same(peers['Sessions']));
    await _tap(tester, find.text('技能与 MCP'));
    await _tap(tester, find.text('MCP 服务'));
    await tester.pumpAndSettle();
    await _until(
      tester,
      () => find.text('尚未登记任何 MCP 服务').evaluate().isNotEmpty,
    );
    expect(peers['McpServers'], same(peers['Sessions']));
    await _tap(tester, find.text('添加服务'));
    await tester.pumpAndSettle();
    final fields = find.descendant(
      of: find.byType(FlintSettings),
      matching: find.byType(TextField),
    );
    await tester.enterText(fields.at(1), 'docs');
    await tester.enterText(fields.at(2), '/sample/mcp');
    await tester.ensureVisible(find.text('发起审批登记'));
    await _tap(tester, find.text('发起审批登记'));
    await _until(tester, () => find.text('批准登记').evaluate().isNotEmpty);
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.text('批准登记'));
    await tester.pumpAndSettle();
    await _tap(tester, find.text('批准登记').hitTestable());
    await _until(
      tester,
      () => peers.containsKey('ResolveMcp') && server.peers.length == 1,
    );
    expect(peers['RegisterMcp'], isNot(same(peers['Sessions'])));
    expect(peers['ResolveMcp'], same(peers['RegisterMcp']));
    await tester.pumpWidget(const SizedBox.shrink());
    await _until(tester, () => server.peers.isEmpty);
  });

  testWidgets('重连完成时 IME 组合文本、键盘焦点和未提交命令保持不变', (tester) async {
    var attempts = 0;
    final searches = <DesktopCommandSearchSessions>[];
    await _mount(
      tester,
      command: (command) async {
        if (command is DesktopCommandSessions && ++attempts == 1) {
          throw const PipeDisconnected();
        }
        if (command is DesktopCommandSearchSessions) searches.add(command);
        return _reply(command);
      },
    );
    await _ctrlK(tester);
    tester.testTextInput.updateEditingValue(_preedit);
    await tester.pump(const Duration(milliseconds: 510));
    await tester.pump();
    expect(attempts, 2);
    for (final key in [
      LogicalKeyboardKey.enter,
      LogicalKeyboardKey.escape,
      LogicalKeyboardKey.arrowDown,
    ]) {
      await tester.sendKeyEvent(key);
    }
    await _ctrlK(tester);
    expect(tester.widget<TextField>(_input).controller!.value, _preedit);
    expect(tester.widget<TextField>(_input).focusNode!.hasFocus, isTrue);
    await _ctrl(tester, LogicalKeyboardKey.equal);
    expect(_prefs(tester).size, ReadingSize.standard);
    expect(searches, isEmpty);
    tester.testTextInput.updateEditingValue(
      _preedit.copyWith(composing: TextRange.empty),
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 160));
    expect(searches.single.query, _preedit.text);
    await _ctrl(tester, LogicalKeyboardKey.equal);
    expect(_prefs(tester).size, ReadingSize.large);
  });

  testWidgets('输入区组合态保留焦点，不触发缩放或命令面板', (tester) async {
    await _mount(tester);
    await tester.showKeyboard(_composer);
    tester.testTextInput.updateEditingValue(_preedit);
    await tester.pump();
    await _ctrl(tester, LogicalKeyboardKey.equal);
    await _ctrl(tester, LogicalKeyboardKey.minus);
    expect(_prefs(tester).size, ReadingSize.standard);
    await _ctrlK(tester);
    expect(_input, findsNothing);
    expect(tester.widget<TextField>(_composer).controller!.value, _preedit);
  });

  for (final brightness in Brightness.values) {
    testWidgets('$brightness 缩放不改变连接设置的微光缘与标准控件尺寸', (tester) async {
      await _mount(tester, brightness: brightness);
      expect(tester.getSize(_inspector).height, 32);
      await _ctrl(tester, LogicalKeyboardKey.equal);
      await openSettingsSection(tester, '远端连接');
      await tester.pumpAndSettle();
      _expectFlat(tester, find.byType(RemoteDaemonPanel));
      final add = find.ancestor(
        of: find.text('新增连接'),
        matching: find.byType(FlintButton),
      );
      expect(tester.getSize(add).height, 36);
    });

    testWidgets('$brightness 960×680、110%、长配置名与重连并存，打开检查器也不溢出', (tester) async {
      await _mount(
        tester,
        brightness: brightness,
        name: '开发机' * 20,
        command: (_) async => throw const PipeDisconnected(),
      );
      await _ctrl(tester, LogicalKeyboardKey.equal);

      expect(_prefs(tester).size, ReadingSize.large);
      await _tap(tester, _inspector);
      await tester.pumpAndSettle();
      expect(find.textContaining('正在重连'), findsNothing);
      expect(find.textContaining('开发机'), findsNothing);
      expect(find.text('新对话').hitTestable(), findsWidgets);
      await openSettingsSection(tester, '远端连接');
      expect(find.textContaining('正在重连'), findsOneWidget);
      expect(_retry.hitTestable(), findsOneWidget);
      expect(tester.takeException(), isNull);
      await tester.pumpWidget(const SizedBox.shrink());
    });
  }
}
