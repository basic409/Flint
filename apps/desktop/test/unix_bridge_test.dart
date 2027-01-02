import 'dart:async';
import 'dart:io';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/connection_supervisor.dart';
import 'package:flint/ipc/daemon_transport.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/remote_profiles.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flutter_test/flutter_test.dart';

import 'loopback_test_server.dart';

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

DaemonEndpointProfile _profile(String path, {bool enabled = true}) =>
    DaemonEndpointProfile(
      id: 'unix',
      name: '本机',
      kind: DaemonEndpointKind.unixSocket,
      socketPath: path,
      enabled: enabled,
    );

// Only the filesystem and AF_UNIX dial are substituted on Windows. The real
// worker, byte stream, framing and supervision run unchanged on every host.
class _Host extends UnixSocketHost {
  _Host(this.port, {this.isMacOS = false});
  final int port;
  @override
  String get home => '/tmp/';
  @override
  final bool isMacOS;
  final types = <String, FileSystemEntityType>{};
  final resolved = <String, String>{};
  final modes = <String, int>{};
  int starts = 0;

  @override
  FileSystemEntityType type(String path) =>
      types[path] ??
      (path.endsWith('.sock')
          ? FileSystemEntityType.unixDomainSock
          : FileSystemEntityType.directory);
  @override
  int mode(String path) =>
      modes[path] ?? (path.endsWith('.sock') ? 0x180 : 0x1c0);
  @override
  String resolve(String path) => resolved[path] ?? path;
  @override
  Future<ConnectionTask<Socket>> startConnect(String path) {
    if (path != '/tmp/.flint/history.sock') throw StateError('Wrong endpoint');
    starts++;
    return Socket.startConnect(InternetAddress.loopbackIPv4, port);
  }
}

class _LateHost extends _Host {
  _LateHost() : super(0);
  final task = Completer<ConnectionTask<Socket>>();
  @override
  Future<ConnectionTask<Socket>> startConnect(String path) => task.future;
}

class _DeniedHost extends _Host {
  _DeniedHost() : super(0);

  @override
  String resolve(String path) =>
      throw FileSystemException('stat', path, const OSError('access', 13));
}

class _Socket extends Fake implements Socket {
  int destroys = 0;
  @override
  void destroy() => destroys++;
}

Future<DaemonTransport> _bridge(
  void Function(Socket, Map<String, dynamic>) respond, {
  void Function()? onChanged,
  void Function(LoopbackTestServer)? onBound,
}) async {
  final String path;
  final LoopbackTestServer server;
  UnixSocketHost? host;
  if (Platform.isWindows) {
    path = unixEndpointForHome('/tmp');
    server = await LoopbackTestServer.bind(respond);
    host = _Host(server.port);
  } else {
    final root = await Directory('/tmp').createTemp('flint-');
    addTearDown(() => root.delete(recursive: true));
    path = unixEndpointForHome(root.path);
    final dir = await Directory('${root.path}/.flint').create();
    expect((await Process.run('/bin/chmod', ['700', dir.path])).exitCode, 0);
    final listener = await ServerSocket.bind(
      InternetAddress(path, type: InternetAddressType.unix),
      0,
    );
    server = LoopbackTestServer(listener, respond);
    expect((await Process.run('/bin/chmod', ['600', path])).exitCode, 0);
  }
  addTearDown(server.close);
  onBound?.call(server);
  final transport = DaemonTransport(
    _profile(path),
    unixHost: host,
    onChanged: onChanged ?? () {},
    startDaemon: () async =>
        fail('An explicit profile must never launch a daemon'),
  );
  addTearDown(transport.dispose);
  return transport;
}

EventDelta _event(int n) => EventDelta(
  eventId: 'event$n',
  sessionId: '会话',
  taskId: 'task',
  turnId: 'turn',
  sequence: WireU64('$n'),
  timestamp: WireU64('1'),
  payload: const PayloadTextDelta(text: '文'),
);

void main() {
  final path = unixEndpointForHome('/tmp');
  final disconnected = throwsA(isA<PipeDisconnected>());
  final denied = throwsA(isA<DesktopDaemonPermissionDenied>());

  test(
    'profiles and direct opens reject ambiguous paths before dialing',
    () async {
      for (final invalid in [
        '~/.flint/history.sock',
        '/a//b',
        '/a/../b',
        '/a/.',
        '/a/',
        r'/a\b',
        '/a/\x00b',
        '/a/\u202eb',
        '/a/\u2066b',
        '/a/\ud800',
        '/${'汉' * 33}',
      ]) {
        expect(() => validateUnixEndpoint(invalid), throwsFormatException);
        await expectLater(
          DaemonTransport.connectProfile(_profile(invalid)),
          throwsFormatException,
        );
      }
      await expectLater(
        DaemonTransport.connectProfile(_profile(path, enabled: false)),
        throwsFormatException,
      );
      if (Platform.isWindows) {
        await expectLater(
          DaemonTransport.connectProfile(_profile(path)),
          throwsUnsupportedError,
        );
      }
    },
  );

  test('rejects links even above a missing store, wrong types and special mode bits', () async {
    for (final host in [
      _Host(0)
        ..types['/tmp'] = FileSystemEntityType.link
        ..types['/tmp/.flint'] = FileSystemEntityType.notFound,
      _Host(0, isMacOS: true)
        ..types['/tmp'] = FileSystemEntityType.link
        ..resolved['/tmp'] = '/foreign',
      _Host(0)..types['/tmp/.flint'] = FileSystemEntityType.link,
      _Host(0)..resolved['/tmp/.flint'] = '/elsewhere',
      _Host(0)..types[path] = FileSystemEntityType.link,
      _Host(0)..types[path] = FileSystemEntityType.file,
      _Host(0)..resolved[path] = '/elsewhere/history.sock',
      for (final mode in [0x100, 0x181, 0x184, 0x1a0, 0x1c0, 0x580])
        _Host(0)..modes[path] = mode,
      _Host(0)..modes['/tmp/.flint'] = 0x1ed,
    ]) {
      await expectLater(UnixSocketConnection(host).open(path), denied);
      expect(host.starts, 0);
    }
    final missing = _Host(0)..types[path] = FileSystemEntityType.notFound;
    await expectLater(
      UnixSocketConnection(missing).open(path),
      throwsA(isA<DesktopDaemonMissing>()),
    );
    expect(missing.starts, 0);
    expect(const DesktopDaemonMissing().toString(), contains('已启动'));
    expect(const DesktopDaemonPermissionDenied().toString(), contains('权限'));
    expect(const PipeDisconnected().toString(), contains('断开'));
  });

  test('filesystem failures expose a fixed message without the path', () async {
    final host = _DeniedHost();
    await expectLater(
      UnixSocketConnection(host).open(path),
      throwsA(
        isA<DesktopDaemonPermissionDenied>().having(
          (error) => error.toString(),
          'message',
          isNot(contains('/tmp')),
        ),
      ),
    );
    expect(host.starts, 0);
  });

  testWidgets('dial timeout cancels once and discards a late socket', (
    tester,
  ) async {
    final host = _LateHost();
    final socket = _Socket();
    final delivery = Completer<Socket>();
    var cancellations = 0;
    host.task.complete(
      ConnectionTask.fromSocket(delivery.future, () => cancellations++),
    );
    final dial = UnixSocketConnection(host);
    final result = expectLater(dial.open(path), disconnected);
    await tester.pump();
    await tester.pump(ipcIoTimeout);
    await result;
    dial.cancel();
    expect(cancellations, 1);
    delivery.complete(socket);
    await tester.pump();
    expect(socket.destroys, 1);
  });

  test(
    'a cancelled dial and a swapped socket discard late handles before writes',
    () async {
      for (final cancel in [true, false]) {
        final host = _LateHost();
        final dial = UnixSocketConnection(host);
        final result = expectLater(
          dial.open(path),
          cancel ? disconnected : denied,
        );
        if (cancel) {
          dial.cancel();
          await result.timeout(const Duration(seconds: 1));
        } else {
          host.types[path] = FileSystemEntityType.link;
        }
        var cancellations = 0;
        final socket = _Socket();
        host.task.complete(
          ConnectionTask.fromSocket(
            Future.value(socket),
            () => cancellations++,
          ),
        );
        await result;
        await Future<void>.delayed(Duration.zero);
        expect(cancellations, cancel ? 1 : 0);
        expect(socket.destroys, 1);
      }
    },
  );

  test('desktop resolves HOME through the standard macOS /tmp alias', () async {
    final server = await LoopbackTestServer.bind((peer, request) {
      peer.add(testFrame(_catalog));
    });
    addTearDown(server.close);
    final host = _Host(server.port, isMacOS: true)
      ..types['/tmp'] = FileSystemEntityType.link
      ..resolved['/tmp'] = '/private/tmp'
      ..resolved['/tmp/.flint'] = '/private/tmp/.flint'
      ..resolved[path] = '/private$path';
    final pipe = await DaemonTransport.connectProfile(
      DaemonEndpointProfile.local,
      unixHost: host,
    );
    addTearDown(pipe.close);
    const sessions = DesktopCommandSessions();
    expect((await pipe.send(sessions)).toJson(), _catalog.toJson());
    expect(server.requests, [sessions.toJson()]);
    host.types['/tmp/.flint'] = FileSystemEntityType.link;
    await expectLater(
      DaemonTransport.connectProfile(
        DaemonEndpointProfile.local,
        unixHost: host,
      ),
      denied,
    );
    expect(server.connections, 1);
  });

  test(
    'worker handles split replies and rejects invalid lengths and status',
    () async {
      final requests = <Map<String, dynamic>>[];
      final transport = await _bridge((peer, request) {
        requests.add(request);
        final reply = testFrame(_catalog);
        switch (requests.length) {
          case 1:
            peer.add(reply.sublist(0, 2));
            peer.add(reply.sublist(2, 5));
            peer.add(reply.sublist(5));
          case 2:
            peer.add(testHeader(maxIpcFrameBytes + 1));
          case 3:
            peer.add(testFrame(_catalog, status: 2));
          case 4:
            peer.add(testHeader(1));
        }
      });
      const request = DesktopCommandSessions();
      for (var i = 0; i < 4; i++) {
        final pipe = await DaemonTransport.connectProfile(
          transport.profile,
          unixHost: transport.unixHost,
        );
        addTearDown(pipe.close);
        if (i == 0) {
          expect((await pipe.send(request)).toJson(), _catalog.toJson());
        } else {
          await expectLater(pipe.send(request), throwsFormatException);
          expect(pipe.isClosed, isTrue);
          await expectLater(pipe.send(request), disconnected);
        }
        await pipe.close();
      }
      expect(requests, List.filled(4, request.toJson()));
    },
  );

  test('partial EOF resumes at the last accepted cursor', () async {
    final requests = <Map<String, dynamic>>[];
    final transport = await _bridge((peer, request) {
      requests.add(request);
      switch (requests.length) {
        case 1:
        case 4:
          peer.add(testFrame(const HistoryPage(sessionId: '会话', turns: [])));
        case 2:
          peer.add(
            testFrame(EventPage(head: WireU64('1'), events: [_event(1)])),
          );
        case 3:
          peer.add([...testHeader(12), 0, 123]);
          unawaited(peer.close());
        case 5:
          peer.add(
            testFrame(
              EventPage(head: WireU64('2'), events: [_event(1), _event(2)]),
            ),
          );
      }
    });
    const initial = SessionCursor(sessionId: '会话');
    final feed = SessionFeed(
      transport.profile.socketPath!,
      initial,
      openPipe: () => DaemonTransport.connectProfile(
        transport.profile,
        unixHost: transport.unixHost,
      ),
    );
    addTearDown(feed.close);
    var drops = 0;
    var snapshots = 0;
    final accepted = <String>[];
    await feed
        .follow(
          synchronize: (_) => snapshots++,
          disconnected: () => drops++,
          accept: (event) async {
            accepted.add(event.sequence.value);
            if (accepted.length == 2) await feed.close();
          },
        )
        .timeout(const Duration(seconds: 5));
    expect(drops, 1);
    expect(snapshots, 2);
    expect(accepted, ['1', '2']);
    expect(feed.cursor.after!.value, '2');
    final query = const HistoryQuery(sessionId: '会话', limit: 50).toJson();
    final resume = Subscribe(
      cursor: SessionCursor(sessionId: '会话', after: WireU64('1')),
    ).toJson();
    expect(requests, [
      query,
      const Subscribe(cursor: initial).toJson(),
      resume,
      query,
      resume,
    ]);
  });

  test(
    'closing a worker cancels both opening and a silent long poll',
    () async {
      final written = Completer<void>();
      late LoopbackTestServer server;
      final transport = await _bridge(
        (peer, _) => written.complete(),
        onBound: (value) => server = value,
      );
      await expectLater(
        DaemonTransport.connectProfile(
          transport.profile,
          unixHost: transport.unixHost,
          onOpening: (pipe) => unawaited(pipe.close()),
        ),
        disconnected,
      );
      final pipe = await DaemonTransport.connectProfile(
        transport.profile,
        unixHost: transport.unixHost,
      );
      addTearDown(pipe.close);
      final result = expectLater(
        pipe.subscribe(const SessionCursor(sessionId: 'a')),
        disconnected,
      );
      await written.future.timeout(const Duration(seconds: 3));
      await pipe.close();
      await result;
      // The peer's input stream must see EOF well before the 5 s request
      // timeout. Socket.done only observes completion of the output sink.
      for (var i = 0; i < 100 && server.peers.isNotEmpty; i++) {
        await Future<void>.delayed(const Duration(milliseconds: 10));
      }
      expect(server.peers, isEmpty);
    },
  );

  test(
    'closing an opening profile feed leaves the daemon connection active',
    () async {
      final ready = Completer<void>();
      late DaemonTransport transport;
      transport = await _bridge(
        (peer, request) => peer.add(testFrame(_catalog)),
        onChanged: () {
          if (transport.status.phase == ConnectionPhase.connected) {
            ready.complete();
          }
        },
      );
      transport.supervisor.reconnectNow();
      await ready.future.timeout(ipcIoTimeout);
      late SessionFeed feed;
      late HistoryPipe opening;
      feed = SessionFeed(
        HistoryPipe.desktop,
        const SessionCursor(sessionId: 's'),
        openPipe: ({void Function(HistoryPipe)? onOpening}) =>
            transport.openPipe(
              onOpening: (pipe) {
                opening = pipe;
                onOpening?.call(pipe);
                unawaited(feed.close());
                expect(pipe.isClosed, isTrue);
              },
            ),
      );
      addTearDown(feed.close);
      await feed
          .follow(
            synchronize: (_) => fail('Closed feed synchronized'),
            accept: (_) => fail('Closed feed received data'),
            disconnected: () => fail('Closed feed scheduled a retry'),
          )
          .timeout(ipcIoTimeout);
      expect(opening.isClosed, isTrue);
      expect(transport.status.phase, ConnectionPhase.connected);
      expect(
        await transport.command(const DesktopCommandSessions()),
        isA<DesktopReplySessions>(),
      );
    },
  );

  test(
    'a lost acknowledgement triggers backoff and only replays Sessions',
    () async {
      final requests = <Map<String, dynamic>>[];
      final connected = Completer<void>();
      final reconnected = Completer<void>();
      const cancel = DesktopCommandCancel(sessionId: '会话', taskId: 't');
      final delays = <Duration>[];
      late DaemonTransport transport;
      transport = await _bridge(
        (peer, request) {
          requests.add(request);
          if (requests.length == 2) {
            peer.destroy();
          } else {
            peer.add(testFrame(_catalog));
          }
        },
        onChanged: () {
          final status = transport.status;
          if (status.phase == ConnectionPhase.connected) {
            (connected.isCompleted ? reconnected : connected).complete();
          } else if (status.phase == ConnectionPhase.reconnecting) {
            delays.add(status.nextRetryIn);
          }
        },
      );
      transport.supervisor.reconnectNow();
      await connected.future.timeout(const Duration(seconds: 5));
      await expectLater(transport.command(cancel), disconnected);
      await reconnected.future.timeout(const Duration(seconds: 5));
      expect(delays, [const Duration(milliseconds: 500)]);
      expect(requests, [
        const DesktopCommandSessions().toJson(),
        cancel.toJson(),
        const DesktopCommandSessions().toJson(),
      ]);
    },
  );
}
