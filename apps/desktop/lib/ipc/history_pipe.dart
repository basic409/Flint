import 'dart:async';
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:isolate';
import 'dart:typed_data';

import '../generated/protocol.dart';
import 'terminal_tail.dart';

part 'unix_endpoint.dart';

base class PipeDisconnected implements Exception {
  const PipeDisconnected();

  @override
  String toString() => '与后台服务的连接已断开，请重试。';
}

/// Closing an opening subscription is local to its owner. It does not
/// indicate that other connections to the same daemon should be torn down.
final class PipeOpeningCancelled extends PipeDisconnected {
  const PipeOpeningCancelled();
}

final class DesktopDaemonMismatch extends PipeDisconnected {
  const DesktopDaemonMismatch();

  @override
  String toString() => '本机服务与当前应用不匹配。';
}

final class DesktopDaemonMissing extends PipeDisconnected {
  const DesktopDaemonMissing();

  @override
  String toString() => '未找到后台服务，请检查服务是否已启动。';
}

final class DesktopDaemonPermissionDenied extends PipeDisconnected {
  const DesktopDaemonPermissionDenied();

  @override
  String toString() => '无法安全访问套接字，请检查路径、符号链接和访问权限（目录 0700，套接字 0600）。';
}

typedef HistoryPipeOpener = Future<HistoryPipe> Function();
typedef CancellableHistoryPipeOpener = Future<HistoryPipe> Function({
  void Function(HistoryPipe)? onOpening,
});

const int maxIpcFrameBytes = 16 * 1024 * 1024;
const int maxIpcRequestBytes = 1024;
const int maxDesktopIpcRequestBytes = 400 * 1024;
// DomainSocket::validate rejects 100 bytes and above on both Unix targets.
const int maxUnixEndpointBytes = 99;
const ipcIoTimeout = Duration(seconds: 5);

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

final class _TruncatedFrame extends FormatException {
  const _TruncatedFrame() : super('Truncated frame');
}

final class LengthFrameDecoder {
  LengthFrameDecoder({this.maxBytes = maxIpcFrameBytes}) : _response = false {
    _validateFrameBudget(maxBytes);
  }

  LengthFrameDecoder.history() : maxBytes = maxIpcFrameBytes, _response = true;

  final bool _response;
  final int maxBytes;
  final Uint8List _header = Uint8List(4);
  int _offset = 0;
  Uint8List? _payload;

  List<Uint8List> add(Iterable<int> chunk, {bool singleFrame = false}) {
    final frames = <Uint8List>[];
    if (chunk is Uint8List) {
      read(chunk, frames.add, maxFrames: singleFrame ? 1 : null);
    } else {
      // Do not materialize a lazy input before validating its length prefix.
      final input = Uint8List(1);
      for (final byte in chunk) {
        if (byte < 0 || byte > 255) {
          throw const FormatException('Invalid frame byte');
        }
        input[0] = byte;
        read(
          input,
          frames.add,
          maxFrames: singleFrame ? 1 - frames.length : null,
        );
      }
    }
    return frames;
  }

  /// Deliver in wire order so a bad later frame cannot undo an earlier reply.
  /// Only requests already outstanding can authorize bytes in this chunk.
  void read(Uint8List chunk, void Function(Uint8List) emit, {int? maxFrames}) {
    var start = 0;
    while (start < chunk.length) {
      if (maxFrames != null && maxFrames <= 0) {
        throw const FormatException('Unexpected response frame');
      }
      final target = _payload ?? _header;
      final count = (chunk.length - start).clamp(0, target.length - _offset);
      target.setRange(_offset, _offset + count, chunk, start);
      start += count;
      _offset += count;
      if (_offset < target.length) return;
      _offset = 0;
      if (_payload == null) {
        final length = _response
            ? historyFrameLength(_header)
            : ByteData.sublistView(_header).getUint32(0, Endian.big);
        if (length == 0 || length > maxBytes) {
          throw const FormatException('Invalid frame length');
        }
        _payload = Uint8List(length);
        continue;
      }
      _payload = null;
      if (maxFrames != null) maxFrames--;
      if (maxFrames == 0 && start < chunk.length) {
        throw const FormatException('Unexpected response frame');
      }
      emit(target);
    }
  }

  void finish() {
    if (_offset != 0 || _payload != null) {
      throw const _TruncatedFrame();
    }
  }

  void reset() {
    _offset = 0;
    _payload = null;
  }
}

void _validateFrameBudget(int maxBytes) {
  if (maxBytes <= 0 || maxBytes > maxIpcFrameBytes) {
    throw ArgumentError.value(maxBytes, 'maxBytes');
  }
}

// The length includes the status byte, followed by a nonempty JSON payload.
// Validate before allocating a TCP body or viewing a native response buffer.
int historyFrameLength(Uint8List header) {
  if (header.length != 4) throw const FormatException('Invalid frame header');
  final size = ByteData.sublistView(header).getUint32(0, Endian.big);
  if (size < 2 || size > maxIpcFrameBytes) {
    throw const FormatException('Invalid response length');
  }
  return size;
}

Uint8List encodeHistoryRequest(Object request) {
  final bytes = utf8.encode(jsonEncode(request));
  final maxBytes = request is DesktopCommand
      ? maxDesktopIpcRequestBytes
      : maxIpcRequestBytes;
  if (bytes.isEmpty || bytes.length > maxBytes) {
    if (request is DesktopCommandSaveProvider) {
      bytes.fillRange(0, bytes.length, 0);
    }
    throw const FormatException('Invalid request length');
  }
  return bytes;
}

abstract base class HistoryPipe {
  final _done = Completer<void>();
  Future<void> get done => _done.future;
  bool get isClosed => _done.isCompleted;

  Future<void> close() async {
    if (isClosed) return;
    _done.complete();
    await closeTransport();
  }

  Future<void> closeTransport();
  Future<T> request<T>(Object message);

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

  static String defaultUnixEndpoint() =>
      unixEndpointForHome(Platform.environment['HOME']);

  static const desktop = 'flint:desktop';

  static Future<HistoryPipe> connect(
    String endpoint, {
    void Function(HistoryPipe)? onOpening,
    UnixSocketHost? unixHost,
  }) async {
    final unix =
        unixHost ?? (Platform.isWindows ? null : const UnixSocketHost());
    if (unix != null) {
      if (endpoint == desktop) endpoint = unixEndpointForHome(unix.home);
      validateUnixEndpoint(endpoint);
    } else if (endpoint != desktop) {
      validateEndpoint(endpoint);
    }
    final port = ReceivePort();
    final replies = StreamIterator(port);
    _NativeHistoryPipe? opening;
    try {
      await Isolate.spawn(
        _serve,
        (endpoint, port.sendPort, unix),
        onExit: port.sendPort,
        onError: port.sendPort,
        debugName: 'flint-history',
      );
      while (await replies.moveNext()) {
        final first = replies.current;
        if (first case (SendPort cancel,)) {
          opening = _NativeHistoryPipe(replies, cancel);
          onOpening?.call(opening);
          if (opening.isClosed) throw const PipeOpeningCancelled();
          continue;
        }
        // An isolate exit delivers null, not a stream done event.
        if (first == null) throw const PipeDisconnected();
        if (first is SendPort) {
          final pipe = opening ?? _NativeHistoryPipe(replies);
          if (pipe.isClosed) throw const PipeOpeningCancelled();
          pipe._requests = first;
          return pipe;
        }
        if (first is PipeDisconnected || first is FormatException) {
          throw first;
        }
        if (first is List) {
          throw StateError('History worker failed to start');
        }
      }
      // The owner cancelled the reply iterator while waiting for the dial.
      throw const PipeOpeningCancelled();
    } catch (_) {
      await opening?.close();
      port.close();
      rethrow;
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
    final page = await this.request<HistoryPage>(request);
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
      return await pipe.send(command);
    } finally {
      await pipe.close();
    }
  }

  Future<DesktopReply> send(DesktopCommand command) =>
      request<DesktopReply>(command);

  Future<EventPage> subscribe(SessionCursor cursor) =>
      request(Subscribe(cursor: cursor));
  Future<EventPage> replay(EventQuery query) => request(query);

  Future<TerminalBatch?> terminal(DesktopCommandReadTerminal query) =>
      TerminalBatch.read(query, send);
}

// Exactly one request may be outstanding on the native pipe. Keep blocking
// Windows I/O and bounded JSON decode on its long-lived worker.
final class _NativeHistoryPipe extends HistoryPipe {
  _NativeHistoryPipe(this._responses, [this._cancel]);

  final SendPort? _cancel;
  SendPort? _requests;
  final StreamIterator<dynamic> _responses;
  bool _busy = false;

  @override
  Future<T> request<T>(Object message) async {
    final requests = _requests;
    if (isClosed || requests == null) throw const PipeDisconnected();
    if (_busy) throw StateError('A pipe request is already outstanding');
    _busy = true;
    try {
      requests.send(message);
      if (!await _responses.moveNext() || isClosed) {
        throw const PipeDisconnected();
      }
      final result = _responses.current;
      if (result is T) return result;
      if (result is BackendError) throw result;
      if (result is FormatException || result is PipeDisconnected) throw result;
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

  @override
  Future<TerminalBatch?> terminal(DesktopCommandReadTerminal query) async {
    final result = await request<(TerminalBatch?,)>((query,));
    return result.$1;
  }

  @override
  Future<void> closeTransport() async {
    (_cancel ?? _requests)?.send(null);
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
    HistoryPipeOpener? openPipe,
  }) async {
    if (openPipe == null && command != null) {
      return DesktopReviewSession._(command, () async {});
    }
    final pipe =
        await (openPipe?.call() ?? HistoryPipe.connect(HistoryPipe.desktop));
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

void _serve((String, SendPort, UnixSocketHost?) init) async {
  final (endpoint, output, unix) = init;
  _HistoryTransport? transport;
  final requests = ReceivePort();
  ReceivePort? cancel;
  try {
    if (unix == null) {
      final pipe = _WindowsPipe();
      transport = pipe;
      pipe.connect(
        endpoint == HistoryPipe.desktop
            ? HistoryPipe.desktop
            : endpoint.substring(HistoryPipe._prefix.length),
      );
    } else {
      // A normal request queues behind a long poll. Cancellation must also
      // reach a worker still waiting for its first socket or a peer reply.
      final connection = UnixSocketConnection(unix);
      cancel = ReceivePort()
        ..listen((_) {
          connection.cancel();
          transport?.dispose();
          requests.close();
        });
      output.send((cancel.sendPort,));
      transport = UnixSocketPipe(await connection.open(endpoint));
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
    output.send(error);
  } on _TruncatedFrame {
    // EOF mid-reply loses the connection, just like a short native read or
    // loopback EOF. Resume subscriptions only from their accepted cursor.
    output.send(const PipeDisconnected());
  } on FormatException {
    output.send(const FormatException('Invalid history frame'));
  } finally {
    cancel?.close();
    transport?.dispose();
    requests.close();
  }
}

/// Sequential, framed Unix transport. The socket is owned by this pipe.
final class UnixSocketPipe implements _HistoryTransport {
  UnixSocketPipe(this._socket) {
    // Keep reading between requests. Pausing after a reply would allow an
    // unsolicited chunk to become the next command's acknowledgement.
    _input = _socket.listen(
      _onData,
      onError: (Object _) => dispose(),
      onDone: _onDone,
    );
    unawaited(
      _socket.done.then<void>((_) {}, onError: (Object _) => dispose()),
    );
  }

  final Socket _socket;
  late final StreamSubscription<Uint8List> _input;
  final LengthFrameDecoder _decoder = LengthFrameDecoder.history();
  Completer<Uint8List>? _pending;
  Exception? _failure;
  bool _busy = false;

  static Future<UnixSocketPipe> connect(String path) async =>
      UnixSocketPipe(await UnixSocketConnection().open(path));

  @override
  Future<Object> exchange(Object request) async {
    if (_failure case final failure?) throw failure;
    if (_busy) throw StateError('A socket request is already outstanding');
    _busy = true;
    final reply = _pending = Completer<Uint8List>();
    try {
      // Observe both futures immediately, including read errors during flush.
      await Future.wait<void>([
        reply.future,
        _write(request),
      ], eagerError: true).timeout(ipcIoTimeout);
      return decodeIpcResponse(request, await reply.future);
    } on FormatException catch (error) {
      _fail(error);
      rethrow;
    } on TimeoutException {
      dispose();
      throw const PipeDisconnected();
    } catch (_) {
      dispose();
      rethrow;
    } finally {
      _busy = false;
    }
  }

  Future<void> _write(Object request) async {
    final bytes = encodeHistoryRequest(request);
    Uint8List? requestFrame;
    try {
      requestFrame = encodeLengthFrame(bytes);
      _socket.add(requestFrame);
      await _socket.flush();
    } on SocketException {
      throw const PipeDisconnected();
    } on StateError {
      // IOSink can already be closed when the peer disconnects.
      throw const PipeDisconnected();
    } finally {
      if (request is DesktopCommandSaveProvider) {
        bytes.fillRange(0, bytes.length, 0);
        requestFrame?.fillRange(0, requestFrame.length, 0);
      }
    }
  }

  void _onData(Uint8List chunk) {
    if (chunk.isEmpty) return;
    final pending = _pending;
    if (pending == null) {
      _fail(const FormatException('Unexpected response frame'));
      return;
    }
    try {
      final frames = _decoder.add(chunk, singleFrame: true);
      if (frames.isEmpty) return;
      _pending = null;
      pending.complete(frames.single);
    } on FormatException catch (error) {
      _fail(error);
    }
  }

  void _onDone() {
    try {
      _decoder.finish();
      dispose();
    } on FormatException catch (error) {
      _fail(error);
    }
  }

  void _fail(Exception error) {
    if (_failure != null) return;
    _failure = error;
    _decoder.reset();
    _pending?.completeError(error);
    _pending = null;
    unawaited(_input.cancel());
    _socket.destroy();
  }

  @override
  void dispose() => _fail(const PipeDisconnected());
}

// All transports receive a status byte followed by UTF-8 JSON. A complete
// backend rejection keeps the connection usable, a malformed frame does not.
Object decodeIpcResponse(Object request, Uint8List payload) {
  if (payload.length < 2 || payload.length > maxIpcFrameBytes) {
    throw const FormatException('Invalid response length');
  }
  if (payload.first > 1) throw const FormatException('Unknown frame status');
  try {
    final value = jsonDecode(utf8.decode(Uint8List.sublistView(payload, 1)));
    if (payload.first == 1) return BackendError.fromJson(value);
    return switch (request) {
      DesktopCommand() => DesktopReply.fromJson(value),
      HistoryQuery() => HistoryPage.fromJson(value),
      Subscribe() || EventQuery() => EventPage.fromJson(value),
      _ => throw const FormatException('Unknown request type'),
    };
  } on FormatException {
    // UTF-8 and JSON parsers can attach the original response to the error.
    throw const FormatException('Invalid history frame');
  }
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

  @override
  Object exchange(Object request) {
    final bytes = encodeHistoryRequest(request);
    _buffer.asTypedList(bytes.length).setAll(0, bytes);
    final frame = _query(_handle, _buffer, bytes.length);
    if (request is DesktopCommandSaveProvider) {
      _buffer.asTypedList(bytes.length).fillRange(0, bytes.length, 0);
      bytes.fillRange(0, bytes.length, 0);
    }
    if (frame == nullptr) throw const PipeDisconnected();
    try {
      // FlintQuery guarantees a complete frame before transferring ownership.
      final size = historyFrameLength(frame.asTypedList(4));
      return decodeIpcResponse(request, (frame + 4).asTypedList(size));
    } finally {
      _free(frame);
    }
  }

  @override
  void dispose() {
    if (_handle != nullptr) _close(_handle);
    _free(_buffer);
  }
}
