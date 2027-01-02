import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/connection_supervisor.dart';
import 'package:flint/ipc/daemon_transport.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/loopback_tcp_pipe.dart';
import 'package:flint/ipc/remote_profiles.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/git_panel.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/remote_daemon_panel.dart';
import 'package:flint/ui/shell.dart';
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

class _LateSocket extends Fake implements Socket {
  int destroys = 0;

  @override
  void destroy() => destroys++;
}

final class _TestPipe extends HistoryPipe {
  _TestPipe({this.closing});

  final Completer<void>? closing;
  int requests = 0;

  @override
  Future<T> request<T>(Object message) async {
    requests++;
    throw const PipeDisconnected();
  }

  @override
  Future<void> closeTransport() async {
    await closing?.future;
  }
}

void main() {
  testWidgets('closing an opening pipe ends the wait before socket delivery', (
    tester,
  ) async {
    final start = Completer<ConnectionTask<Socket>>();
    final delivery = Completer<Socket>();
    final socket = _LateSocket();
    var cancellations = 0;
    late HistoryPipe opening;
    final result = IOOverrides.runZoned(
      () => LoopbackTcpPipe.connect(
        _profile(1234, host: '::1'),
        onOpening: (pipe) => opening = pipe,
      ),
      socketStartConnect: (host, port, {sourceAddress, sourcePort = 0}) {
        expect(host, InternetAddress.loopbackIPv6);
        return start.future;
      },
    );
    var finished = false;
    final checked = expectLater(
      result,
      throwsA(isA<PipeDisconnected>()),
    ).then((_) => finished = true);
    await opening.close();
    await tester.pump();
    expect(finished, isTrue);
    await checked;
    start.complete(
      ConnectionTask.fromSocket(delivery.future, () => cancellations++),
    );
    delivery.complete(socket);
    await tester.pump();
    expect(cancellations, 1);
    expect(socket.destroys, 1);
  });

  test(
    'a pipe closed by its owner before dialing never starts a socket',
    () async {
      var starts = 0;
      await IOOverrides.runZoned(
        () => expectLater(
          LoopbackTcpPipe.connect(
            _profile(1234),
            onOpening: (pipe) => unawaited(pipe.close()),
          ),
          throwsA(isA<PipeDisconnected>()),
        ),
        socketStartConnect: (host, port, {sourceAddress, sourcePort = 0}) {
          starts++;
          throw const SocketException('unexpected connection');
        },
      );
      expect(starts, 0);
    },
  );

  testWidgets('opening deadline cancels the task and handles a late error', (
    tester,
  ) async {
    final delivery = Completer<Socket>();
    var cancellations = 0;
    final task = ConnectionTask.fromSocket(
      delivery.future,
      () => cancellations++,
    );
    final opening = IOOverrides.runZoned(
      () => LoopbackTcpPipe.connect(_profile(1234)),
      socketStartConnect: (host, port, {sourceAddress, sourcePort = 0}) async =>
          task,
    );
    final failed = expectLater(opening, throwsA(isA<PipeDisconnected>()));
    await tester.pump();
    await tester.pump(const Duration(seconds: 5));
    expect(cancellations, 1);
    await failed;
    delivery.completeError(const SocketException('cancelled'));
    await tester.pump();
    expect(tester.takeException(), isNull);
  });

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

  testWidgets('invalid destinations never dial, dispatch or schedule retries', (
    tester,
  ) async {
    var calls = 0;
    Future<DesktopReply> dispatch(DesktopCommand command) async {
      calls++;
      return _catalog;
    }

    for (final profile in [
      for (final host in [
        '0.0.0.0',
        '192.0.2.1',
        '127.1',
        '127.0.0.1:80',
        'localhost.',
        'localhost\u0000',
        'localhost.example',
        '::ffff:127.0.0.1',
        '::1%1',
        '[::1]',
      ])
        _profile(1234, host: host),
      _profile(0),
      _profile(65536),
      _profile(1234, enabled: false),
    ]) {
      for (final override in [false, true]) {
        final transport = DaemonTransport(
          profile,
          commandOverride: override ? dispatch : null,
          onChanged: () {},
        );
        IOOverrides.runZoned(
          transport.supervisor.reconnectNow,
          socketStartConnect: (host, port, {sourceAddress, sourcePort = 0}) {
            calls++;
            throw const SocketException('unexpected connection');
          },
        );
        await tester.pump();
        expect(transport.status.phase, ConnectionPhase.disconnected);
        expect(transport.status.reason, isA<FormatException>());
        expect(transport.status.nextRetryIn, Duration.zero);
        transport.dispose();
      }
    }
    expect(calls, 0);
  });

  testWidgets('disposal during a retry cancels the dial and its deadline', (
    tester,
  ) async {
    final delivery = Completer<Socket>();
    final socket = _LateSocket();
    final dials = <(Object, int)>[];
    var cancellations = 0;
    var notifications = 0;
    final transport = DaemonTransport(
      _profile(65535, host: '::1'),
      onChanged: () => notifications++,
    );
    await IOOverrides.runZoned(
      () async {
        transport.supervisor.reconnectNow();
        await tester.pump();
        expect(transport.status.nextRetryIn, const Duration(milliseconds: 500));
        await tester.pump(const Duration(milliseconds: 499));
        expect(dials, hasLength(1));
        await tester.pump(const Duration(milliseconds: 1));
        expect(dials, hasLength(2));
        expect(transport.status.nextRetryIn, const Duration(seconds: 1));
        await tester.pump(const Duration(milliseconds: 999));
        expect(dials, hasLength(2));
        await tester.pump(const Duration(milliseconds: 1));
        expect(transport.status.phase, ConnectionPhase.connecting);
        expect(dials, hasLength(3));
        final last = notifications;
        transport.dispose();
        transport.dispose();
        transport.supervisor.reconnectNow();
        expect(cancellations, 1);
        delivery.complete(socket);
        await tester.pump();
        expect(socket.destroys, 1);
        expect(notifications, last);
        expect(dials, List.filled(3, (InternetAddress.loopbackIPv6, 65535)));
      },
      socketStartConnect: (host, port, {sourceAddress, sourcePort = 0}) async {
        dials.add((host, port));
        if (dials.length <= 2) throw const SocketException('closed');
        return ConnectionTask.fromSocket(
          delivery.future,
          () => cancellations++,
        );
      },
    );
  });

  test('big-endian FIFO frames survive split headers, split UTF-8 and coalesced replies', () async {
    final ready = Completer<Socket>();
    var count = 0;
    final server = await LoopbackTestServer.bind((peer, request) {
      if (++count == 4) ready.complete(peer);
      if (count == 5) peer.add(testFrame(const DesktopReplyAccepted()));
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

    final first = testFrame(const HistoryPage(sessionId: '会话', turns: []));
    final split = first.indexOf(utf8.encode('会').first) + 1;
    peer.add(first.sublist(0, 2));
    await peer.flush();
    await Future<void>.delayed(const Duration(milliseconds: 10));
    peer.add(first.sublist(2, split));
    await peer.flush();
    await Future<void>.delayed(const Duration(milliseconds: 10));
    peer.add([
      ...first.sublist(split),
      ...testFrame(const BackendErrorRejected(reason: '操作已失效'), status: 1),
      ...testFrame(_catalog),
      ...testFrame(EventPage(head: WireU64('0'), events: const [])),
    ]);
    expect((await history).sessionId, '会话');
    await rejected;
    expect(await catalog, isA<DesktopReplySessions>());
    expect((await events).head.value, '0');
    expect(await pipe.send(_cancel), isA<DesktopReplyAccepted>());
    expect(server.connections, 1);
  });

  test('frame bounds include the status byte and allow exactly 16 MiB', () {
    const limit = 16 * 1024 * 1024;
    expect(() => historyFrameLength(Uint8List(3)), throwsFormatException);
    expect(() => historyFrameLength(Uint8List(5)), throwsFormatException);
    expect(historyFrameLength(testHeader(2)), 2);
    expect(historyFrameLength(testHeader(limit)), limit);
    for (final length in [0, 1, limit + 1, 0xffffffff]) {
      expect(
        () => historyFrameLength(testHeader(length)),
        throwsFormatException,
      );
    }
  });

  test(
    'out-of-range lengths and invalid responses close the whole queue',
    () async {
      for (final frame in [
        testHeader(0),
        testHeader(1),
        testHeader(16 * 1024 * 1024 + 1),
        testHeader(0xffffffff),
        testFrame(_catalog, status: 2),
        [...testHeader(2), 0, 255],
      ]) {
        final server = await LoopbackTestServer.bind((peer, request) {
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
    final server = await LoopbackTestServer.bind((peer, request) {
      switch (request['type']) {
        case 'Sessions':
          peer.add(testFrame(_catalog));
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
    // Latency resets before the disconnected frame is rendered. A listener
    // must not be able to issue a mutation on a fresh, unsupervised socket.
    late Future<List<void>> duringTeardown;
    transport.latencyMs.addListener(() {
      if (transport.latencyMs.value == null) {
        duringTeardown = Future.wait([
          expectLater(transport.command(_cancel), lost),
          expectLater(transport.openPipe(), lost),
        ]);
      }
    });
    await Future.wait([
      expectLater(transport.command(_cancel), lost),
      expectLater(
        transport.command(const DesktopCommandPromptTemplates()),
        lost,
      ),
    ]).timeout(_timeout);
    expect(transport.status.nextRetryIn, const Duration(milliseconds: 500));
    await duringTeardown.timeout(_timeout);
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

  testWidgets('local bootstrap starts once and automatic retries only read', (
    tester,
  ) async {
    var starts = 0;
    final commands = <DesktopCommand>[];
    final transport = DaemonTransport(
      DaemonEndpointProfile.local,
      commandOverride: (command) async {
        commands.add(command);
        if (commands.length != 3) throw const DesktopDaemonMissing();
        return _catalog;
      },
      startDaemon: () async => starts++,
      onChanged: () {},
    );
    addTearDown(transport.dispose);
    transport.supervisor.reconnectNow();
    await tester.pump();
    expect(starts, 1);
    await tester.pump(const Duration(milliseconds: 100));
    expect(
      transport.status.phase,
      ConnectionPhase.connected,
      reason: transport.status.reason?.toString(),
    );
    expect(commands, hasLength(3));
    transport.supervisor.connectionLost(const PipeDisconnected());
    await tester.pump(const Duration(milliseconds: 500));
    expect(commands, hasLength(4));
    expect(commands, everyElement(isA<DesktopCommandSessions>()));
    expect(starts, 1);
    expect(transport.status.reason, isA<DesktopDaemonMissing>());
  });

  testWidgets('disposal cancels the local startup poll immediately', (
    tester,
  ) async {
    var starts = 0;
    final transport = DaemonTransport(
      DaemonEndpointProfile.local,
      commandOverride: (_) async => throw const DesktopDaemonMissing(),
      startDaemon: () async => starts++,
      onChanged: () {},
    );
    transport.supervisor.reconnectNow();
    await tester.pump();
    expect(starts, 1);
    transport.dispose();
    // Leave fake time at zero so the binding detects any outstanding timer.
    await tester.pump();
  });

  testWidgets('permission errors and remote failures never start a daemon', (
    tester,
  ) async {
    for (final (profile, error) in [
      (DaemonEndpointProfile.local, const DesktopDaemonPermissionDenied()),
      (_profile(1234), const DesktopDaemonMissing()),
    ]) {
      var starts = 0;
      final transport = DaemonTransport(
        profile,
        commandOverride: (_) async => throw error,
        startDaemon: () async => starts++,
        onChanged: () {},
      );
      addTearDown(transport.dispose);
      transport.supervisor.reconnectNow();
      await tester.pump();
      expect(starts, 0);
      expect(transport.status.phase, ConnectionPhase.disconnected);
      expect(transport.status.reason, same(error));
    }
  });

  testWidgets(
    'a manual click at the retry deadline starts only one new attempt',
    (tester) async {
      for (final manualFirst in [true, false]) {
        var calls = 0;
        final pending = Completer<void>();
        final supervisor = ConnectionSupervisor(
          connect: () async {
            if (++calls == 1) throw const PipeDisconnected();
            await pending.future;
          },
          disconnect: () {},
          shouldRetry: (_) => true,
          onChanged: () {},
        );
        addTearDown(supervisor.dispose);
        const delay = Duration(milliseconds: 500);
        if (manualFirst) Timer(delay, supervisor.reconnectNow);
        supervisor.reconnectNow();
        await tester.pump();
        if (!manualFirst) Timer(delay, supervisor.reconnectNow);
        await tester.pump(delay);
        expect(calls, 2);
        pending.complete();
        await tester.pump(const Duration(seconds: 10));
        expect(supervisor.status.phase, ConnectionPhase.connected);
        expect(calls, 2);
        supervisor.dispose();
      }
    },
  );

  testWidgets('disposal during failure handling cannot install a retry', (
    tester,
  ) async {
    var calls = 0;
    var notifications = 0;
    late final ConnectionSupervisor supervisor;
    supervisor = ConnectionSupervisor(
      connect: () async {
        calls++;
        throw const PipeDisconnected();
      },
      disconnect: () {
        if (calls > 0) supervisor.dispose();
      },
      shouldRetry: (_) => true,
      onChanged: () => notifications++,
    );
    supervisor.reconnectNow();
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
    expect(calls, 1);
    expect(notifications, 1);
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

  test(
    'stopping a feed during teardown suppresses reconnect callbacks',
    () async {
      final closing = Completer<void>();
      final pipe = _TestPipe(closing: closing);
      final feed = SessionFeed(
        HistoryPipe.desktop,
        const SessionCursor(sessionId: 's'),
        openPipe: () async => pipe,
      );
      var disconnects = 0;
      final follow = feed.follow(
        synchronize: (_) {},
        accept: (_) {},
        disconnected: () => disconnects++,
      );
      await pipe.done.timeout(_timeout);
      await feed.close();
      closing.complete();
      await follow.timeout(_timeout);
      expect(disconnects, 0);
    },
  );

  test(
    'a paging pipe delivered after reconnect cannot reuse the old cursor',
    () async {
      final opening = Completer<HistoryPipe>();
      final controller = SessionController(
        '会话',
        SessionFeed(
          HistoryPipe.desktop,
          const SessionCursor(sessionId: 's'),
          openPipe: () => opening.future,
        ),
      );
      addTearDown(controller.dispose);
      const snapshot = HistoryPage(
        sessionId: 's',
        turns: [
          HistoryTurn(
            number: 2,
            userText: '问题',
            assistantText: '回答',
            artifacts: [],
          ),
        ],
        nextBefore: 2,
      );
      controller.synchronize(snapshot);
      final paging = controller.older();
      controller.disconnected();
      controller.synchronize(snapshot);
      final pipe = _TestPipe();
      opening.complete(pipe);
      await paging;
      expect(pipe.isClosed, isTrue);
      expect(pipe.requests, 0);
      expect(controller.pageFailed, isFalse);
    },
  );

  testWidgets('closing the Git panel discards a late review connection', (
    tester,
  ) async {
    final opening = Completer<HistoryPipe>();
    var opens = 0;
    await tester.pumpWidget(
      MaterialApp(
        theme: buildFlintTheme(Brightness.light),
        home: Scaffold(
          body: FlintGitPanel(
            workspace: const Workspace(
              workspaceId: 1,
              name: '项目',
              rootPath: 'project',
            ),
            session: null,
            command: (_) async => const DesktopReplyAccepted(),
            openPipe: () {
              opens++;
              return opening.future;
            },
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('新建分支'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(EditableText).first, 'draft');
    await tester.tap(find.text('创建并切换'));
    await tester.pump();
    expect(opens, 1);
    await tester.pumpWidget(const SizedBox.shrink());
    final pipe = _TestPipe();
    opening.complete(pipe);
    await tester.pump();
    expect(pipe.isClosed, isTrue);
    expect(pipe.requests, 0);
    expect(tester.takeException(), isNull);
  });

  testWidgets('quitting a remote workbench leaves both daemons running', (
    tester,
  ) async {
    const channel = MethodChannel('flint/window');
    final messenger = tester.binding.defaultBinaryMessenger;
    final calls = <MethodCall>[];
    messenger.setMockMethodCallHandler(channel, (call) async {
      calls.add(call);
      return null;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    final store = DaemonProfileStore.memory();
    addTearDown(store.dispose);
    await store.upsert(_profile(1234));
    await store.setActive('dev');
    final commands = <DesktopCommand>[];
    await tester.pumpWidget(
      MaterialApp(
        theme: buildFlintTheme(Brightness.light),
        home: FlintShell(
          profiles: store,
          dark: false,
          onToggleTheme: () {},
          command: (command) async {
            commands.add(command);
            return command is DesktopCommandSessions
                ? _catalog
                : const DesktopReplyPromptTemplates(templates: []);
          },
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(commands.first, isA<DesktopCommandSessions>());
    await messenger.handlePlatformMessage(
      channel.name,
      channel.codec.encodeMethodCall(const MethodCall('requestQuit')),
      (_) {},
    );
    await tester.pumpAndSettle();
    expect(commands.whereType<DesktopCommandShutdown>(), isEmpty);
    final quit = calls.singleWhere((call) => call.method == 'confirmQuit');
    expect(quit.arguments, {'stopDaemon': false});
  });

  testWidgets(
    'rapid profile changes ignore stale catalogs and late retry clicks',
    (tester) async {
      final store = DaemonProfileStore.memory();
      addTearDown(store.dispose);
      await store.upsert(_profile(1234));
      await store.upsert(_profile(1235, id: 'build', name: '构建机'));
      await store.setActive('dev');
      final first = Completer<DesktopReply>();
      final ports = <int?>[];
      await tester.pumpWidget(
        MaterialApp(
          theme: buildFlintTheme(Brightness.light),
          home: FlintShell(
            profiles: store,
            dark: false,
            onToggleTheme: () {},
            command: (command) async {
              if (command is! DesktopCommandSessions) {
                return const DesktopReplyPromptTemplates(templates: []);
              }
              ports.add(store.active.port);
              if (ports.length == 1) return first.future;
              if (ports.length == 2) throw const PipeDisconnected();
              return _catalog;
            },
          ),
        ),
      );
      await tester.pump();
      expect(ports, [1234]);
      // All three selection changes happen before the next Flutter frame.
      await store.setActive('build');
      await store.setActive('dev');
      await store.upsert(_profile(1236, name: '新服务'));
      await tester.pump();
      await tester.pump();
      final start = tester.binding.clock.now();
      await openSettingsSection(tester, '连接与远端服务');
      final retry = tester.widget<FlintButton>(
        find.ancestor(
          of: find.text('立即重连'),
          matching: find.byType(FlintButton),
        ),
      );
      expect(find.text('127.0.0.1:1236'), findsOneWidget);
      first.complete(_catalog);
      final elapsed = tester.binding.clock.now().difference(start);
      await tester.pump(const Duration(milliseconds: 499) - elapsed);
      expect(find.textContaining('正在重连'), findsOneWidget);
      expect(ports, [1234, 1236]);
      await tester.pump(const Duration(milliseconds: 1));
      await tester.pump();
      expect(find.text('已连接'), findsOneWidget);
      retry.onPressed!();
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump(const Duration(seconds: 10));
      expect(ports, [1234, 1236, 1236]);
      expect(tester.takeException(), isNull);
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
          peer.add(testFrame(const HistoryPage(sessionId: 'same', turns: [])));
          return;
        }
        peer.add(
          testFrame(switch (request['type']) {
            'Sessions' => catalog,
            'ListSessionTags' => const DesktopReplySessionTags(tags: []),
            _ => const DesktopReplyPromptTemplates(templates: []),
          }),
        );
      }

      final a = (await tester.runAsync(
        () => LoopbackTestServer.bind(respond),
      ))!;
      final b = (await tester.runAsync(
        () => LoopbackTestServer.bind(respond),
      ))!;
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

      const startup = ['Sessions', 'ListSessionTags', 'PromptTemplates'];
      await until(() => a.requests.length == startup.length);
      expect(find.textContaining('开发机'), findsNothing);
      expect(a.requests.map((r) => r['type']), startup);
      await openSettingsSection(tester, '连接与远端服务');
      expect(find.text('当前连接 · 开发机'), findsOneWidget);
      expect(find.text('已连接'), findsOneWidget);
      expect(find.text('连接管理'), findsOneWidget);
      await tester.tap(find.text('返回应用'));
      await tester.pumpAndSettle();

      await tester.tap(find.text('回环会话'));
      await until(() => a.requests.any((r) => r.containsKey('cursor')));
      expect(a.peers, hasLength(2));
      expect(a.requests.where((r) => r['session_id'] == 'same'), isNotEmpty);
      await store.setActive('build');
      await until(() => b.requests.length == startup.length && a.peers.isEmpty);
      expect(b.requests.map((r) => r['type']), startup);
      expect(find.textContaining('构建机'), findsNothing);
      expect(find.text('新对话'), findsWidgets);
      await openSettingsSection(tester, '连接与远端服务');
      expect(find.text('当前连接 · 构建机'), findsOneWidget);
      expect(find.text('已连接'), findsOneWidget);
      b.peers.single.destroy();
      await until(() => find.text('立即重连').evaluate().isNotEmpty);
      await tester.tap(find.text('立即重连'));
      await until(
        () => b.connections == 2 && find.text('已连接').evaluate().isNotEmpty,
      );
      b.peers.last.destroy();
      await until(() => find.text('立即重连').evaluate().isNotEmpty);
      await store.setActive('dev');
      await until(
        () => a.connections == 3 && find.text('已连接').evaluate().isNotEmpty,
      );
      expect(find.text('当前连接 · 开发机'), findsOneWidget);
      await tester.pump(const Duration(seconds: 10));
      await tester.pumpWidget(const SizedBox.shrink());
      await until(() => a.peers.isEmpty);
      expect(b.connections, 2);
    },
  );

  for (final brightness in Brightness.values) {
    testWidgets(
      'connection status stays in flat, neutral settings in $brightness',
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
        final panel = find.byType(RemoteDaemonPanel);
        expect(panel, findsNothing);
        expect(find.textContaining('本机内置服务'), findsNothing);
        final inspector = find.byKey(const ValueKey('inspector-toggle'));
        final rightEdge = tester.getTopRight(inspector).dx;
        reject = true;
        await store.setActive('dev');
        await tester.pumpAndSettle();
        expect(find.textContaining('已断开'), findsNothing);
        expect(find.textContaining('开发机'), findsNothing);
        expect(find.text('立即重连'), findsNothing);
        await openSettingsSection(tester, '连接与远端服务');
        expect(find.textContaining('已断开'), findsOneWidget);
        reject = false;
        await tester.tap(find.text('立即重连'));
        await tester.pumpAndSettle();
        expect(find.text('已连接'), findsOneWidget);
        expect(tester.getTopRight(inspector).dx, rightEdge);
        final widgets = tester.widgetList<Widget>(
          find.descendant(
            of: panel,
            matching: find.byWidgetPredicate((_) => true),
          ),
        );
        expect(widgets.whereType<Material>(), isNotEmpty);
        void neutral(Color? color) {
          if (color == null) return;
          expect(color, isCoolNeutral);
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
            expect(widget.cursor, isDesktopCursor);
          } else if (widget is Text) {
            neutral(widget.style?.color);
          }
        }
        await store.upsert(_profile(1234, name: '开发机' * 20));
        await tester.pumpAndSettle();
        expect(find.text('当前连接 · ${'开发机' * 20}'), findsOneWidget);
        expect(find.text('已连接'), findsOneWidget);
        await tester.tap(find.text('返回应用'));
        await tester.pumpAndSettle();
        expect(find.textContaining('开发机'), findsNothing);
        expect(tester.getTopRight(inspector).dx, rightEdge);
        await store.setActive('local');
        await tester.pumpAndSettle();
        expect(panel, findsNothing);
      },
    );
  }
}
