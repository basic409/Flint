import 'dart:async' show StreamController, StreamSubscription;
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/session_controller.dart';
import 'package:flutter_test/flutter_test.dart';

// Exercise the actual transport on hosts without AF_UNIX. The fake replaces
// only socket I/O. The fixture peer reads and writes headers independently.
class _MemorySocket extends Fake implements Socket {
  final input = StreamController<Uint8List>();
  final requests = <Object?>[];
  Object? writeError;

  @override
  Future<void> get done => input.done;

  @override
  StreamSubscription<Uint8List> listen(
    void Function(Uint8List)? onData, {
    Function? onError,
    void Function()? onDone,
    bool? cancelOnError,
  }) => input.stream.listen(
    onData,
    onError: onError,
    onDone: onDone,
    cancelOnError: cancelOnError,
  );

  @override
  void add(List<int> data) {
    final bytes = Uint8List.fromList(data);
    expect(
      ByteData.sublistView(bytes).getUint32(0, Endian.big),
      bytes.length - 4,
    );
    requests.add(jsonDecode(utf8.decode(bytes.sublist(4))));
  }

  @override
  Future<void> flush() async {
    if (writeError case final Object error) throw error;
  }

  @override
  void destroy() {
    input.close();
  }

  void respond(int status, Map<String, Object?> body) {
    final payload = utf8.encode(jsonEncode(body));
    final length = ByteData(4)..setUint32(0, 1 + payload.length, Endian.big);
    input.add(length.buffer.asUint8List(0, 2));
    input.add(length.buffer.asUint8List(2, 2));
    input.add(Uint8List.fromList([status]));
    input.add(payload);
  }
}

void main() {
  final unixOnly = Platform.isWindows ? 'Requires Unix domain sockets' : false;

  test(
    'a decoded rejection preserves the next history and desktop exchanges',
    () async {
      final socket = _MemorySocket();
      final pipe = UnixSocketPipe(socket);
      addTearDown(pipe.dispose);
      const query = HistoryQuery(sessionId: '会话', limit: 1);
      socket.respond(1, {'type': 'Rejected', 'reason': 'busy'});
      expect(await pipe.exchange(query), isA<BackendErrorRejected>());
      socket.respond(0, {'session_id': '会话', 'turns': [], 'next_before': null});
      final page = await pipe.exchange(query);
      expect((page as HistoryPage).sessionId, '会话');
      socket.respond(0, {'type': 'Accepted'});
      const shutdown = DesktopCommandShutdown(force: false);
      expect(await pipe.exchange(shutdown), isA<DesktopReplyAccepted>());
      expect(socket.requests, [
        query.toJson(),
        query.toJson(),
        shutdown.toJson(),
      ]);
    },
  );

  test('an incomplete or unsolicited reply fails the exchange', () async {
    const query = HistoryQuery(sessionId: 's', limit: 1);
    final valid = encodeLengthFrame([
      0,
      ...utf8.encode('{"session_id":"s","turns":[],"next_before":null}'),
    ]);
    for (final bytes in [
      [0, 0],
      [0, 0, 0, 5, 0],
      [1, 0, 0, 1],
      [...valid, 0],
      [...valid, ...valid],
    ]) {
      final socket = _MemorySocket();
      final pipe = UnixSocketPipe(socket);
      addTearDown(pipe.dispose);
      socket.input.add(Uint8List.fromList(bytes));
      socket.input.close();
      await expectLater(pipe.exchange(query), throwsFormatException);
    }
  });

  test('an idle socket cannot supply a reply to a later request', () async {
    final socket = _MemorySocket();
    final pipe = UnixSocketPipe(socket);
    addTearDown(pipe.dispose);
    const request = DesktopCommandSessions();
    socket.respond(1, {'type': 'Rejected', 'reason': 'busy'});
    expect(await pipe.exchange(request), isA<BackendErrorRejected>());
    socket.respond(0, {'type': 'Accepted'});
    await Future<void>.delayed(Duration.zero);
    await expectLater(
      pipe.exchange(const DesktopCommandShutdown(force: false)),
      throwsFormatException,
    );
    expect(socket.requests, [request.toJson()]);
  });

  test('EOF, read errors and closed sinks disconnect without retry', () async {
    for (final failure in [
      (_MemorySocket s) => s.input.close(),
      (_MemorySocket s) => s.input.addError(const SocketException('reset')),
      (_MemorySocket s) => s.writeError = const SocketException('closed'),
      (_MemorySocket s) => s.writeError = StateError('closed'),
    ]) {
      final socket = _MemorySocket();
      final pipe = UnixSocketPipe(socket);
      addTearDown(pipe.dispose);
      failure(socket);
      const request = DesktopCommandShutdown(force: false);
      for (var i = 0; i < 2; i++) {
        await expectLater(
          pipe.exchange(request),
          throwsA(isA<PipeDisconnected>()),
        );
      }
      expect(socket.requests, [request.toJson()]);
    }
  });

  test(
    'only one request is written while awaiting a fragmented reply',
    () async {
      final socket = _MemorySocket();
      final pipe = UnixSocketPipe(socket);
      addTearDown(pipe.dispose);
      const request = Subscribe(cursor: SessionCursor(sessionId: 's'));
      final first = pipe.exchange(request);
      await expectLater(pipe.exchange(request), throwsStateError);
      socket.respond(0, {'head': '0', 'events': []});
      expect((await first as EventPage).events, isEmpty);
      expect(socket.requests, [request.toJson()]);
    },
  );

  testWidgets('a silent peer times out and cannot receive a replay', (
    tester,
  ) async {
    final socket = _MemorySocket();
    final pipe = UnixSocketPipe(socket);
    addTearDown(pipe.dispose);
    const request = DesktopCommandShutdown(force: false);
    final disconnected = throwsA(isA<PipeDisconnected>());
    final result = expectLater(pipe.exchange(request), disconnected);
    await tester.pump(const Duration(seconds: 6));
    await result;
    await expectLater(pipe.exchange(request), disconnected);
    expect(socket.requests, [request.toJson()]);
  });

  test(
    'request limits apply to encoded JSON before any socket write',
    () async {
      for (final request in [
        HistoryQuery(sessionId: '会' * 400, limit: 1),
        DesktopCommandAddWorkspace(rootPath: '会' * 140000),
      ]) {
        final socket = _MemorySocket();
        final pipe = UnixSocketPipe(socket);
        addTearDown(pipe.dispose);
        await expectLater(pipe.exchange(request), throwsFormatException);
        expect(socket.requests, isEmpty);
      }
    },
  );

  test('encodes and decodes one big-endian length frame', () {
    final frame = encodeLengthFrame([1, 2, 3]);
    expect(frame, [0, 0, 0, 3, 1, 2, 3]);

    final decoder = LengthFrameDecoder();
    expect(decoder.add(frame), [
      Uint8List.fromList([1, 2, 3]),
    ]);
    decoder.finish();
  });

  test('decodes sticky frames and chunks split at every boundary', () {
    final first = encodeLengthFrame([10, 11]);
    final second = encodeLengthFrame([12, 13, 14]);
    final sticky = Uint8List.fromList([...first, ...second]);
    final decoder = LengthFrameDecoder();
    expect(decoder.add(sticky), [
      Uint8List.fromList([10, 11]),
      Uint8List.fromList([12, 13, 14]),
    ]);
    decoder.finish();

    for (var split = 0; split < first.length; split++) {
      final splitDecoder = LengthFrameDecoder();
      expect(splitDecoder.add(first.sublist(0, split)), isEmpty);
      final frames = splitDecoder.add(first.sublist(split));
      expect(frames, [
        Uint8List.fromList([10, 11]),
      ]);
      splitDecoder.finish();
    }
  });

  test('rejects empty, oversized and truncated frames before allocation', () {
    expect(
      () => encodeLengthFrame(const [], maxBytes: 3),
      throwsFormatException,
    );
    expect(
      () => encodeLengthFrame([1, 2, 3, 4], maxBytes: 3),
      throwsFormatException,
    );

    final oversized = LengthFrameDecoder(maxBytes: 3);
    expect(() => oversized.add([0, 0, 0, 4]), throwsFormatException);
    Iterable<int> oversizedInput() sync* {
      yield* [1, 0, 0, 1];
      fail('Read payload after an oversized header');
    }

    expect(
      () => LengthFrameDecoder.history().add(oversizedInput()),
      throwsFormatException,
    );

    final zero = LengthFrameDecoder();
    expect(() => zero.add([0, 0, 0, 0]), throwsFormatException);

    final truncated = LengthFrameDecoder();
    expect(truncated.add([0, 0]), isEmpty);
    expect(() => truncated.finish(), throwsFormatException);
    expect(LengthFrameDecoder().finish, returnsNormally);
    final partial = LengthFrameDecoder()..add([0, 0, 0, 2, 1]);
    expect(partial.finish, throwsFormatException);
    expect(() => LengthFrameDecoder().add([1, 0, 0, 1]), throwsFormatException);
    expect(
      () => LengthFrameDecoder().add([255, 255, 255, 255]),
      throwsFormatException,
    );
    expect(() => encodeLengthFrame([-1]), throwsFormatException);
    expect(() => LengthFrameDecoder().add([256]), throwsFormatException);
  });

  test('byte budgets match history, desktop and status-prefixed replies', () {
    expect(maxIpcRequestBytes, 1024);
    expect(maxDesktopIpcRequestBytes, 409600);
    expect(maxIpcFrameBytes, 16777216);
    final decoder = LengthFrameDecoder();
    expect(decoder.add([1, 0, 0, 0]), isEmpty);
    expect(
      decoder.add(Uint8List(maxIpcFrameBytes)).single,
      hasLength(maxIpcFrameBytes),
    );
    decoder.finish();
    for (final invalid in [0, -1, maxIpcFrameBytes + 1]) {
      expect(() => LengthFrameDecoder(maxBytes: invalid), throwsArgumentError);
      expect(
        () => encodeLengthFrame([0], maxBytes: invalid),
        throwsArgumentError,
      );
    }
    for (final limit in [maxIpcRequestBytes, maxDesktopIpcRequestBytes]) {
      final frame = encodeLengthFrame(Uint8List(limit), maxBytes: limit);
      expect(frame.take(4), limit == 1024 ? [0, 0, 4, 0] : [0, 6, 64, 0]);
      expect(
        LengthFrameDecoder(maxBytes: limit).add(frame).single.length,
        limit,
      );
      expect(
        () => encodeLengthFrame(Uint8List(limit + 1), maxBytes: limit),
        throwsFormatException,
      );
    }
  });

  test('decodes fragmented daemon replies and distinguishes a rejection', () {
    const request = DesktopCommandShutdown(force: false);
    final decoder = LengthFrameDecoder();
    final responses = [
      [1, ...utf8.encode('{"type":"Rejected","reason":"拒绝"}')],
      [0, ...utf8.encode('{"type":"ShutdownBusy","active_tasks":2}')],
    ];
    final frames = <Uint8List>[];
    for (final payload in responses) {
      for (final byte in [0, 0, 0, payload.length, ...payload]) {
        frames.addAll(decoder.add([byte]));
      }
    }
    decoder.finish();
    expect(frames, hasLength(2));
    final error = decodeIpcResponse(request, frames.first);
    expect((error as BackendErrorRejected).reason, '拒绝');
    final reply = decodeIpcResponse(request, frames.last);
    expect((reply as DesktopReplyShutdownBusy).activeTasks, 2);
    for (final malformed in <List<int>>[
      [],
      [0],
      [0, 255],
      [0, 123],
      [2, 123, 125],
    ]) {
      expect(
        () => decodeIpcResponse(request, Uint8List.fromList(malformed)),
        throwsFormatException,
      );
    }
  });

  test('malformed replies discard parser input in all transports', () {
    for (final bytes in [
      [0, ...utf8.encode('/example/private/entry')],
      [1, 255],
    ]) {
      expect(
        () => decodeIpcResponse(
          const DesktopCommandSessions(),
          Uint8List.fromList(bytes),
        ),
        throwsA(
          isA<FormatException>()
              .having((error) => error.source, 'source', isNull)
              .having(
                (error) => error.toString(),
                'message',
                isNot(contains('/example')),
              ),
        ),
      );
    }
  });

  test('a bad coalesced reply preserves earlier FIFO results only', () {
    final valid = encodeLengthFrame([0, 123, 125]);
    final decoder = LengthFrameDecoder.history();
    final frames = <Uint8List>[];
    expect(
      () => decoder.read(
        Uint8List.fromList([...valid, 0xff, 0xff, 0xff, 0xff]),
        frames.add,
        maxFrames: 2,
      ),
      throwsFormatException,
    );
    expect(frames, [
      [0, 123, 125],
    ]);
    decoder.reset();
    frames.clear();
    expect(
      () => decoder.read(
        Uint8List.fromList([...valid, 0]),
        frames.add,
        maxFrames: 1,
      ),
      throwsFormatException,
    );
    expect(frames, isEmpty);
  });

  test('validates Windows and Unix local endpoints', () {
    const prefix = r'\\.\pipe\flint-history-';
    HistoryPipe.validateEndpoint(prefix + '0123456789abcdef' * 2);
    for (final suffix in [
      'g' * 32,
      'A' * 32,
      'a' * 31,
      'a' * 33,
      'a' * 31 + '\n',
    ]) {
      expect(
        () => HistoryPipe.validateEndpoint(prefix + suffix),
        throwsFormatException,
      );
    }
    expect(
      () => HistoryPipe.validateEndpoint(
        r'\\server\pipe\flint-history-' + 'a' * 32,
      ),
      throwsFormatException,
    );

    validateUnixEndpoint('/tmp/flint/history.sock');
    HistoryPipe.validateUnixEndpoint('/tmp/flint/history.sock');
    expect(
      () => validateUnixEndpoint('tmp/flint/history.sock'),
      throwsFormatException,
    );
    expect(
      () => validateUnixEndpoint('/tmp/../history.sock'),
      throwsFormatException,
    );
    expect(
      () => validateUnixEndpoint('/tmp/flint/..hidden/history.sock'),
      returnsNormally,
    );
    expect(
      () => validateUnixEndpoint(
        '/tmp/flint/${String.fromCharCode(1)}history.sock',
      ),
      throwsFormatException,
    );
    expect(
      () => validateUnixEndpoint(
        '/tmp/flint/${String.fromCharCode(0)}history.sock',
      ),
      throwsFormatException,
    );
    expect(
      () => validateUnixEndpoint('/${'x' * maxUnixEndpointBytes}'),
      throwsFormatException,
    );
  });

  test('uses the private store and enforces the daemon byte boundary', () {
    for (final home in ['/fixture/home', '/fixture/home/']) {
      expect(unixEndpointForHome(home), '/fixture/home/.flint/history.sock');
    }
    expect(unixEndpointForHome('/'), '/.flint/history.sock');
    for (final invalid in [null, '', 'relative', '/a/../b', '/./user']) {
      expect(() => unixEndpointForHome(invalid), throwsFormatException);
    }
    final atLimit = '/${'é' * 49}';
    expect(utf8.encode(atLimit), hasLength(99));
    expect(() => validateUnixEndpoint(atLimit), returnsNormally);
    expect(() => validateUnixEndpoint('${atLimit}x'), throwsFormatException);
    expect(() => unixEndpointForHome(atLimit), throwsFormatException);
    for (final invalid in [
      '//fixture/history.sock',
      '/a//b',
      '/a/',
      '/a/./b',
      '/a/\u007f',
      '/a/\u0080',
      '/a/\ud800',
    ]) {
      expect(() => validateUnixEndpoint(invalid), throwsFormatException);
    }
    final home = '/${'x' * (98 - '/.flint/history.sock'.length)}';
    expect(utf8.encode(unixEndpointForHome(home)), hasLength(99));
    expect(() => unixEndpointForHome('${home}x'), throwsFormatException);
    if (!Platform.isWindows) {
      expect(
        defaultUnixEndpoint(),
        unixEndpointForHome(Platform.environment['HOME']),
      );
      expect(HistoryPipe.defaultUnixEndpoint(), defaultUnixEndpoint());
    }
  });

  test('history launch accepts only the host transport', () {
    const unix = '/tmp/flint/history.sock';
    final windows = r'\\.\pipe\flint-history-' + 'a' * 32;
    final sessions = launchSessions([
      '--history',
      Platform.isWindows ? windows : unix,
      's',
      'History',
    ]);
    addTearDown(sessions.single.dispose);
    expect(
      () => launchSessions([
        '--history',
        Platform.isWindows ? unix : windows,
        's',
        'History',
      ]),
      throwsFormatException,
    );
  });

  test('permission errors never trigger daemon launch or depend on locale', () {
    for (final code in [1, 13]) {
      expect(unixConnectError(code), isA<DesktopDaemonPermissionDenied>());
    }
    expect(unixConnectError(2), isA<DesktopDaemonMissing>());
    expect(unixConnectError(61, isMacOS: true), isA<DesktopDaemonMissing>());
    expect(unixConnectError(111, isMacOS: false), isA<DesktopDaemonMissing>());
    expect(
      unixConnectError(61, isMacOS: false),
      isNot(isA<DesktopDaemonMissing>()),
    );
    expect(
      unixConnectError(111, isMacOS: true),
      isNot(isA<DesktopDaemonMissing>()),
    );
    for (final code in [null, 5, 110]) {
      expect(unixConnectError(code), isNot(isA<DesktopDaemonMissing>()));
    }
  });

  test('round trips a request and response through a Unix socket', () async {
    final root = await Directory.systemTemp.createTemp('f-');
    final path = '${root.path}/history.sock';
    ServerSocket? server;
    HistoryPipe? pipe;
    Future<void>? serverWork;
    try {
      server = await ServerSocket.bind(
        InternetAddress(path, type: InternetAddressType.unix),
        0,
      );
      expect((await Process.run('/bin/chmod', ['660', path])).exitCode, 0);
      await expectLater(
        HistoryPipe.connect(path),
        throwsA(isA<DesktopDaemonPermissionDenied>()),
      );
      expect((await Process.run('/bin/chmod', ['600', path])).exitCode, 0);
      final listener = server;
      serverWork = () async {
        final socket = await listener.first;
        final decoder = LengthFrameDecoder(maxBytes: maxIpcRequestBytes);
        final requests = <Uint8List>[];
        await for (final chunk in socket) {
          requests.addAll(decoder.add(chunk));
          if (requests.isEmpty) continue;
          final request = jsonDecode(utf8.decode(requests.single));
          expect(request, {'session_id': 's', 'before': null, 'limit': 1});
          final response = <int>[
            0,
            ...utf8.encode(
              jsonEncode(const HistoryPage(sessionId: 's', turns: [])),
            ),
          ];
          final frame = encodeLengthFrame(response);
          socket.add(frame.sublist(0, 2));
          socket.add(frame.sublist(2, 5));
          socket.add(frame.sublist(5));
          await socket.flush();
          await socket.close();
          return;
        }
        decoder.finish();
        fail('Unix socket closed before receiving a request frame');
      }();

      pipe = await HistoryPipe.connect(path);
      final page = await pipe.history(
        const HistoryQuery(sessionId: 's', limit: 1),
      );
      expect(page.sessionId, 's');
      expect(page.turns, isEmpty);
      await serverWork;
    } finally {
      await pipe?.close();
      await server?.close();
      await serverWork?.catchError((_) {});
      await root.delete(recursive: true);
    }
  }, skip: unixOnly);

  test('maps a missing Unix daemon socket to DesktopDaemonMissing', () async {
    final root = await Directory.systemTemp.createTemp('f-');
    final path = '${root.path}/missing.sock';
    try {
      await expectLater(
        HistoryPipe.connect(unixEndpointForHome(root.path)),
        throwsA(isA<DesktopDaemonMissing>()),
      );
      expect(Directory('${root.path}/.flint').existsSync(), isFalse);
      await expectLater(
        HistoryPipe.connect(path),
        throwsA(isA<DesktopDaemonMissing>()),
      );
    } finally {
      await root.delete(recursive: true);
    }
  }, skip: unixOnly);

  test('rejects non-private directories and replacement links', () async {
    final root = await Directory.systemTemp.createTemp('f-');
    addTearDown(() => root.delete(recursive: true));
    final path = '${root.path}/history.sock';
    final denied = throwsA(isA<DesktopDaemonPermissionDenied>());
    expect((await Process.run('/bin/chmod', ['755', root.path])).exitCode, 0);
    await expectLater(HistoryPipe.connect(path), denied);
    expect((await Process.run('/bin/chmod', ['700', root.path])).exitCode, 0);
    await Link(path).create('${root.path}/missing');
    await expectLater(HistoryPipe.connect(path), denied);
    expect(await FileSystemEntity.isLink(path), isTrue);
    await Link('${root.path}/.flint').create('${root.path}/missing');
    await expectLater(
      HistoryPipe.connect(unixEndpointForHome(root.path)),
      denied,
    );
  }, skip: unixOnly);

  // Run explicitly after building the host daemon. The normal test suite
  // needs only Flutter, even when a previous Rust build happens to exist.
  if (const bool.fromEnvironment('FLINT_TEST_DAEMON')) {
    test(
      'a fresh desktop daemon serves sessions and unlinks on shutdown',
      () async {
        final executable = File('../../target/release/flint-daemon').absolute;
        expect(
          executable.existsSync(),
          isTrue,
          reason: 'Build flint-daemon first',
        );
        final home = await Directory('/tmp').createTemp('flint-');
        addTearDown(() => home.delete(recursive: true));
        final path = unixEndpointForHome(home.path);
        final child = await Process.start(
          executable.path,
          ['desktop-serve'],
          environment: {'HOME': home.path},
        );
        final stdoutDone = child.stdout.drain<void>();
        final stderrDone = child.stderr.drain<void>();
        var exited = false;
        final exitCode = child.exitCode.whenComplete(() => exited = true);
        addTearDown(() async {
          if (!exited) child.kill(ProcessSignal.sigint);
          await exitCode.timeout(
            const Duration(seconds: 5),
            onTimeout: () {
              child.kill(ProcessSignal.sigkill);
              return child.exitCode;
            },
          );
          await Future.wait([stdoutDone, stderrDone]);
        });
        for (var attempt = 0; attempt < 100; attempt++) {
          final socket = FileStat.statSync(path);
          if (socket.type == FileSystemEntityType.unixDomainSock &&
              socket.mode & 0x1ff == 0x180) {
            break;
          }
          await Future<void>.delayed(const Duration(milliseconds: 50));
        }
        expect(File(path).parent.statSync().mode & 0xfff, 0x1c0);
        final pipe = await HistoryPipe.connect(path);
        addTearDown(pipe.close);
        final info = await pipe.send(const DesktopCommandServerInfo());
        expect((info as DesktopReplyServerInfo).pid, child.pid);
        final sessions = await pipe.send(const DesktopCommandSessions());
        expect((sessions as DesktopReplySessions).sessions, isEmpty);
        expect(
          await pipe.send(const DesktopCommandShutdown(force: false)),
          isA<DesktopReplyAccepted>(),
        );
        expect(await exitCode.timeout(const Duration(seconds: 5)), 0);
        expect(
          FileSystemEntity.typeSync(path, followLinks: false),
          FileSystemEntityType.notFound,
        );
      },
      skip: unixOnly,
    );
  }
}
