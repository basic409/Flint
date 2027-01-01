import 'dart:async';
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:isolate';
import 'dart:typed_data';

import '../generated/protocol.dart';
import 'terminal_tail.dart';

base class PipeDisconnected implements Exception {
  const PipeDisconnected();
}

final class DesktopDaemonMismatch extends PipeDisconnected {
  const DesktopDaemonMismatch();
}

final class DesktopDaemonMissing extends PipeDisconnected {
  const DesktopDaemonMissing();
}

const int maxIpcFrameBytes = 16 * 1024 * 1024;
const int maxIpcRequestBytes = 1024;
const int maxDesktopIpcRequestBytes = 400 * 1024;
const int maxUnixEndpointBytes = 104;

Uint8List encodeLengthFrame(
  List<int> payload, {
  int maxBytes = maxIpcFrameBytes,
}) {
  _validateFrameBudget(maxBytes);
  if (payload.isEmpty || payload.length > maxBytes) {
    throw const FormatException('Invalid frame length');
  }
  if (payload.any((byte) => byte < 0 || byte > 255)) {
    throw const FormatException('Invalid frame byte');
  }
  final frame = Uint8List(payload.length + 4);
  ByteData.sublistView(frame).setUint32(0, payload.length, Endian.big);
  frame.setRange(4, frame.length, payload);
  return frame;
}

final class LengthFrameDecoder {
  LengthFrameDecoder({this.maxBytes = maxIpcFrameBytes}) {
    _validateFrameBudget(maxBytes);
  }

  final int maxBytes;
  final Uint8List _header = Uint8List(4);
  int _headerLength = 0;
  int? _expectedLength;
  int _payloadLength = 0;
  Uint8List? _payload;

  List<Uint8List> add(Iterable<int> chunk) {
    final frames = <Uint8List>[];
    for (final byte in chunk) {
      if (byte < 0 || byte > 255) {
        throw const FormatException('Invalid frame byte');
      }
      if (_expectedLength == null) {
        _header[_headerLength++] = byte;
        if (_headerLength == _header.length) {
          final length = ByteData.sublistView(_header).getUint32(0, Endian.big);
          if (length == 0 || length > maxBytes) {
            throw const FormatException('Invalid frame length');
          }
          _expectedLength = length;
          _payloadLength = 0;
          _payload = Uint8List(length);
          _headerLength = 0;
        }
        continue;
      }

      _payload![_payloadLength++] = byte;
      if (_payloadLength == _expectedLength) {
        frames.add(_payload!);
        _expectedLength = null;
        _payloadLength = 0;
        _payload = null;
      }
    }
    return frames;
  }

  void finish() {
    if (_headerLength != 0 || _expectedLength != null) {
      throw const FormatException('Truncated frame');
    }
  }

  void reset() {
    _headerLength = 0;
    _expectedLength = null;
    _payloadLength = 0;
    _payload = null;
  }
}

void validateUnixEndpoint(String path) => _validateUnixEndpointPath(path);

void _validateUnixEndpointPath(String path) {
  final bytes = utf8.encode(path);
  if (!path.startsWith('/') ||
      bytes.length > maxUnixEndpointBytes ||
      path.runes.any((rune) => rune < 0x20 || (rune >= 0x7f && rune <= 0x9f)) ||
      path.split('/').contains('..')) {
    throw const FormatException('Invalid Unix history endpoint');
  }
}

String defaultUnixEndpoint() => _defaultUnixEndpointPath();

String _defaultUnixEndpointPath() {
  final home = Platform.environment['HOME'];
  if (home == null || home.isEmpty) {
    throw const FormatException('Missing Unix home directory');
  }
  final path = '$home/.flint/history.sock';
  _validateUnixEndpointPath(path);
  return path;
}

void _validateFrameBudget(int maxBytes) {
  if (maxBytes <= 0 || maxBytes > maxIpcFrameBytes) {
    throw ArgumentError.value(maxBytes, 'maxBytes');
  }
}

// Exactly one request may be outstanding. Keep both blocking Windows I/O and
// the bounded JSON decode on a long-lived worker, including on reconnect.
final class HistoryPipe {
  HistoryPipe._(this._requests, this._responses);

  final SendPort _requests;
  final StreamIterator<dynamic> _responses;
  bool _busy = false;
  bool _closed = false;

  static const _prefix = r'\\.\pipe\flint-history-';

  static void validateEndpoint(String endpoint) {
    if (!endpoint.startsWith(_prefix) ||
        endpoint.length != _prefix.length + 32 ||
        endpoint.substring(_prefix.length).contains(RegExp('[^0-9a-f]'))) {
      throw const FormatException('Invalid local history endpoint');
    }
  }

  static void validateUnixEndpoint(String path) =>
      // Keep endpoint helpers available through HistoryPipe for callers that
      // already use the Windows validator on this class.
      _validateUnixEndpointPath(path);

  static String defaultUnixEndpoint() => _defaultUnixEndpointPath();

  static const desktop = 'flint:desktop';

  static Future<HistoryPipe> connect(String endpoint) async {
    if (endpoint == desktop) {
      if (!Platform.isWindows) defaultUnixEndpoint();
    } else if (endpoint.startsWith(_prefix)) {
      if (!Platform.isWindows) {
        throw const FormatException('Invalid local history endpoint');
      }
      validateEndpoint(endpoint);
    } else {
      validateUnixEndpoint(endpoint);
    }
    final port = ReceivePort();
    final replies = StreamIterator(port);
    try {
      await Isolate.spawn(
        _serve,
        (endpoint, port.sendPort),
        onExit: port.sendPort,
        onError: port.sendPort,
        debugName: 'flint-history',
      );
      if (await replies.moveNext()) {
        final first = replies.current;
        if (first is SendPort) {
          return HistoryPipe._(first, replies);
        }
        if (first is PipeDisconnected) {
          throw first;
        }
        if (first is List) {
          throw StateError('History worker failed to start');
        }
      }
      throw const PipeDisconnected();
    } catch (_) {
      port.close();
      rethrow;
    }
  }

  Future<T> _request<T>(Object request) async {
    if (_closed) throw const PipeDisconnected();
    if (_busy) throw StateError('A pipe request is already outstanding');
    _busy = true;
    try {
      _requests.send(request);
      if (!await _responses.moveNext() || _closed) {
        throw const PipeDisconnected();
      }
      final result = _responses.current;
      if (result is T) return result;
      if (result is BackendError) throw result;
      if (result is FormatException) throw result;
      if (result is List) throw StateError('History worker failed');
      throw const PipeDisconnected();
    } on BackendError {
      // A decoded rejection is a complete frame. The connection is reusable.
      rethrow;
    } catch (_) {
      await close();
      rethrow;
    } finally {
      _busy = false;
    }
  }

  // The daemon bounds both stored bytes and escaped JSON. A rejected page
  // can be retried on this connection with a smaller, still exclusive page.
  Future<HistoryPage> page(String sessionId, {int? before}) async {
    var limit = 50;
    while (true) {
      try {
        return await history(
          HistoryQuery(sessionId: sessionId, before: before, limit: limit),
        );
      } on BackendErrorRejected catch (error) {
        if (limit == 1 || !error.reason.startsWith('history page too large')) {
          rethrow;
        }
        limit ~/= 2;
      }
    }
  }

  Future<HistoryPage> history(HistoryQuery request) async {
    final page = await _request<HistoryPage>(request);
    var before = request.before;
    if (page.sessionId != request.sessionId ||
        page.turns.length > request.limit) {
      throw const FormatException('Unexpected history page');
    }
    for (final turn in page.turns) {
      if (turn.number < 1 || (before != null && turn.number >= before)) {
        throw const FormatException('Invalid turn order');
      }
      before = turn.number;
    }
    final more =
        page.turns.length == request.limit && before != null && before > 1;
    if (page.nextBefore != (more ? before : null)) {
      throw const FormatException('Invalid turn cursor');
    }
    return page;
  }

  static Future<DesktopReply> command(DesktopCommand command) async {
    return commandAt(desktop, command);
  }

  static Future<DesktopReply> commandAt(
    String endpoint,
    DesktopCommand command,
  ) async {
    // A control frame never queues behind the subscription long poll. Never
    // retry a mutation automatically after losing its acknowledgement.
    final pipe = await connect(endpoint);
    try {
      return await pipe._request<DesktopReply>(command);
    } finally {
      await pipe.close();
    }
  }

  Future<DesktopReply> send(DesktopCommand command) =>
      _request<DesktopReply>(command);

  Future<EventPage> subscribe(SessionCursor cursor) =>
      _request(Subscribe(cursor: cursor));
  Future<EventPage> replay(EventQuery query) => _request(query);

  Future<TerminalBatch?> terminal(DesktopCommandReadTerminal query) async {
    final result = await _request<(TerminalBatch?,)>((query,));
    return result.$1;
  }

  Future<void> close() async {
    if (_closed) return;
    _closed = true;
    _requests.send(null);
    await _responses.cancel();
  }
}

/// Holds a single desktop pipe connection open across two-step propose/resolve
/// reviews (`GitApproval` / `McpApproval`) so the daemon's connection-bound
/// ticket validates on the exact same peer handle.
final class DesktopReviewSession {
  DesktopReviewSession._(this._send, this._close);

  final Future<DesktopReply> Function(DesktopCommand) _send;
  final Future<void> Function() _close;
  bool _closed = false;

  static Future<DesktopReviewSession> open({
    Future<DesktopReply> Function(DesktopCommand)? command,
  }) async {
    if (command != null) {
      return DesktopReviewSession._(command, () async {});
    }
    final pipe = await HistoryPipe.connect(HistoryPipe.desktop);
    return DesktopReviewSession._(pipe.send, pipe.close);
  }

  Future<DesktopReply> send(DesktopCommand command) {
    if (_closed) throw const PipeDisconnected();
    return _send(command);
  }

  Future<void> close() async {
    if (_closed) return;
    _closed = true;
    await _close();
  }
}

abstract interface class _HistoryTransport {
  FutureOr<Object> exchange(Object request);

  void dispose();
}

void _serve((String, SendPort) init) async {
  final (endpoint, output) = init;
  _HistoryTransport? transport;
  final requests = ReceivePort();
  try {
    if (Platform.isWindows &&
        (endpoint == HistoryPipe.desktop ||
            endpoint.startsWith(HistoryPipe._prefix))) {
      final pipe = _WindowsPipe();
      pipe.connect(
        endpoint == HistoryPipe.desktop
            ? HistoryPipe.desktop
            : endpoint.substring(HistoryPipe._prefix.length),
      );
      transport = pipe;
    } else {
      final socket = _UnixSocketPipe();
      await socket.connect(
        endpoint == HistoryPipe.desktop ? defaultUnixEndpoint() : endpoint,
      );
      transport = socket;
    }
    output.send(requests.sendPort);
    await for (final request in requests) {
      if (request == null) break;
      if (request case (DesktopCommandReadTerminal query,)) {
        try {
          final batch = await TerminalBatch.read(
            query,
            (query) => transport!.exchange(query),
          );
          output.send((batch,));
        } on BackendError catch (error) {
          output.send(error);
        }
      } else {
        output.send(await transport.exchange(request));
      }
    }
  } on PipeDisconnected catch (error) {
    if (error is DesktopDaemonMismatch || error is DesktopDaemonMissing) {
      output.send(error);
    }
    // Isolate exit wakes a pending reader. A failed frame is never reused.
    return;
  } on FormatException {
    output.send(const FormatException('Invalid history frame'));
  } finally {
    transport?.dispose();
    requests.close();
  }
}

final class _UnixSocketPipe implements _HistoryTransport {
  Socket? _socket;
  StreamIterator<List<int>>? _chunks;
  final LengthFrameDecoder _decoder = LengthFrameDecoder();
  final List<Uint8List> _frames = [];

  Future<void> connect(String path) async {
    validateUnixEndpoint(path);
    try {
      final socket = await Socket.connect(
        InternetAddress(path, type: InternetAddressType.unix),
        0,
      );
      _socket = socket;
      _chunks = StreamIterator(socket);
    } on SocketException catch (error) {
      throw _mapConnectError(error);
    } on UnsupportedError {
      throw const PipeDisconnected();
    }
  }

  @override
  Future<Object> exchange(Object request) async {
    final socket = _socket;
    if (socket == null) throw const PipeDisconnected();
    final bytes = utf8.encode(jsonEncode(request));
    final maxBytes = request is DesktopCommand
        ? maxDesktopIpcRequestBytes
        : maxIpcRequestBytes;
    try {
      final requestFrame = encodeLengthFrame(bytes, maxBytes: maxBytes);
      try {
        socket.add(requestFrame);
        await socket.flush();
      } finally {
        if (request is DesktopCommandSaveProvider) {
          bytes.fillRange(0, bytes.length, 0);
          requestFrame.fillRange(0, requestFrame.length, 0);
        }
      }
      final responseFrame = await _readFrame();
      if (responseFrame.length < 2) {
        throw const FormatException('Invalid response length');
      }
      final value = jsonDecode(utf8.decode(responseFrame.sublist(1)));
      return switch (responseFrame[0]) {
        0 when request is DesktopCommand => DesktopReply.fromJson(value),
        0 =>
          request is HistoryQuery
              ? HistoryPage.fromJson(value)
              : EventPage.fromJson(value),
        1 => BackendError.fromJson(value),
        _ => throw const FormatException('Unknown frame status'),
      };
    } on SocketException {
      throw const PipeDisconnected();
    }
  }

  Future<Uint8List> _readFrame() async {
    while (_frames.isEmpty) {
      final chunks = _chunks;
      if (chunks == null || !await chunks.moveNext()) {
        _decoder.finish();
        throw const PipeDisconnected();
      }
      _frames.addAll(_decoder.add(chunks.current));
    }
    return _frames.removeAt(0);
  }

  @override
  void dispose() {
    final chunks = _chunks;
    _chunks = null;
    if (chunks != null) unawaited(chunks.cancel());
    _socket?.destroy();
    _socket = null;
  }
}

PipeDisconnected _mapConnectError(SocketException error) {
  final code = error.osError?.errorCode;
  final message = error.message.toLowerCase();
  if (code == 2 ||
      message.contains('no such file') ||
      message.contains('cannot find')) {
    return const DesktopDaemonMissing();
  }
  return const PipeDisconnected();
}

final class _WindowsPipe implements _HistoryTransport {
  // Only load the library installed beside the application executable.
  static final _dll = DynamicLibrary.open(
    File(Platform.resolvedExecutable).parent.uri
        .resolve('flint_pipe.dll')
        .toFilePath(),
  );
  static final _allocate = _dll
      .lookupFunction<Pointer<Uint8> Function(), Pointer<Uint8> Function()>(
        'FlintBuffer',
      );
  static final _free = _dll
      .lookupFunction<
        Void Function(Pointer<Uint8>),
        void Function(Pointer<Uint8>)
      >('FlintFree');
  static final _connect = _dll
      .lookupFunction<
        Pointer<Void> Function(Pointer<Uint8>),
        Pointer<Void> Function(Pointer<Uint8>)
      >('FlintConnect');
  static final _desktop = _dll
      .lookupFunction<Pointer<Void> Function(), Pointer<Void> Function()>(
        'FlintDesktop',
      );
  static final _lastDesktopError = _dll
      .lookupFunction<Uint32 Function(), int Function()>(
        'FlintLastDesktopError',
      );
  static final _close = _dll
      .lookupFunction<
        Void Function(Pointer<Void>),
        void Function(Pointer<Void>)
      >('FlintClose');
  static final _query = _dll
      .lookupFunction<
        Pointer<Uint8> Function(Pointer<Void>, Pointer<Uint8>, Uint32),
        Pointer<Uint8> Function(Pointer<Void>, Pointer<Uint8>, int)
      >('FlintQuery');

  final _buffer = _allocate();
  Pointer<Void> _handle = nullptr;

  void connect(String suffix) {
    if (_buffer == nullptr) throw const PipeDisconnected();
    if (suffix == HistoryPipe.desktop) {
      _handle = _desktop();
      if (_handle == nullptr) {
        switch (_lastDesktopError()) {
          case 1:
            throw const DesktopDaemonMismatch();
          case 2:
            throw const DesktopDaemonMissing();
          default:
            throw const PipeDisconnected();
        }
      }
      return;
    }
    _buffer.asTypedList(32).setAll(0, suffix.codeUnits);
    _handle = _connect(_buffer);
    if (_handle == nullptr) throw const PipeDisconnected();
  }

  Object exchange(Object request) {
    final bytes = utf8.encode(jsonEncode(request));
    if (bytes.isEmpty ||
        bytes.length > (request is DesktopCommand ? 400 * 1024 : 1024)) {
      throw const FormatException('Invalid request length');
    }
    _buffer.asTypedList(bytes.length).setAll(0, bytes);
    final frame = _query(_handle, _buffer, bytes.length);
    if (request is DesktopCommandSaveProvider) {
      _buffer.asTypedList(bytes.length).fillRange(0, bytes.length, 0);
      bytes.fillRange(0, bytes.length, 0);
    }
    if (frame == nullptr) throw const PipeDisconnected();
    try {
      // FlintQuery guarantees a complete frame before transferring ownership.
      final size = ByteData.sublistView(frame.asTypedList(4)).getUint32(0);
      if (size < 2 || size > 16 * 1024 * 1024) {
        throw const FormatException('Invalid response length');
      }
      final value = jsonDecode(utf8.decode((frame + 5).asTypedList(size - 1)));
      return switch (frame[4]) {
        0 when request is DesktopCommand => DesktopReply.fromJson(value),
        0 =>
          request is HistoryQuery
              ? HistoryPage.fromJson(value)
              : EventPage.fromJson(value),
        1 => BackendError.fromJson(value),
        _ => throw const FormatException('Unknown frame status'),
      };
    } finally {
      _free(frame);
    }
  }

  void dispose() {
    if (_handle != nullptr) _close(_handle);
    _free(_buffer);
  }
}
