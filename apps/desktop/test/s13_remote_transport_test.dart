import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/connection_supervisor.dart';
import 'package:flint/ipc/daemon_transport.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/loopback_tcp_pipe.dart';
import 'package:flint/ipc/remote_profiles.dart';
import 'package:flint/ui/remote_daemon_panel.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _catalog = DesktopReplySessions(
  sessions: [],
  settings: DesktopSettings(
    providers: [],
    models: [],
    routing: RoleRouting(),
    leftWidth: 240,
    rightWidth: 340,
  ),
);
const _sessions = DesktopCommandSessions();
const _cancel = DesktopCommandCancel(sessionId: '会话', taskId: 'task');
const _timeout = Duration(seconds: 3);

DaemonEndpointProfile _profile(
  int port, {
  String host = '127.0.0.1',
  String id = 'dev',
  String name = '开发机',
  bool enabled = true,
}) => DaemonEndpointProfile(
  id: id,
  name: name,
  kind: DaemonEndpointKind.loopbackTcp,
  host: host,
  port: port,
  enabled: enabled,
);

Uint8List _header(int length) =>
    (ByteData(4)..setUint32(0, length, Endian.big)).buffer.asUint8List();

List<int> _frame(Object reply, {int status = 0}) {
  final body = utf8.encode(jsonEncode(reply));
  return [..._header(body.length + 1), status, ...body];
}

// Decode requests independently of the client, including multiple requests
// arriving in a single read. Requests carry no response status byte.
class _Server {
  _Server(this.listener, this.respond) {
    listener.listen((peer) {
      connections++;
      peers.add(peer);
      final buffer = <int>[];
      peer.listen(
        (chunk) {
          buffer.addAll(chunk);
          while (buffer.length >= 4) {
            final length = ByteData.sublistView(
              Uint8List.fromList(buffer.sublist(0, 4)),
            ).getUint32(0, Endian.big);
            expect(length, inInclusiveRange(1, 400 * 1024));
            if (buffer.length < length + 4) return;
            final request = jsonDecode(
              utf8.decode(buffer.sublist(4, length + 4)),
            ) as Map<String, dynamic>;
            buffer.removeRange(0, length + 4);
            requests.add(request);
            respond(peer, request);
          }
        },
        onDone: () {
          peers.remove(peer);
          peer.destroy();
        },
      );
    });
  }

  final ServerSocket listener;
  final void Function(Socket, Map<String, dynamic>) respond;
  final requests = <Map<String, dynamic>>[];
  final peers = <Socket>{};
  int connections = 0;
  int get port => listener.port;

  static Future<_Server> bind(
    void Function(Socket, Map<String, dynamic>) respond,
  ) async => _Server(
    await ServerSocket.bind(InternetAddress.loopbackIPv4, 0),
    respond,
  );

  Future<void> close() async {
    await listener.close();
    for (final peer in peers) {
      peer.destroy();
    }
  }
}

class _LateSocket extends Fake implements Socket {
  int destroys = 0;

  @override
  void destroy() => destroys++;
}

void main() {
  test(
    'profile teardown cancels an opening task and destroys late sockets',
    () async {
      for (final delayedStart in [false, true]) {
        final start = Completer<ConnectionTask<Socket>>();
        final delivery = Completer<Socket>();
        var cancellations = 0;
        final task = ConnectionTask.fromSocket(
          delivery.future,
          () => cancellations++,
        );
        final socket = _LateSocket();
        if (!delayedStart) start.complete(task);
        final states = <ConnectionPhase>[];
        late final DaemonTransport transport;
        transport = DaemonTransport(
          _profile(1234, host: 'localhost'),
          onChanged: () => states.add(transport.status.phase),
        );
        await IOOverrides.runZoned(
          () async {
            transport.supervisor.reconnectNow();
            await Future<void>.delayed(Duration.zero);
            transport.dispose();
            if (delayedStart) start.complete(task);
            delivery.complete(socket);
            await Future<void>.delayed(Duration.zero);
          },
          socketStartConnect: (host, port, {sourceAddress, sourcePort = 0}) {
            expect(host, InternetAddress.loopbackIPv4);
            return start.future;
          },
        );
        expect(cancellations, 1);
        expect(socket.destroys, 1);
        expect(states, [ConnectionPhase.connecting]);
      }
    },
  );

  test(
    'invalid, disabled and non-loopback profiles never start a socket',
    () async {
      var starts = 0;
      await IOOverrides.runZoned(
        () async {
          for (final profile in [
            _profile(1234, host: '192.0.2.1'),
            _profile(1234, host: '127.0.0.2'),
            _profile(1234, host: 'localhost.'),
            _profile(1234, host: '::ffff:127.0.0.1'),
            _profile(0),
            _profile(65536),
            _profile(1234, enabled: false),
            DaemonEndpointProfile.local,
          ]) {
            await expectLater(
              LoopbackTcpPipe.connect(profile),
              throwsFormatException,
            );
          }
        },
        socketStartConnect: (host, port, {sourceAddress, sourcePort = 0}) {
          starts++;
          throw const SocketException('unexpected connection');
        },
      );
      expect(starts, 0);
      expect(
        loopbackAddressFor(_profile(1234, host: 'localhost')),
        InternetAddress.loopbackIPv4,
      );
      expect(
        loopbackAddressFor(_profile(1234, host: '::1')),
        InternetAddress.loopbackIPv6,
      );
    },
  );

  test('big-endian FIFO frames survive split headers, split UTF-8 and coalesced replies', () async {
    final ready = Completer<Socket>();
    var count = 0;
    final server = await _Server.bind((peer, request) {
      if (++count == 4) ready.complete(peer);
      if (count == 5) peer.add(_frame(const DesktopReplyAccepted()));
    });
    addTearDown(server.close);
    final pipe = await DaemonTransport.connectProfile(
      _profile(server.port, host: 'localhost'),
    );
    addTearDown(pipe.close);
    expect(pipe, isA<LoopbackTcpPipe>());
    final history = pipe.page('会话');
    final rejected = expectLater(
      pipe.send(_cancel),
      throwsA(isA<BackendErrorRejected>()),
    );
    final catalog = pipe.send(_sessions);
    final events = pipe.subscribe(const SessionCursor(sessionId: '会话'));
    final peer = await ready.future.timeout(_timeout);
    expect(server.requests, [
      const HistoryQuery(sessionId: '会话', limit: 50).toJson(),
      _cancel.toJson(),
      _sessions.toJson(),
      const Subscribe(cursor: SessionCursor(sessionId: '会话')).toJson(),
    ]);

    final first = _frame(const HistoryPage(sessionId: '会话', turns: []));
    final split = first.indexOf(utf8.encode('会').first) + 1;
    peer.add(first.sublist(0, 2));
    await peer.flush();
    await Future<void>.delayed(const Duration(milliseconds: 10));
    peer.add(first.sublist(2, split));
    await peer.flush();
    await Future<void>.delayed(const Duration(milliseconds: 10));
    peer.add([
      ...first.sublist(split),
      ..._frame(const BackendErrorRejected(reason: '操作已失效'), status: 1),
      ..._frame(_catalog),
      ..._frame(EventPage(head: WireU64('0'), events: const [])),
    ]);
    expect((await history).sessionId, '会话');
    await rejected;
    expect(await catalog, isA<DesktopReplySessions>());
    expect((await events).head.value, '0');
    expect(await pipe.send(_cancel), isA<DesktopReplyAccepted>());
    expect(server.connections, 1);
  });

  test(
    'out-of-range lengths and invalid responses close the whole queue',
    () async {
      for (final frame in [
        _header(0),
        _header(1),
        _header(16 * 1024 * 1024 + 1),
        _frame(_catalog, status: 2),
        [..._header(2), 0, 255],
      ]) {
        final server = await _Server.bind((peer, request) {
          if (request['type'] == 'Cancel') peer.add(frame);
        });
        addTearDown(server.close);
        final pipe = await LoopbackTcpPipe.connect(_profile(server.port));
        addTearDown(pipe.close);
        await Future.wait([
          expectLater(pipe.send(_sessions), throwsFormatException),
          expectLater(pipe.send(_cancel), throwsA(isA<PipeDisconnected>())),
        ]).timeout(_timeout);
        expect(pipe.isClosed, isTrue);
        await expectLater(
          pipe.send(_sessions),
          throwsA(isA<PipeDisconnected>()),
        );
      }
    },
  );

  test('partial EOF fails every pending request, reconnects and never replays a mutation', () async {
    final server = await _Server.bind((peer, request) {
      switch (request['type']) {
        case 'Sessions':
          peer.add(_frame(_catalog));
        case 'Cancel':
          peer.add([0, 0, 0, 12, 0]);
        case 'PromptTemplates':
          unawaited(peer.close());
      }
    });
    addTearDown(server.close);
    final first = Completer<void>();
    final second = Completer<void>();
    final states = <ConnectionPhase>[];
    late final DaemonTransport transport;
    transport = DaemonTransport(
      _profile(server.port),
      onChanged: () {
        final phase = transport.status.phase;
        states.add(phase);
        if (phase == ConnectionPhase.connected) {
          (first.isCompleted ? second : first).complete();
        }
      },
    );
    addTearDown(transport.dispose);
    transport.supervisor.reconnectNow();
    await first.future.timeout(_timeout);
    final review = await DesktopReviewSession.open(
      openPipe: transport.openPipe,
    );
    addTearDown(review.close);
    await review.send(_sessions);
    await review.send(_sessions);
    expect(server.connections, 2);
    final lost = throwsA(isA<PipeDisconnected>());
    await Future.wait([
      expectLater(transport.command(_cancel), lost),
      expectLater(
        transport.command(const DesktopCommandPromptTemplates()),
        lost,
      ),
    ]).timeout(_timeout);
    expect(transport.status.nextRetryIn, const Duration(milliseconds: 500));
    await expectLater(review.send(_sessions), lost);
    await second.future.timeout(_timeout);
    expect(states, [
      ConnectionPhase.connecting,
      ConnectionPhase.connected,
      ConnectionPhase.reconnecting,
      ConnectionPhase.connecting,
      ConnectionPhase.connected,
    ]);
    expect(server.connections, 3);
    expect(server.requests.map((r) => r['type']), [
      'Sessions',
      'Sessions',
      'Sessions',
      'Cancel',
      'PromptTemplates',
      'Sessions',
    ]);
  });

  testWidgets(
    'backoff caps at eight seconds, manual retry supersedes old attempts',
    (tester) async {
      var calls = 0;
      final pending = Completer<void>();
      final supervisor = ConnectionSupervisor(
        connect: () async {
          calls++;
          if (calls <= 6) throw const PipeDisconnected();
          if (calls == 7) await pending.future;
        },
        disconnect: () {},
        shouldRetry: (e) => e is PipeDisconnected,
        onChanged: () {},
      );
      addTearDown(supervisor.dispose);
      supervisor.reconnectNow();
      expect(supervisor.status.phase, ConnectionPhase.connecting);
      await tester.pump();
      for (final (index, ms) in [500, 1000, 2000, 4000, 8000, 8000].indexed) {
        expect(supervisor.status.phase, ConnectionPhase.reconnecting);
        expect(supervisor.status.attempt, index + 1);
        expect(supervisor.status.nextRetryIn, Duration(milliseconds: ms));
        if (index < 5) await tester.pump(Duration(milliseconds: ms));
      }
      supervisor.reconnectNow();
      expect(calls, 7);
      supervisor.reconnectNow();
      await tester.pump();
      pending.completeError(const PipeDisconnected());
      await tester.pump(const Duration(seconds: 10));
      expect(calls, 8);
      expect(supervisor.status.phase, ConnectionPhase.connected);
      supervisor.connectionLost(const PipeDisconnected());
      expect(supervisor.status.attempt, 1);
      supervisor.dispose();
      await tester.pump(const Duration(seconds: 1));
      expect(calls, 8);
    },
  );

  testWidgets(
    'active profile routes real desktop traffic and cancels stale retries',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1220, 840));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      final catalog = DesktopReplySessions(
        settings: _catalog.settings,
        sessions: [
          ChatSession(sessionId: 'same', label: '回环会话', after: WireU64('0')),
        ],
      );
      void respond(Socket peer, Map<String, dynamic> request) {
        if (request.containsKey('cursor')) return; // Hold the long poll open.
        if (request.containsKey('session_id') && !request.containsKey('type')) {
          peer.add(_frame(const HistoryPage(sessionId: 'same', turns: [])));
          return;
        }
        peer.add(
          _frame(
            request['type'] == 'Sessions'
                ? catalog
                : const DesktopReplyPromptTemplates(templates: []),
          ),
        );
      }

      final a = (await tester.runAsync(() => _Server.bind(respond)))!;
      final b = (await tester.runAsync(() => _Server.bind(respond)))!;
      addTearDown(a.close);
      addTearDown(b.close);
      final store = DaemonProfileStore.memory();
      addTearDown(store.dispose);
      await store.upsert(_profile(a.port));
      await store.upsert(_profile(b.port, id: 'build', name: '构建机'));
      await store.setActive('dev');
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: FlintShell(profiles: store, dark: false, onToggleTheme: () {}),
        ),
      );

      Future<void> until(bool Function() ready) async {
        for (var i = 0; i < 100; i++) {
          await tester.pump();
          if (ready()) return;
          await tester.runAsync(
            () => Future<void>.delayed(const Duration(milliseconds: 10)),
          );
        }
        fail('Timed out waiting for loopback I/O');
      }

      await until(() => a.requests.length == 2);
      expect(find.text('远端 · 开发机（已连接）'), findsOneWidget);
      expect(a.requests.map((r) => r['type']), ['Sessions', 'PromptTemplates']);
      await tester.tap(find.byType(DaemonConnectionPill));
      await tester.pumpAndSettle();
      expect(find.text('连接管理'), findsOneWidget);
      await tester.tap(find.text('返回应用'));
      await tester.pumpAndSettle();

      await tester.tap(find.text('回环会话'));
      await until(() => a.requests.any((r) => r.containsKey('cursor')));
      expect(a.peers, hasLength(2));
      expect(a.requests.where((r) => r['session_id'] == 'same'), isNotEmpty);
      await store.setActive('build');
      await until(() => b.requests.length == 2 && a.peers.isEmpty);
      expect(find.text('远端 · 构建机（已连接）'), findsOneWidget);
      expect(find.text('新对话'), findsWidgets);
      b.peers.single.destroy();
      await until(() => find.text('远端 · 构建机（正在重连…）').evaluate().isNotEmpty);
      await tester.tap(find.byType(DaemonConnectionPill));
      await until(
        () =>
            b.connections == 2 &&
            find.text('远端 · 构建机（已连接）').evaluate().isNotEmpty,
      );
      b.peers.last.destroy();
      await until(() => find.text('远端 · 构建机（正在重连…）').evaluate().isNotEmpty);
      await store.setActive('dev');
      await until(
        () =>
            a.connections == 3 &&
            find.text('远端 · 开发机（已连接）').evaluate().isNotEmpty,
      );
      await tester.pump(const Duration(seconds: 10));
      await tester.pumpWidget(const SizedBox.shrink());
      await until(() => a.peers.isEmpty);
      expect(b.connections, 2);
    },
  );

  for (final brightness in Brightness.values) {
    testWidgets(
      'quiet local default and flat neutral live status in $brightness',
      (tester) async {
        final store = DaemonProfileStore.memory();
        addTearDown(store.dispose);
        await store.upsert(_profile(1234));
        var reject = false;
        await tester.pumpWidget(
          MaterialApp(
            theme: buildFlintTheme(brightness),
            home: FlintShell(
              profiles: store,
              dark: brightness == Brightness.dark,
              onToggleTheme: () {},
              command: (command) async {
                if (reject) throw const BackendErrorRejected(reason: '服务不可用');
                return _catalog;
              },
            ),
          ),
        );
        await tester.pumpAndSettle();
        final pill = find.byType(DaemonConnectionPill);
        expect(pill, findsNothing);
        final inspector = find.byKey(const ValueKey('inspector-toggle'));
        final rightEdge = tester.getTopRight(inspector).dx;
        reject = true;
        await store.setActive('dev');
        await tester.pumpAndSettle();
        expect(
          find.descendant(of: pill, matching: find.textContaining('已断开')),
          findsOneWidget,
        );
        reject = false;
        await tester.tap(find.text('重试连接'));
        await tester.pumpAndSettle();
        expect(
          find.descendant(of: pill, matching: find.textContaining('已连接')),
          findsOneWidget,
        );
        expect(tester.getTopRight(inspector).dx, rightEdge);
        final widgets = tester.widgetList<Widget>(
          find.descendant(
            of: pill,
            matching: find.byWidgetPredicate((_) => true),
          ),
        );
        expect(widgets.whereType<Material>(), isNotEmpty);
        void neutral(Color? color) {
          if (color == null) return;
          expect(color.r, color.g);
          expect(color.g, color.b);
        }

        for (final widget in widgets) {
          if (widget is Material) {
            expect(widget.elevation, 0);
            neutral(widget.color);
          } else if (widget is DecoratedBox &&
              widget.decoration is BoxDecoration) {
            final box = widget.decoration as BoxDecoration;
            expect(box.boxShadow, anyOf(isNull, isEmpty));
            expect(box.gradient, isNull);
            neutral(box.color);
          } else if (widget is MouseRegion) {
            expect(widget.cursor, isNot(SystemMouseCursors.forbidden));
          } else if (widget is Text) {
            neutral(widget.style?.color);
          }
        }
        await store.upsert(_profile(1234, name: '开发机' * 20));
        await tester.pumpAndSettle();
        expect(find.textContaining('已连接 · 远端'), findsOneWidget);
        expect(tester.getTopRight(inspector).dx, rightEdge);
        await store.setActive('local');
        await tester.pumpAndSettle();
        expect(pill, findsNothing);
      },
    );
  }
}
