import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/remote_profiles.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/remote_daemon_panel.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _local = DaemonEndpointProfile.local;

DaemonEndpointProfile _tcp({
  String id = 'dev',
  String name = '开发机',
  String? host = '127.0.0.1',
  int? port = 9001,
  String? path,
  bool enabled = true,
  String note = '',
}) => DaemonEndpointProfile(
  id: id,
  name: name,
  kind: DaemonEndpointKind.loopbackTcp,
  host: host,
  port: port,
  socketPath: path,
  enabled: enabled,
  note: note,
);

DaemonEndpointProfile _unix(String? path, {String? host, int? port}) =>
    DaemonEndpointProfile(
      id: 'socket',
      name: '本机套接字',
      kind: DaemonEndpointKind.unixSocket,
      socketPath: path,
      host: host,
      port: port,
    );

Future<File> _testFile() async {
  final dir = await Directory.current.createTemp('s13-');
  addTearDown(() => dir.delete(recursive: true));
  return File.fromUri(dir.uri.resolve('profiles.json'));
}

Future<DaemonProfileStore> _open(File file) async {
  final store = DaemonProfileStore(file: file);
  addTearDown(store.dispose);
  await store.ready;
  return store;
}

void main() {
  group('Endpoint validation', () {
    test('exact loopback allowlist, decimal port bounds and immutable local defaults', () {
      expect(validateDaemonEndpointProfile(_local), isNull);
      for (final host in ['127.0.0.1', 'localhost', '::1']) {
        for (final port in [1, 65535]) {
          expect(
            validateDaemonEndpointProfile(_tcp(host: host, port: port)),
            isNull,
          );
        }
      }
      for (final host in [
        null,
        '',
        '0.0.0.0',
        '192.0.2.10',
        '127.0.0.2',
        '127.1',
        '::',
        '::ffff:127.0.0.1',
        'localhost.',
        'LOCALHOST',
        ' localhost',
        'localhost:80',
        'localhost.invalid',
        '127.0.0.1\n',
        '[::1]',
        '::1%0',
      ]) {
        expect(validateDaemonEndpointProfile(_tcp(host: host)), isNotNull);
      }
      for (final port in [null, -1, 0, 65536]) {
        expect(validateDaemonEndpointProfile(_tcp(port: port)), isNotNull);
      }
      for (final profile in [
        _tcp(id: _local.id),
        _tcp(id: 'bad\tid'),
        _tcp(id: ''),
        _tcp(name: '  '),
        _tcp(name: 'a' * 65),
        _tcp(name: 'a\u007f'),
        _tcp(note: 'a\u0080'),
        _tcp(note: 'a\u202e'),
        _tcp(note: 'a\nb'),
        _tcp(note: 'a' * 257),
        _tcp(path: '/run/flint.sock'),
        const DaemonEndpointProfile(
          id: 'other',
          name: '别名',
          kind: DaemonEndpointKind.localDefault,
        ),
      ]) {
        expect(validateDaemonEndpointProfile(profile), isNotNull);
      }
    });

    test('Unix sockets require unambiguous local paths shorter than 100 UTF-8 bytes', () {
      expect(validateDaemonEndpointProfile(_unix('/run/flint.sock')), isNull);
      expect(validateDaemonEndpointProfile(_unix('/${'a' * 98}')), isNull);
      for (final path in [
        null,
        '',
        '/',
        'flint.sock',
        '~/flint.sock',
        '//server/share',
        r'\\server\share',
        '/run/../flint.sock',
        '/./socket',
        '/run//socket',
        '/run/socket/',
        '/run/\u0000socket',
        '/run/a\rb',
        '/${'a' * 99}',
        '/${'测' * 33}',
      ]) {
        expect(validateDaemonEndpointProfile(_unix(path)), isNotNull);
      }
      expect(
        validateDaemonEndpointProfile(_unix('/run/a', host: 'localhost')),
        isNotNull,
      );
      expect(
        validateDaemonEndpointProfile(_unix('/run/a', port: 1)),
        isNotNull,
      );
    });
  });

  group('Profile storage', () {
    test('queues writes during startup, atomically replaces JSON and restores the selection', () async {
      final file = await _testFile();
      final store = DaemonProfileStore(file: file);
      addTearDown(store.dispose);
      expect(store.active, same(_local));
      final tcp = _tcp(host: 'localhost', note: '开发环境');
      final socket = _unix('/run/flint.sock');
      await Future.wait([
        store.upsert(tcp),
        store.upsert(socket),
        store.setActive(socket.id),
      ]);
      expect(store.profiles, [_local, tcp, socket]);
      expect(() => store.profiles.removeLast(), throwsUnsupportedError);
      expect(store.active, same(socket));
      expect(jsonDecode(await file.readAsString()), {
        'version': 1,
        'activeId': socket.id,
        'profiles': [tcp.toJson(), socket.toJson()],
      });
      expect(await file.parent.list().map((f) => f.path).toList(), [file.path]);
      final restored = await _open(file);
      expect(restored.warning, isNull);
      expect(restored.active.toJson(), socket.toJson());
      expect(restored.profiles[1].toJson(), tcp.toJson());
      await restored.setActive(tcp.id);
      await restored.upsert(_tcp(port: 8080));
      expect(restored.active.port, 8080);
      await restored.upsert(_tcp(enabled: false));
      expect(restored.active, same(_local));
      expect(restored.healthFor(tcp.id).state, DaemonHealthState.disabled);
      await expectLater(restored.setActive(tcp.id), throwsFormatException);
      await expectLater(restored.setActive('missing'), throwsFormatException);
      await expectLater(restored.remove(_local.id), throwsFormatException);
      await expectLater(restored.upsert(_local), throwsFormatException);
      await restored.setActive(socket.id);
      await restored.remove(socket.id);
      final reopened = await _open(file);
      expect(reopened.active, same(_local));
      expect(reopened.profiles.last.enabled, isFalse);
      expect(reopened.profiles.length, 2);
    });

    test(
      'invalid input cannot alter the last good file or active endpoint',
      () async {
        final file = await _testFile();
        final store = await _open(file);
        final saved = _tcp();
        await store.upsert(saved);
        await store.setActive(saved.id);
        final before = await file.readAsString();
        await expectLater(
          store.upsert(_tcp(host: '192.0.2.1')),
          throwsFormatException,
        );
        expect(await file.readAsString(), before);
        expect(store.active, same(saved));
      },
    );

    test(
      'failed rename leaves no temporary file and publishes no changes',
      () async {
        final file = await _testFile();
        final store = await _open(file);
        final blocker = await Directory(file.path).create();
        await expectLater(
          store.upsert(_tcp()),
          throwsA(isA<FileSystemException>()),
        );
        expect(store.profiles, [_local]);
        expect(await file.parent.list().length, 1);
        await blocker.delete();
        await store.upsert(_tcp());
        expect(store.profiles.length, 2);
      },
    );

    test(
      'malformed, duplicate, spoofed or unsafe data cannot partially load',
      () async {
        final file = await _testFile();
        String data(List<Object> profiles) =>
            jsonEncode({'version': 1, 'activeId': 'dev', 'profiles': profiles});
        for (final content in [
          '{',
          '[]',
          '{}',
          data([_tcp(), 1]),
          data([_tcp(), _tcp()]),
          data([_local]),
          data([_tcp(), _tcp(id: 'other', host: '0.0.0.0')]),
          data([
            {..._tcp().toJson(), 'port': '9000'},
          ]),
          data([
            {..._tcp().toJson(), 'kind': 'unknown'},
          ]),
        ]) {
          await file.writeAsString(content);
          final store = await _open(file);
          expect(store.profiles, [_local]);
          expect(store.active, same(_local));
          expect(store.warning, isNotNull);
          expect(await file.readAsString(), content);
          await store.upsert(_tcp());
          expect(store.warning, isNull);
        }
        await file.writeAsString(data([_tcp(enabled: false)]));
        expect((await _open(file)).active, same(_local));
      },
    );
  });

  group('Reachability', () {
    test(
      'invalid and disabled endpoints stop before socket creation',
      () async {
        expect(
          (await probeDaemonProfile(_tcp(host: '192.0.2.1'))).state,
          DaemonHealthState.invalid,
        );
        expect(
          (await probeDaemonProfile(_tcp(enabled: false))).state,
          DaemonHealthState.disabled,
        );
        expect(
          (await probeDaemonProfile(_tcp(), timeout: Duration.zero)).state,
          DaemonHealthState.timedOut,
        );
      },
    );

    test(
      'a real IPv4 listener gets an empty, promptly closed connection',
      () async {
        final server = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
        final received = Completer<int>();
        server.listen((socket) async {
          final bytes = await socket.fold<int>(
            0,
            (count, chunk) => count + chunk.length,
          );
          socket.destroy();
          received.complete(bytes);
        });
        final profile = _tcp(host: 'localhost', port: server.port);
        try {
          final result = await probeDaemonProfile(profile);
          expect(result.state, DaemonHealthState.reachable);
          expect(result.latencyMs, greaterThanOrEqualTo(0));
          expect(await received.future.timeout(const Duration(seconds: 2)), 0);
        } finally {
          await server.close();
        }
        final offline = await probeDaemonProfile(
          profile,
          timeout: const Duration(milliseconds: 250),
        );
        expect(
          offline.state,
          anyOf(DaemonHealthState.unreachable, DaemonHealthState.timedOut),
        );
        expect(offline.latencyMs, isNull);
        expect(offline.reason, isNotEmpty);
      },
    );

    test('an IPv6 loopback profile reaches an IPv6-only listener', () async {
      final server = await ServerSocket.bind(
        InternetAddress.loopbackIPv6,
        0,
        v6Only: true,
      );
      server.listen((socket) => socket.destroy());
      try {
        final result = await probeDaemonProfile(
          _tcp(host: '::1', port: server.port),
        );
        expect(result.state, DaemonHealthState.reachable);
      } finally {
        await server.close();
      }
    });

    test('Unix socket probe handles platform capabilities', () async {
      if (Platform.isWindows) {
        expect(
          (await probeDaemonProfile(_unix('/run/flint.sock'))).state,
          DaemonHealthState.unsupported,
        );
        return;
      }
      final file = await _testFile();
      final address = InternetAddress(
        file.path,
        type: InternetAddressType.unix,
      );
      final server = await ServerSocket.bind(address, 0);
      server.listen((socket) => socket.destroy());
      try {
        expect(
          (await probeDaemonProfile(_unix(file.path))).state,
          DaemonHealthState.reachable,
        );
      } finally {
        await server.close();
      }
    });

    test(
      'a failed check can be retried without changing the selected profile',
      () async {
        var attempts = 0;
        final store = DaemonProfileStore.memory(
          probe: (_) async {
            if (++attempts == 1) throw const SocketException('closed');
            return const DaemonHealth(
              DaemonHealthState.reachable,
              latencyMs: 1,
            );
          },
        );
        addTearDown(store.dispose);
        final dev = _tcp();
        await store.upsert(dev);
        await store.setActive(dev.id);
        await store.probe(dev.id);
        expect(store.healthFor(dev.id).state, DaemonHealthState.unreachable);
        expect(store.active, same(dev));
        await store.setActive(_local.id);
        await store.probe(dev.id);
        expect(store.healthFor(dev.id).state, DaemonHealthState.reachable);
        expect(store.active, same(_local));
        expect(store.healthFor(_local.id).state, DaemonHealthState.untested);
      },
    );

    test(
      'deduplicates checks and ignores late responses after edits or deletion',
      () async {
        final checks = <Completer<DaemonHealth>>[];
        final store = DaemonProfileStore.memory(
          probe: (_) {
            final check = Completer<DaemonHealth>();
            checks.add(check);
            return check.future;
          },
        );
        addTearDown(store.dispose);
        final dev = _tcp();
        await store.upsert(dev);
        final first = store.probe(dev.id);
        await store.probe(dev.id);
        expect(checks.length, 1);
        expect(store.healthFor(dev.id).state, DaemonHealthState.checking);
        await store.upsert(_tcp(port: 9002));
        expect(store.healthFor(dev.id).state, DaemonHealthState.untested);
        final second = store.probe(dev.id);
        checks.first.complete(
          const DaemonHealth(DaemonHealthState.reachable, latencyMs: 2),
        );
        await first;
        expect(store.healthFor(dev.id).state, DaemonHealthState.checking);
        await store.remove(dev.id);
        await store.upsert(dev);
        checks.last.complete(const DaemonHealth(DaemonHealthState.unreachable));
        await second;
        expect(store.healthFor(dev.id).state, DaemonHealthState.untested);
      },
    );
  });

  testWidgets('settings manage profiles and share health with the sidebar', (
    tester,
  ) async {
    final probe = Completer<DaemonHealth>();
    final store = DaemonProfileStore.memory(probe: (_) => probe.future);
    addTearDown(store.dispose);
    await tester.binding.setSurfaceSize(const Size(1220, 840));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await tester.pumpWidget(
      MaterialApp(
        theme: buildFlintTheme(Brightness.light),
        home: FlintShell(
          profiles: store,
          dark: false,
          onToggleTheme: () {},
          command: (command) async {
            if (command is DesktopCommandSessions) {
              return const DesktopReplySessions(
                settings: DesktopSettings(
                  providers: [],
                  models: [],
                  routing: RoleRouting(),
                  leftWidth: 248,
                  rightWidth: 340,
                ),
                sessions: [],
              );
            }
            return const DesktopReplyAccepted();
          },
        ),
      ),
    );
    await tester.pumpAndSettle();
    Future<void> tap(String text) async {
      await tester.tap(find.text(text));
      await tester.pumpAndSettle();
    }

    expect(find.text('本机内置 Daemon · 未检测'), findsOneWidget);
    await tap('设置');
    final search = find.descendant(
      of: find.byWidgetPredicate((w) => w is FlintField && w.hint == '搜索设置'),
      matching: find.byType(TextField),
    );
    await tester.enterText(search, 'SSH');
    await tester.pumpAndSettle();
    expect(
      find.descendant(
        of: find.byType(FlintPillTabs),
        matching: find.text('连接与远端 Daemon'),
      ),
      findsOneWidget,
    );
    await tester.enterText(search, '');
    await tester.pumpAndSettle();
    await tap('连接与远端 Daemon');
    expect(find.text('当前连接 · 本机内置 Daemon'), findsOneWidget);
    expect(find.textContaining('请先使用本机 SSH 端口转发'), findsOneWidget);
    expect(find.text('删除'), findsNothing);
    await tap('新增连接');
    await _fill(tester, '连接名称', '开发机');
    await _fill(tester, '本机地址', '192.0.2.1');
    await _fill(tester, '本机端口', '1234');
    await tap('保存连接');
    expect(find.textContaining('仅允许本机环回地址'), findsOneWidget);
    expect(store.profiles, [_local]);
    await _fill(tester, '本机地址', 'localhost');
    await _fill(tester, '本机端口', '0x10');
    await tap('保存连接');
    expect(find.textContaining('端口必须'), findsOneWidget);
    await _fill(tester, '本机端口', '1234');
    await _fill(tester, '备注', '仅用于开发');
    await tap('保存连接');
    expect(find.text('localhost:1234'), findsOneWidget);
    expect(find.text('仅用于开发'), findsOneWidget);
    final id = store.profiles.last.id;
    await tap('设为默认');
    expect(find.text('当前连接 · 开发机'), findsOneWidget);
    await tester.tap(
      find.descendant(
        of: find.byKey(ValueKey('daemon-$id')),
        matching: find.text('检测连通性'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('检测中…'), findsOneWidget);
    await tap('返回应用');
    expect(find.text('开发机 · 检测中…'), findsOneWidget);
    probe.complete(
      const DaemonHealth(DaemonHealthState.reachable, latencyMs: 7),
    );
    await tester.pumpAndSettle();
    await tap('开发机 · 可达 · 7 ms');
    expect(find.text('连接管理'), findsOneWidget);
    expect(find.text('可达 · 7 ms'), findsOneWidget);
    await tap('编辑');
    await _fill(tester, '连接名称', '构建机');
    await tap('保存连接');
    expect(store.active.id, id);
    expect(find.text('当前连接 · 构建机'), findsOneWidget);
    expect(store.healthFor(id).state, DaemonHealthState.untested);
    await tap('删除');
    await tap('取消');
    expect(store.profiles.length, 2);
    await tap('删除');
    await tap('确认删除');
    expect(find.text('当前连接 · 本机内置 Daemon'), findsOneWidget);
    await tap('返回应用');
    expect(find.text('本机内置 Daemon · 未检测'), findsOneWidget);
  });

  for (final brightness in Brightness.values) {
    testWidgets(
      'Unix editor, disabled state and flat neutral controls in $brightness',
      (tester) async {
        final store = DaemonProfileStore.memory(
          probe: (_) async => const DaemonHealth(
            DaemonHealthState.unreachable,
            reason: '无法连接套接字，请检查路径和访问权限。',
          ),
        );
        addTearDown(store.dispose);
        await tester.pumpWidget(
          MaterialApp(
            theme: buildFlintTheme(brightness),
            home: Scaffold(
              body: SizedBox(
                width: 460,
                child: RemoteDaemonPanel(store: store),
              ),
            ),
          ),
        );
        await tester.tap(find.text('新增连接'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('Unix 套接字'));
        await tester.pumpAndSettle();
        expect(find.text('本机端口'), findsNothing);
        _expectFlatPanel(tester);
        await _fill(tester, '连接名称', '构建服务');
        await _fill(tester, '套接字路径', '/run/flint.sock');
        await tester.tap(find.byType(FlintSwitch));
        await tester.pumpAndSettle();
        await tester.tap(find.text('保存连接'));
        await tester.pumpAndSettle();
        expect(find.text('已停用'), findsOneWidget);
        expect(store.profiles.last.kind, DaemonEndpointKind.unixSocket);
        expect(store.profiles.last.host, isNull);
        expect(store.profiles.last.port, isNull);
        final switchButton = tester.widget<FlintButton>(
          find.ancestor(
            of: find.text('设为默认'),
            matching: find.byType(FlintButton),
          ),
        );
        expect(switchButton.onPressed, isNull);
        await tester.tap(find.text('编辑'));
        await tester.pumpAndSettle();
        await tester.tap(find.byType(FlintSwitch));
        await tester.pumpAndSettle();
        await tester.tap(find.text('保存连接'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('检测连通性').last);
        await tester.pumpAndSettle();
        expect(find.textContaining('请检查路径和访问权限'), findsOneWidget);
        _expectFlatPanel(tester);
      },
    );
  }
}

Future<void> _fill(WidgetTester tester, String label, String text) async {
  await tester.enterText(
    find.descendant(
      of: find.byKey(ValueKey(label)),
      matching: find.byType(TextField),
    ),
    text,
  );
  await tester.pump();
}

void _expectFlatPanel(WidgetTester tester) {
  final panel = find.byType(RemoteDaemonPanel);
  final elements = find.descendant(
    of: panel,
    matching: find.byWidgetPredicate((_) => true),
  );
  final widgets = tester.widgetList<Widget>(elements);
  void neutral(Color? color) {
    if (color == null) return;
    expect(color.r, color.g);
    expect(color.g, color.b);
  }

  expect(widgets.whereType<DecoratedBox>(), isNotEmpty);
  for (final widget in widgets) {
    if (widget is Material) {
      expect(widget.elevation, 0);
      neutral(widget.color);
    } else if (widget is DecoratedBox && widget.decoration is BoxDecoration) {
      final box = widget.decoration as BoxDecoration;
      expect(box.boxShadow, anyOf(isNull, isEmpty));
      expect(box.gradient, isNull);
      neutral(box.color);
    } else if (widget is Text) {
      neutral(widget.style?.color);
    }
  }
}
