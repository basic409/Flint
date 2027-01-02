import 'dart:async';
import 'dart:io';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/connection_supervisor.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/remote_profiles.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/display_prefs.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/remote_daemon_panel.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/shortcuts_overlay.dart';
import 'package:flint/ui/status_strip.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'control_matchers.dart';
import 'loopback_test_server.dart';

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

bool _templatesReceived(WidgetTester tester) => tester
    .widget<FlintComposer>(find.byType(FlintComposer))
    .promptTemplates
    .isNotEmpty;

final _strip = find.byType(FlintStatusStrip);
final _pill = find.byType(DaemonConnectionPill);
final _reading = find.byKey(const ValueKey('status-reading'));
final _popup = find.byKey(const ValueKey('reading-popover'));
final _manage = find.byKey(const ValueKey('status-manage'));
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
  DesktopCommandSearchHistory() => const DesktopReplySearchResults(results: []),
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

FlintStatusStrip _state(WidgetTester tester) =>
    tester.widget<FlintStatusStrip>(_strip);

Future<void> _tap(WidgetTester tester, Finder target) async {
  await tester.tap(target);
  await tester.pump();
}

Future<void> _ctrlK(WidgetTester tester) async {
  await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await tester.sendKeyEvent(LogicalKeyboardKey.keyK);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await tester.pump();
  await tester.pump();
}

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
      expect(widget.cursor, isControlCursor);
    } else if (widget is DecoratedBox) {
      final decoration = widget.decoration;
      if (decoration is BoxDecoration) {
        expect(decoration.border, isNull);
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
  testWidgets('本机正常时仅显示阅读入口，工具栏高度不随字号变化', (tester) async {
    await _mount(tester, local: true);
    expect(_state(tester).status.phase, ConnectionPhase.connected);
    expect(_pill, findsNothing);
    expect(_manage, findsNothing);
    final rect = tester.getRect(_reading);
    expect(rect.size, const Size(32, 32));
    await _tap(tester, _reading);
    await _tap(tester, find.text('110%'));
    expect(tester.getRect(_reading), rect);
    expect(find.byTooltip('阅读排版 · 舒适 · 110%'), findsOneWidget);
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
    expect(_pill, findsOneWidget);
    expect(_manage, findsOneWidget);
    await _tap(tester, _pill);
    await tester.pump(const Duration(seconds: 1));
    expect(_pill, findsNothing);
    expect(attempts, 2);
  });

  testWidgets('TCP 请求耗时与独立可达性检测分开显示，断开时清除旧值', (tester) async {
    final server = (await tester.runAsync(
      () => LoopbackTestServer.bind((peer, request) {
        if (request['type'] == 'Sessions') peer.add(testFrame(_catalog));
      }),
    ))!;
    addTearDown(server.close);
    final store = await _mount(tester, command: null, port: server.port);
    await _until(tester, () => server.requests.length == 2);
    await store.probe('dev');
    // Hold a real control request open to distinguish it from the probe.
    await tester.runAsync(
      () => Future<void>.delayed(const Duration(milliseconds: 40)),
    );
    server.peers.single.add(testFrame(_templates));
    await _until(tester, () => _templatesReceived(tester));
    final ms = _state(tester).latencyMs.value!;
    expect(ms, greaterThanOrEqualTo(35));
    expect(ms, isNot(9999));
    final time = find.descendant(of: _pill, matching: find.text('$ms ms'));
    expect(
      tester.widget<Text>(time).style?.fontFeatures,
      contains(const FontFeature.tabularFigures()),
    );
    expect(find.textContaining('可达 · 9999 ms'), findsOneWidget);
    server.peers.single.destroy();
    await _until(
      tester,
      () => _state(tester).status.phase == ConnectionPhase.reconnecting,
    );
    expect(_state(tester).latencyMs.value, isNull);
    expect(time, findsNothing);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('真实环回 TCP 中断和连续失败按 500/1000/2000 ms 退避，浮层和草稿保持', (tester) async {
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
        } else {
          peer.add(testFrame(_templates));
        }
      }),
    ))!;
    addTearDown(server.close);
    await _mount(tester, command: null, port: server.port);
    await _until(tester, () => _templatesReceived(tester));
    await tester.enterText(_composer, '重连时保留的草稿');
    await _tap(tester, _reading);
    await _tap(tester, find.text('紧凑'));
    final prefs = _state(tester).display;
    server.peers.single.destroy();
    for (final (i, delay) in [500, 1000, 2000].indexed) {
      await _until(
        tester,
        () =>
            _state(tester).status.phase == ConnectionPhase.reconnecting &&
            _state(tester).status.attempt == i + 1,
      );
      expect(_state(tester).status.nextRetryIn, Duration(milliseconds: delay));
      await _tap(tester, find.text(['92%', '100%', '110%'][i]));
      await tester.pump(Duration(milliseconds: delay - 1));
      expect(attempts, i + 1);
      expect(prefs.size, ReadingSize.values[i]);
      await tester.pump(const Duration(milliseconds: 1));
    }
    await _until(
      tester,
      () => _state(tester).status.phase == ConnectionPhase.connected,
    );
    expect(_state(tester).status.phase, ConnectionPhase.connected);
    expect(server.connections, 4);
    expect(server.requests.map((r) => r['type']), [
      'Sessions',
      'PromptTemplates',
      'Sessions',
      'Sessions',
      'Sessions',
    ]);
    expect(_popup, findsOneWidget);
    expect(_state(tester).display, same(prefs));
    expect(prefs.density, DisplayDensity.compact);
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
    await _tap(tester, _reading);
    await _tap(tester, find.text('紧凑'));
    await _tap(tester, find.text('110%'));
    await tester.pumpAndSettle();
    expect(tester.widget<Text>(find.text('查看代码')).style!.fontSize, 16.5);
    final body = tester.widget<Text>(find.text('远端正文'));
    final code = tester.widget<Text>(find.textContaining('final n'));
    expect(body.textSpan!.style!.fontSize, 16.5);
    expect(code.textSpan!.style!.fontSize, closeTo(13.75, .001));
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    await _run(tester, '重置字号');
    expect(tester.widget<Text>(find.text('查看代码')).style!.fontSize, 15);
    expect(server.requests, hasLength(before));
    expect(server.connections, 2);
    expect(server.peers, hasLength(2));
    expect(_state(tester).status.phase, ConnectionPhase.connected);
    await tester.pumpWidget(const SizedBox.shrink());
    await _until(tester, () => server.peers.isEmpty);
  });

  testWidgets('远端会话从排版菜单打开快捷键速查，再通过命令面板读取当前会话的快照', (tester) async {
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
    await _tap(tester, _reading);
    await _tap(tester, find.text('紧凑'));
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.slash);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pumpAndSettle();
    expect(_popup, findsNothing);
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
    expect(_state(tester).display.density, DisplayDensity.compact);
    expect(server.connections, 2);
    await tester.pumpWidget(const SizedBox.shrink());
    await _until(tester, () => server.peers.isEmpty);
  });

  testWidgets('不可重试错误不自动重启，点击胶囊只发起一次新连接', (tester) async {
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
    expect(_state(tester).status.phase, ConnectionPhase.disconnected);
    await tester.pump(const Duration(seconds: 2));
    expect(attempts, 1);
    await _tap(tester, _pill);
    await tester.pumpAndSettle();
    expect(attempts, 2);
    expect(_state(tester).status.phase, ConnectionPhase.connected);
    expect(_manage, findsNothing);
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
    await _tap(tester, _manage);
    await tester.pump(const Duration(milliseconds: 220));
    expect(find.text('连接管理'), findsOneWidget);
    await _tap(tester, find.text('设为默认'));
    await tester.pumpAndSettle();
    expect(store.active.id, 'local');
    expect(_pill, findsNothing);
    await tester.pump(const Duration(seconds: 10));
    expect(attempts, 2);
  });

  testWidgets('更换服务保留阅读偏好，清空服务专属的草稿和浮层', (tester) async {
    final store = await _mount(tester);
    await tester.enterText(_composer, '仅限当前服务');
    await _tap(tester, _reading);
    await _tap(tester, find.text('紧凑'));
    await _tap(tester, find.text('110%'));
    final prefs = _state(tester).display;
    await store.setActive('local');
    await tester.pumpAndSettle();
    expect(_popup, findsNothing);
    expect(_state(tester).display, same(prefs));
    expect(tester.widget<TextField>(_composer).controller!.text, isEmpty);
    expect(find.byTooltip('阅读排版 · 紧凑 · 110%'), findsOneWidget);
    await store.setActive('dev');
    await tester.pumpAndSettle();
    expect(_pill, findsOneWidget);
    expect(_state(tester).display, same(prefs));
  });

  testWidgets('快速切换后磁盘只保留最后一次排版选择', (tester) async {
    final dir = Directory('build').createTempSync('bundle-prefs-');
    addTearDown(() => dir.deleteSync(recursive: true));
    final file = File('${dir.path}/prefs.json');
    final store = await _mount(tester, file: file);
    await _tap(tester, _reading);
    await _tap(tester, find.text('92%'));
    await _tap(tester, find.text('紧凑'));
    await store.setActive('local');
    await tester.pumpAndSettle();
    await _run(tester, '重置字号');
    await _run(tester, '增大字号');
    var saved = false;
    unawaited(_state(tester).display.saved.then((_) => saved = true));
    await _until(tester, () => saved);
    final restored = DisplayPrefs(file: file);
    addTearDown(restored.dispose);
    expect(restored.density, DisplayDensity.compact);
    expect(restored.size, ReadingSize.large);
    expect(dir.listSync(), hasLength(1));
  });

  testWidgets('浮层原地预览六种组合，不发送任何服务请求', (tester) async {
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
    await _tap(tester, _reading);
    for (final density in DisplayDensity.values.reversed) {
      await _tap(tester, find.text(density.label));
      for (final size in ReadingSize.values) {
        await _tap(tester, find.text('${size.percent}%'));
        expect(_state(tester).display.density, density);
        expect(_state(tester).display.size, size);
        expect(tester.getRect(_inspector), initial);
        expect(_popup, findsOneWidget);
      }
    }
    expect(commands, hasLength(count));
    expect(tester.takeException(), isNull);
  });

  testWidgets('Ctrl+K 接管排版浮层，命令提示和当前选项双向同步', (tester) async {
    await _mount(tester);
    await _tap(tester, _reading);
    await _tap(tester, find.text('紧凑'));
    await _tap(tester, find.text('92%'));
    await _ctrlK(tester);
    await tester.pumpAndSettle();
    expect(_popup, findsNothing);
    expect(find.text('切换到舒适'), findsOneWidget);
    expect(find.text('当前 92%'), findsOneWidget);
    await tester.enterText(_input, '切换界面密度');
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await _run(tester, '增大字号');
    await _tap(tester, _reading);
    final tabs = tester.widgetList<FlintPillTabs>(
      find.descendant(of: _popup, matching: find.byType(FlintPillTabs)),
    );
    expect(tabs.map((t) => t.index), [0, 1]);
  });

  testWidgets('命令面板打开时刷新偏好不会重置搜索词和选择', (tester) async {
    await _mount(tester);
    await _ctrlK(tester);
    await tester.enterText(_input, '密度');
    await tester.pump();
    _state(tester).display.update(density: DisplayDensity.compact);
    await tester.pump();
    expect(find.text('切换到舒适'), findsOneWidget);
    expect(tester.widget<TextField>(_input).controller!.text, '密度');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(_state(tester).display.density, DisplayDensity.comfortable);
  });

  testWidgets('常规设置、浮层和 Ctrl+K 同步使用同一字号和密度', (tester) async {
    await _mount(tester);
    await _tap(tester, _reading);
    await _tap(tester, find.text('110%'));
    await _tap(tester, find.text('设置'));
    await tester.pumpAndSettle();
    await _tap(tester, find.text('常规与快捷键'));
    await tester.pumpAndSettle();
    final sizeTabs = find.ancestor(
      of: find.text('大 (110%)'),
      matching: find.byType(FlintPillTabs),
    );
    expect(
      tester.widget<FlintPillTabs>(sizeTabs).index,
      ReadingSize.large.index,
    );
    await _tap(tester, find.text('小 (92%)'));
    await _tap(tester, find.text('紧凑'));
    await _ctrlK(tester);
    await tester.pumpAndSettle();
    expect(find.text('切换到舒适'), findsOneWidget);
    expect(find.text('当前 92%'), findsOneWidget);
    expect(find.byTooltip('阅读排版 · 紧凑 · 92%'), findsOneWidget);
    await _tap(tester, find.text('切换界面密度'));
    await _run(tester, '增大字号');
    await _tap(tester, find.text('设置'));
    await tester.pumpAndSettle();
    await _tap(tester, find.text('常规与快捷键'));
    await tester.pumpAndSettle();
    final densityTabs = find.ancestor(
      of: find.text('舒适'),
      matching: find.byType(FlintPillTabs),
    );
    expect(
      tester.widget<FlintPillTabs>(densityTabs).index,
      DisplayDensity.comfortable.index,
    );
    expect(
      tester.widget<FlintPillTabs>(sizeTabs).index,
      ReadingSize.standard.index,
    );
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
            digest: '1234abcd',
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
    await _tap(tester, _pill);
    await tester.pumpAndSettle();
    expect(find.text('连接管理'), findsOneWidget);
    expect(find.text('应用更新'), findsOneWidget);
    await _tap(tester, find.text('工作区运行环境'));
    await tester.pumpAndSettle();
    await _until(tester, () => find.text('Ubuntu').evaluate().isNotEmpty);
    expect(peers['GetWorkspaceRuntimeEnv'], same(peers['Sessions']));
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

  testWidgets('Esc 只关闭排版浮层，点击外部按钮能直接执行操作', (tester) async {
    await _mount(tester);
    await _tap(tester, _reading);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(_popup, findsNothing);
    expect(tester.widget<FlintButton>(_reading).focusNode!.hasFocus, isTrue);
    await _tap(tester, _reading);
    await _tap(tester, _pill);
    await tester.pumpAndSettle();
    expect(_popup, findsNothing);
    expect(find.text('连接管理'), findsOneWidget);
  });

  testWidgets('重连完成时 IME 组合文本、键盘焦点和未提交命令保持不变', (tester) async {
    var attempts = 0;
    final searches = <DesktopCommandSearchHistory>[];
    await _mount(
      tester,
      command: (command) async {
        if (command is DesktopCommandSessions && ++attempts == 1) {
          throw const PipeDisconnected();
        }
        if (command is DesktopCommandSearchHistory) searches.add(command);
        return _reply(command);
      },
    );
    await _ctrlK(tester);
    tester.testTextInput.updateEditingValue(_preedit);
    await tester.pump(const Duration(milliseconds: 510));
    await tester.pump();
    expect(_state(tester).status.phase, ConnectionPhase.connected);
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
    expect(_state(tester).display.density, DisplayDensity.comfortable);
    expect(searches, isEmpty);
    tester.testTextInput.updateEditingValue(
      _preedit.copyWith(composing: TextRange.empty),
    );
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(_state(tester).display.density, DisplayDensity.compact);
  });

  testWidgets('输入区组合态不会被 Ctrl+K 抢走焦点', (tester) async {
    await _mount(tester);
    await tester.showKeyboard(_composer);
    tester.testTextInput.updateEditingValue(_preedit);
    await tester.pump();
    await _ctrlK(tester);
    expect(_input, findsNothing);
    expect(tester.widget<TextField>(_composer).controller!.value, _preedit);
  });

  for (final brightness in Brightness.values) {
    testWidgets('$brightness 连接胶囊和排版浮层使用等宽数字、平面控件和标准尺寸', (tester) async {
      await _mount(tester, brightness: brightness);
      expect(tester.getSize(_pill).height, 28);
      expect(tester.getSize(_inspector).height, 32);
      await _tap(tester, _reading);
      await tester.pumpAndSettle();
      _expectFlat(tester, _strip);
      _expectFlat(tester, _popup);
      for (final label in ['92%', '100%', '110%']) {
        final text = find.text(label);
        expect(
          tester.widget<Text>(text).style?.fontFeatures,
          contains(const FontFeature.tabularFigures()),
        );
        final button = find.ancestor(
          of: text,
          matching: find.byType(TextButton),
        );
        expect(tester.getSize(button).height, 28);
      }
      await _tap(tester, _pill);
      await tester.pumpAndSettle();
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
      await _tap(tester, _reading);
      await _tap(tester, find.text('110%'));
      await _tap(tester, find.text('紧凑'));
      expect(_state(tester).display.size, ReadingSize.large);
      expect(find.textContaining('正在重连… · 远端'), findsOneWidget);
      expect(_manage.hitTestable(), findsOneWidget);
      await _tap(tester, _inspector);
      await tester.pumpAndSettle();
      expect(_state(tester).status.phase, ConnectionPhase.reconnecting);
      expect(_pill.hitTestable(), findsOneWidget);
      await _tap(tester, _reading);
      await tester.pumpAndSettle();
      expect(find.text('110%').hitTestable(), findsOneWidget);
      expect(tester.getRect(_popup).right, lessThanOrEqualTo(960));
      expect(tester.takeException(), isNull);
      await tester.pumpWidget(const SizedBox.shrink());
    });
  }
}
