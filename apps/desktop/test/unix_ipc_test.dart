import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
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

    final zero = LengthFrameDecoder();
    expect(() => zero.add([0, 0, 0, 0]), throwsFormatException);

    final truncated = LengthFrameDecoder();
    expect(truncated.add([0, 0]), isEmpty);
    expect(() => truncated.finish(), throwsFormatException);
    expect(LengthFrameDecoder().finish, returnsNormally);
  });

  test('validates Windows and Unix local endpoints', () {
    HistoryPipe.validateEndpoint(r'\\.\pipe\flint-history-' + 'a' * 32);
    expect(
      () => HistoryPipe.validateEndpoint(r'\\.\pipe\flint-history-' + 'g' * 32),
      throwsFormatException,
    );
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
      () => validateUnixEndpoint('/' + 'x' * maxUnixEndpointBytes),
      throwsFormatException,
    );
  });

  test('derives the non-Windows default socket endpoint', () {
    if (Platform.isWindows) return;
    final endpoint = defaultUnixEndpoint();
    expect(endpoint, endsWith('/.flint/history.sock'));
    validateUnixEndpoint(endpoint);
  });

  test('round trips a request and response through a Unix socket', () async {
    if (Platform.isWindows) return;

    final root = await Directory.systemTemp.createTemp('f-');
    final path = '${root.path}/history.sock';
    ServerSocket? server;
    HistoryPipe? pipe;
    Future<void>? serverWork;
    try {
      try {
        server = await ServerSocket.bind(
          InternetAddress(path, type: InternetAddressType.unix),
          0,
        );
      } on UnsupportedError {
        return;
      }
      final listener = server!;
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
      final page = await pipe!.history(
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
  });

  test('maps a missing Unix daemon socket to DesktopDaemonMissing', () async {
    if (Platform.isWindows) return;
    final root = await Directory.systemTemp.createTemp('f-');
    final path = '${root.path}/missing.sock';
    try {
      await expectLater(
        HistoryPipe.connect(path),
        throwsA(isA<DesktopDaemonMissing>()),
      );
    } finally {
      await root.delete(recursive: true);
    }
  });
}
