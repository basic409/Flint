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

typedef HistoryPipeOpener = Future<HistoryPipe> Function();

const maxHistoryFrameBytes = 16 * 1024 * 1024;

// The length includes the status byte, followed by a nonempty JSON payload.
// Validate before allocating a TCP body or viewing a native response buffer.
int historyFrameLength(Uint8List header) {
  if (header.length != 4) throw const FormatException('Invalid frame header');
  final size = ByteData.sublistView(header).getUint32(0, Endian.big);
  if (size < 2 || size > maxHistoryFrameBytes) {
    throw const FormatException('Invalid response length');
  }
  return size;
}

Uint8List encodeHistoryRequest(Object request) {
  final bytes = utf8.encode(jsonEncode(request));
  if (bytes.isEmpty ||
      bytes.length > (request is DesktopCommand ? 400 * 1024 : 1024)) {
    throw const FormatException('Invalid request length');
  }
  return bytes;
}

Object decodeHistoryResponse(Object request, Uint8List frame) {
  if (frame.length < 2 || frame.length > maxHistoryFrameBytes) {
    throw const FormatException('Invalid response length');
  }
  final status = frame.first;
  if (status > 1) throw const FormatException('Unknown frame status');
  final value = jsonDecode(utf8.decode(Uint8List.sublistView(frame, 1)));
  if (status == 1) return BackendError.fromJson(value);
  return switch (request) {
    DesktopCommand() => DesktopReply.fromJson(value),
    HistoryQuery() => HistoryPage.fromJson(value),
    _ => EventPage.fromJson(value),
  };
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

  static const desktop = 'flint:desktop';

  static Future<HistoryPipe> connect(String endpoint) async {
    if (endpoint != desktop) validateEndpoint(endpoint);
    final port = ReceivePort();
    final replies = StreamIterator(port);
    try {
      await Isolate.spawn(
        _serve,
        (
          endpoint == desktop ? desktop : endpoint.substring(_prefix.length),
          port.sendPort,
        ),
        onExit: port.sendPort,
        onError: port.sendPort,
        debugName: 'flint-history',
      );
      if (await replies.moveNext()) {
        final first = replies.current;
        if (first is SendPort) {
          return _WindowsHistoryPipe(first, replies);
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
final class _WindowsHistoryPipe extends HistoryPipe {
  _WindowsHistoryPipe(this._requests, this._responses);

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

void _serve((String, SendPort) init) async {
  final (suffix, output) = init;
  final transport = _WindowsPipe();
  final requests = ReceivePort();
  try {
    transport.connect(suffix);
    output.send(requests.sendPort);
    await for (final request in requests) {
      if (request == null) break;
      if (request case (DesktopCommandReadTerminal query,)) {
        try {
          final batch = await TerminalBatch.read(query, transport.exchange);
          output.send((batch,));
        } on BackendError catch (error) {
          output.send(error);
        }
      } else {
        output.send(transport.exchange(request));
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
    transport.dispose();
    requests.close();
  }
}

final class _WindowsPipe {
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
      return decodeHistoryResponse(request, (frame + 4).asTypedList(size));
    } finally {
      _free(frame);
    }
  }

  void dispose() {
    if (_handle != nullptr) _close(_handle);
    _free(_buffer);
  }
}
