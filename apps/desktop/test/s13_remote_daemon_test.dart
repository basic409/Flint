import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/remote_profiles.dart';
import 'package:flint/main.dart' show Flint;
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/remote_daemon_panel.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'visual_matchers.dart';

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

class _UnreadableFile extends Fake implements File {
  @override
  Future<String> readAsString({Encoding encoding = utf8}) async {
    throw const FileSystemException('read failed');
  }
}

class _FullDiskFile extends Fake implements File {
  _FullDiskFile(this.partial);

  final File partial;

  @override
  Future<File> create({bool recursive = false, bool exclusive = false}) =>
      partial.create(recursive: recursive, exclusive: exclusive);

  @override
  Future<File> writeAsString(
    String contents, {
    FileMode mode = FileMode.write,
    Encoding encoding = utf8,
    bool flush = false,
  }) async {
    expect(flush, isTrue);
    await partial.writeAsString(contents.substring(0, 1));
    throw const FileSystemException('disk full');
  }

  @override
  Future<FileSystemEntity> delete({bool recursive = false}) => partial.delete();
}

class _ProbeSocket extends Fake implements Socket {
  int destroys = 0;

  @override
  void destroy() => destroys++;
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
        '[::]',
        '::ffff:127.0.0.1',
        '::ffff:192.168.1.1',
        'localhost.',
        'LOCALHOST',
        ' localhost',
        'localhost ',
        '127.0.0.1\t',
        'localhost@127.0.0.1',
        'localhost/path',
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
        _tcp(name: 'a\u200f'),
        _tcp(note: 'a\u0080'),
        _tcp(note: 'a\u202e'),
        _tcp(note: 'a\nb'),
        _tcp(note: 'a' * 257),
        _tcp(name: '密码：'),
        _tcp(note: 'password='),
        _tcp(note: ['-----BEGIN ', 'OPENSSH PRIVATE KEY-----'].join()),
        _tcp(note: 'ssh-ed25519 '),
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
      expect(validateDaemonEndpointProfile(_unix('/${'测' * 32}ab')), isNull);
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
        '/${'a' * 10000}',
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
      expect(
        {...tcp.toJson().keys, ...socket.toJson().keys},
        {'id', 'name', 'kind', 'host', 'port', 'socketPath', 'enabled', 'note'},
      );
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
      'partial write keeps the last file and selection, then retries',
      () async {
        final file = await _testFile();
        final store = await _open(file);
        final dev = _tcp();
        await store.upsert(dev);
        await store.setActive(dev.id);
        final before = await file.readAsBytes();
        final partial = File('${file.path}.partial');
        var notifications = 0;
        store.addListener(() => notifications++);
        await expectLater(
          IOOverrides.runZoned(
            () => store.remove(dev.id),
            createFile: (path) {
              expect(path, endsWith('.tmp'));
              return _FullDiskFile(partial);
            },
          ),
          throwsA(
            isA<FileSystemException>().having(
              (e) => e.message,
              'message',
              'disk full',
            ),
          ),
        );
        expect(await partial.exists(), isFalse);
        expect(await file.readAsBytes(), before);
        expect(notifications, 0);
        expect(store.active, same(dev));
        await store.remove(dev.id);
        expect(store.active, same(_local));
        expect(notifications, 1);
        expect((await _open(file)).profiles, [_local]);
      },
    );

    test(
      'read errors and unsupported versions prevent destructive saves',
      () async {
        final file = await _testFile();
        final content = jsonEncode({
          'version': 2,
          'activeId': 'dev',
          'profiles': [_tcp()],
        });
        await file.writeAsString(content);
        for (final source in [file, _UnreadableFile()]) {
          final store = await _open(source);
          expect(store.warning, isNotNull);
          expect(store.readOnly, isTrue);
          expect(store.active, same(_local));
          await expectLater(store.upsert(_tcp()), throwsFormatException);
          expect(store.profiles, [_local]);
          expect(await file.readAsString(), content);
        }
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
    for (final delayed in [false, true]) {
      testWidgets(
        'window disposal, edit and deletion cancel probe tasks (delayed start: $delayed)',
        (tester) async {
          for (final change in ['dispose', 'edit', 'delete']) {
            final store = DaemonProfileStore.memory();
            final profile = _tcp(host: 'localhost');
            await store.upsert(profile);
            final start = Completer<ConnectionTask<Socket>>();
            final delivery = Completer<Socket>();
            final socket = _ProbeSocket();
            var cancellations = 0;
            final task = ConnectionTask.fromSocket(
              delivery.future,
              () => cancellations++,
            );
            if (!delayed) start.complete(task);
            var completed = false;
            final check = IOOverrides.runZoned(
              () => store.probe(profile.id).then((_) => completed = true),
              socketStartConnect:
                  (host, port, {sourceAddress, sourcePort = 0}) {
                    expect(host, InternetAddress.loopbackIPv4);
                    return start.future;
                  },
            );
            await tester.pump();
            expect(
              store.healthFor(profile.id).state,
              DaemonHealthState.checking,
            );
            switch (change) {
              case 'dispose':
                store.dispose();
              case 'edit':
                await store.upsert(_tcp(port: 9002));
              case 'delete':
                await store.remove(profile.id);
            }
            await tester.pump();
            expect(completed, isTrue, reason: change);
            await check;
            if (delayed) start.complete(task);
            delivery.complete(socket);
            await tester.pump();
            expect(cancellations, 1);
            expect(socket.destroys, 1);
            if (change != 'dispose') {
              expect(
                store.healthFor(profile.id).state,
                DaemonHealthState.untested,
              );
              store.dispose();
            }
          }
          // No time advance. The binding also checks for orphaned deadlines.
        },
      );
    }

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

    for (final delayedStart in [false, true]) {
      test(
        'timeout cancels the task and destroys a late socket (delayed start: $delayedStart)',
        () async {
          final start = Completer<ConnectionTask<Socket>>();
          final delivery = Completer<Socket>();
          var cancellations = 0;
          final task = ConnectionTask.fromSocket(
            delivery.future,
            () => cancellations++,
          );
          if (!delayedStart) start.complete(task);
          final result = await IOOverrides.runZoned(
            () => probeDaemonProfile(
              _tcp(host: 'localhost'),
              timeout: const Duration(milliseconds: 10),
            ),
            socketStartConnect: (host, port, {sourceAddress, sourcePort = 0}) {
              expect(host, InternetAddress.loopbackIPv4);
              return start.future;
            },
          );
          expect(result.state, DaemonHealthState.timedOut);
          if (delayedStart) start.complete(task);
          final socket = _ProbeSocket();
          delivery.complete(socket);
          await Future<void>.delayed(Duration.zero);
          expect(cancellations, 1);
          expect(socket.destroys, 1);
        },
      );
    }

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
        // Probes enforce the same private socket mode as a live connection.
        expect(
          (await Process.run('/bin/chmod', ['660', file.path])).exitCode,
          0,
        );
        final insecure = await probeDaemonProfile(_unix(file.path));
        expect(insecure.state, DaemonHealthState.unreachable);
        expect(insecure.reason, contains('访问权限'));
        expect(
          (await Process.run('/bin/chmod', ['600', file.path])).exitCode,
          0,
        );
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
      'switching profiles isolates results and stale clicks are ignored',
      () async {
        final checks = <String, Completer<DaemonHealth>>{};
        final store = DaemonProfileStore.memory(
          probe: (p) => (checks[p.id] = Completer<DaemonHealth>()).future,
        );
        final dev = _tcp();
        await store.upsert(dev);
        final first = store.probe(_local.id);
        await store.setActive(dev.id);
        final second = store.probe(dev.id);
        const latest = DaemonHealth(DaemonHealthState.reachable, latencyMs: 3);
        checks[dev.id]!.complete(latest);
        await second;
        checks[_local.id]!.complete(
          const DaemonHealth(DaemonHealthState.unreachable),
        );
        await first;
        expect(store.healthFor(store.active.id), same(latest));
        await store.remove(dev.id);
        await store.probe(dev.id);
        expect(store.healthFor(dev.id).state, DaemonHealthState.untested);
        final last = store.probe(_local.id);
        final pending = checks[_local.id]!;
        store.dispose();
        pending.complete(latest);
        await last;
        await store.probe(_local.id);
        expect(checks[_local.id], same(pending));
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

  testWidgets('desktop window owns the profile store until unmount', (
    tester,
  ) async {
    final store = DaemonProfileStore.memory();
    await tester.pumpWidget(Flint(desktop: true, createProfiles: () => store));
    expect(
      tester.widget<FlintShell>(find.byType(FlintShell)).profiles,
      same(store),
    );
    await tester.pumpWidget(const SizedBox.shrink());
    expect(() => store.addListener(() {}), throwsFlutterError);
  });

  testWidgets(
    'unreadable settings disable edits but keep local checks available',
    (tester) async {
      final store = DaemonProfileStore(file: _UnreadableFile());
      addTearDown(store.dispose);
      await store.ready;
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: Scaffold(body: RemoteDaemonPanel(store: store)),
        ),
      );
      expect(find.text(store.warning!), findsOneWidget);
      final buttons = tester.widgetList<FlintButton>(find.byType(FlintButton));
      expect(buttons.singleWhere((b) => b.label == '新增连接').onPressed, isNull);
      expect(
        buttons.singleWhere((b) => b.label == '检测连通性').onPressed,
        isNotNull,
      );
    },
  );

  testWidgets('profiles and manual probe results stay in connection settings', (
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

    expect(find.textContaining('本机内置服务'), findsNothing);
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
        matching: find.text('连接与远端服务'),
      ),
      findsOneWidget,
    );
    await tester.enterText(search, '');
    await tester.pumpAndSettle();
    await tap('连接与远端服务');
    expect(find.text('当前连接 · 本机内置服务'), findsOneWidget);
    _expectFlatControls(tester, find.byType(FlintSettings));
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
    expect(find.textContaining('开发机'), findsNothing);
    expect(find.textContaining('检测中'), findsNothing);
    probe.complete(
      const DaemonHealth(DaemonHealthState.reachable, latencyMs: 7),
    );
    await tester.pumpAndSettle();
    expect(find.textContaining('可达 · 7 ms'), findsNothing);
    await tap('设置');
    await tap('连接与远端服务');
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
    expect(find.text('当前连接 · 本机内置服务'), findsOneWidget);
    await tap('返回应用');
    expect(find.textContaining('本机内置服务'), findsNothing);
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
        _expectFlatControls(tester, find.byType(RemoteDaemonPanel));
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
        _expectFlatControls(tester, find.byType(RemoteDaemonPanel));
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

void _expectFlatControls(WidgetTester tester, Finder panel) {
  final elements = find.descendant(
    of: panel,
    matching: find.byWidgetPredicate((_) => true),
  );
  final widgets = tester.widgetList<Widget>(elements);
  void neutral(Color? color) {
    if (color == null) return;
    expect(color, isCoolNeutral);
  }

  expect(widgets.whereType<Text>(), isNotEmpty);
  expect(widgets.where((w) => w is Material || w is DecoratedBox), isNotEmpty);
  for (final widget in widgets) {
    if (widget is Material) {
      expect(widget.elevation, 0);
      neutral(widget.color);
    } else if (widget is DecoratedBox && widget.decoration is BoxDecoration) {
      final box = widget.decoration as BoxDecoration;
      expect(box.boxShadow, anyOf(isNull, isEmpty));
      expect(box.gradient, isNull);
      neutral(box.color);
    } else if (widget is MouseRegion) {
      expect(widget.cursor, isDesktopCursor);
    } else if (widget is Text) {
      neutral(widget.style?.color);
    }
  }
}
