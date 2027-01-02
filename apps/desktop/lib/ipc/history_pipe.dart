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

final class DesktopDaemonPermissionDenied extends PipeDisconnected {
  const DesktopDaemonPermissionDenied();
}

typedef HistoryPipeOpener = Future<HistoryPipe> Function();

const int maxIpcFrameBytes = 16 * 1024 * 1024;
const int maxIpcRequestBytes = 1024;
const int maxDesktopIpcRequestBytes = 400 * 1024;
// DomainSocket::validate rejects 100 bytes and above on both Unix targets.
const int maxUnixEndpointBytes = 99;
const _ioTimeout = Duration(seconds: 5);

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

  List<Uint8List> add(Iterable<int> chunk, {bool singleFrame = false}) {
    final frames = <Uint8List>[];
    for (final byte in chunk) {
      if (byte < 0 || byte > 255) {
        throw const FormatException('Invalid frame byte');
      }
      if (_expectedLength == null) {
        if (singleFrame && frames.isNotEmpty) {
          throw const FormatException('Unexpected response frame');
        }
        _header[_headerLength++] = byte;
        if (_headerLength == _header.length) {
          _headerLength = 0;
          final length = ByteData.sublistView(_header).getUint32(0, Endian.big);
          if (length == 0 || length > maxBytes) {
            throw const FormatException('Invalid frame length');
          }
          _expectedLength = length;
          _payloadLength = 0;
          _payload = Uint8List(length);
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
  if (path.length > maxUnixEndpointBytes) {
    throw const FormatException('Invalid Unix history endpoint');
  }
  final bytes = utf8.encode(path);
  if (!path.startsWith('/') ||
      path.contains('//') ||
      path.endsWith('/') ||
      bytes.length > maxUnixEndpointBytes ||
      utf8.decode(bytes) != path ||
      path.runes.any((rune) => rune < 0x20 || (rune >= 0x7f && rune <= 0x9f)) ||
      path.split('/').any((part) => part == '.' || part == '..')) {
    throw const FormatException('Invalid Unix history endpoint');
  }
}

String defaultUnixEndpoint() =>
    unixEndpointForHome(Platform.environment['HOME']);

String unixEndpointForHome(String? home) {
  if (home == null ||
      !home.startsWith('/') ||
      home.length > maxUnixEndpointBytes) {
    throw const FormatException('Invalid Unix home directory');
  }
  final prefix = home.endsWith('/') ? home : '$home/';
  final path = '$prefix.flint/history.sock';
  _validateUnixEndpointPath(path);
  return path;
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

  static Future<HistoryPipe> connect(String endpoint) async {
    if (endpoint == desktop) {
      if (!Platform.isWindows) defaultUnixEndpoint();
    } else if (Platform.isWindows) {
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
          return _NativeHistoryPipe(first, replies);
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
  _NativeHistoryPipe(this._requests, this._responses);

  final SendPort _requests;
  final StreamIterator<dynamic> _responses;
  bool _busy = false;

  @override
  Future<T> request<T>(Object message) async {
    if (isClosed) throw const PipeDisconnected();
    if (_busy) throw StateError('A pipe request is already outstanding');
    _busy = true;
    try {
      _requests.send(message);
      if (!await _responses.moveNext() || isClosed) {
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

  @override
  Future<TerminalBatch?> terminal(DesktopCommandReadTerminal query) async {
    final result = await request<(TerminalBatch?,)>((query,));
    return result.$1;
  }

  @override
  Future<void> closeTransport() async {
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

void _serve((String, SendPort) init) async {
  final (endpoint, output) = init;
  _HistoryTransport? transport;
  final requests = ReceivePort();
  try {
    if (Platform.isWindows) {
      final pipe = _WindowsPipe();
      transport = pipe;
      pipe.connect(
        endpoint == HistoryPipe.desktop
            ? HistoryPipe.desktop
            : endpoint.substring(HistoryPipe._prefix.length),
      );
    } else {
      transport = await UnixSocketPipe.connect(
        endpoint == HistoryPipe.desktop ? defaultUnixEndpoint() : endpoint,
      );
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
  } on FormatException {
    output.send(const FormatException('Invalid history frame'));
  } finally {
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
  final LengthFrameDecoder _decoder = LengthFrameDecoder();
  Completer<Uint8List>? _pending;
  Exception? _failure;
  bool _busy = false;

  static Future<UnixSocketPipe> connect(String path) async {
    validateUnixEndpoint(path);
    try {
      _checkUnixPermissions(path);
      final socket = await Socket.connect(
        InternetAddress(path, type: InternetAddressType.unix),
        0,
        timeout: _ioTimeout,
      );
      return UnixSocketPipe(socket);
    } on SocketException catch (error) {
      throw unixConnectError(error.osError?.errorCode);
    } on FileSystemException catch (error) {
      throw _unixFileError(error.osError?.errorCode);
    } on UnsupportedError {
      throw const PipeDisconnected();
    }
  }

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
      ], eagerError: true).timeout(_ioTimeout);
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

// The daemon alone creates the private directory and reclaims stale sockets.
void _checkUnixPermissions(String path) {
  final parent = File(path).parent;
  // As in private-fs, macOS's system aliases are the only allowed links.
  final expected =
      Platform.isMacOS && RegExp(r'^/(var|tmp|etc)(/|$)').hasMatch(parent.path)
      ? '/private${parent.path}'
      : parent.path;
  const directoryMode = 0x1c0; // 0700
  const socketMode = 0x180; // 0600
  // A dangling store link must not be treated as a first launch.
  if (FileSystemEntity.isLinkSync(parent.path)) {
    throw const DesktopDaemonPermissionDenied();
  }
  final resolved = parent.resolveSymbolicLinksSync();
  final directory = parent.statSync();
  if (directory.type == FileSystemEntityType.notFound) {
    throw const DesktopDaemonMissing();
  }
  if (resolved != expected ||
      directory.type != FileSystemEntityType.directory ||
      directory.mode & 0xfff != directoryMode) {
    throw const DesktopDaemonPermissionDenied();
  }
  final socket = FileSystemEntity.typeSync(path, followLinks: false);
  if (socket == FileSystemEntityType.notFound) {
    // typeSync also returns notFound on EACCES. Preserve errno in that case.
    File(path).resolveSymbolicLinksSync();
    throw const DesktopDaemonMissing();
  }
  if (socket != FileSystemEntityType.unixDomainSock ||
      FileStat.statSync(path).mode & 0x1ff != socketMode) {
    throw const DesktopDaemonPermissionDenied();
  }
}

PipeDisconnected unixConnectError(int? errno, {bool? isMacOS}) {
  // Darwin's ECONNREFUSED is ENODATA on Linux. Only a refused connection
  // or a missing file should cause the desktop to launch a daemon.
  final refused = (isMacOS ?? Platform.isMacOS) ? 61 : 111;
  if (errno == refused) return const DesktopDaemonMissing();
  return _unixFileError(errno);
}

PipeDisconnected _unixFileError(int? errno) => switch (errno) {
  1 || 13 => const DesktopDaemonPermissionDenied(), // EPERM, EACCES
  2 => const DesktopDaemonMissing(), // ENOENT
  _ => const PipeDisconnected(),
};

// All transports receive a status byte followed by UTF-8 JSON. A complete
// backend rejection keeps the connection usable, a malformed frame does not.
Object decodeIpcResponse(Object request, Uint8List payload) {
  if (payload.length < 2 || payload.length > maxIpcFrameBytes) {
    throw const FormatException('Invalid response length');
  }
  if (payload.first > 1) throw const FormatException('Unknown frame status');
  final value = jsonDecode(utf8.decode(Uint8List.sublistView(payload, 1)));
  if (payload.first == 1) return BackendError.fromJson(value);
  return switch (request) {
    DesktopCommand() => DesktopReply.fromJson(value),
    HistoryQuery() => HistoryPage.fromJson(value),
    Subscribe() || EventQuery() => EventPage.fromJson(value),
    _ => throw const FormatException('Unknown request type'),
  };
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
