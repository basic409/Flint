import 'dart:async';
import 'dart:collection';
import 'dart:io';
import 'dart:typed_data';

import '../generated/protocol.dart';
import 'history_pipe.dart';
import 'remote_profiles.dart';

/// The daemon responds in wire order, without request IDs. A failed frame
/// invalidates the entire queue. A decoded backend rejection consumes one slot.
final class LoopbackTcpPipe extends HistoryPipe {
  LoopbackTcpPipe._();

  static const _timeout = Duration(seconds: 5);
  ConnectionTask<Socket>? _connecting;
  Socket? _socket;
  StreamSubscription<Uint8List>? _input;
  final _pending = Queue<({Object request, Completer<Object> reply})>();
  Timer? _deadline;
  final _header = Uint8List(4);
  Uint8List? _body;
  int _offset = 0;

  static Future<LoopbackTcpPipe> connect(
    DaemonEndpointProfile profile, {
    void Function(HistoryPipe)? onOpening,
  }) async {
    final address = loopbackAddressFor(profile);
    final pipe = LoopbackTcpPipe._();
    try {
      onOpening?.call(pipe);
      if (pipe.isClosed) throw const PipeDisconnected();
      // Own the deadline so teardown cancels it even while startConnect is
      // still waiting to return a cancellable task. _open owns late delivery.
      pipe._deadline = Timer(_timeout, pipe.close);
      await Future.any([pipe._open(address, profile.port!), pipe.done]);
      if (pipe.isClosed) throw const PipeDisconnected();
      pipe._deadline?.cancel();
      pipe._deadline = null;
      return pipe;
    } on Object {
      await pipe.close();
      throw const PipeDisconnected();
    }
  }

  Future<void> _open(InternetAddress address, int port) async {
    final task = await Socket.startConnect(address, port);
    if (isClosed) {
      task.cancel();
    } else {
      _connecting = task;
    }
    final socket = await task.socket;
    _connecting = null;
    if (isClosed) {
      socket.destroy();
      throw const PipeDisconnected();
    }
    _socket = socket;
    unawaited(
      socket.done.then<void>((_) => close(), onError: (Object _) => close()),
    );
    _input = socket.listen(
      _read,
      onDone: close,
      onError: (Object _) => close(),
    );
  }

  @override
  Future<T> request<T>(Object message) async {
    final socket = _socket;
    if (isClosed || socket == null) throw const PipeDisconnected();
    final bytes = encodeHistoryRequest(message);
    final frame = Uint8List(4 + bytes.length);
    ByteData.sublistView(frame).setUint32(0, bytes.length, Endian.big);
    frame.setRange(4, frame.length, bytes);
    if (message is DesktopCommandSaveProvider) {
      bytes.fillRange(0, bytes.length, 0);
    }

    final reply = Completer<Object>();
    _pending.add((request: message, reply: reply));
    _deadline ??= Timer(_timeout, close);
    try {
      // Enqueue and write atomically with respect to other callers.
      socket.add(frame);
    } on Object {
      unawaited(close());
    }
    return await reply.future as T;
  }

  void _read(Uint8List chunk) {
    var start = 0;
    while (!isClosed && start < chunk.length) {
      if (_pending.isEmpty) {
        unawaited(close());
        return;
      }
      final target = _body ?? _header;
      final count = (chunk.length - start).clamp(0, target.length - _offset);
      target.setRange(_offset, _offset + count, chunk, start);
      start += count;
      _offset += count;
      if (_offset < target.length) return;
      _offset = 0;
      if (_body == null) {
        try {
          _body = Uint8List(historyFrameLength(_header));
        } on FormatException {
          _invalidFrame();
          return;
        }
        continue;
      }

      _body = null;
      final head = _pending.first;
      final Object result;
      try {
        result = decodeHistoryResponse(head.request, target);
      } on Object {
        _invalidFrame();
        return;
      }
      _pending.removeFirst();
      _deadline?.cancel();
      _deadline = _pending.isEmpty ? null : Timer(_timeout, close);
      if (result is BackendError) {
        head.reply.completeError(result);
      } else {
        head.reply.complete(result);
      }
    }
  }

  void _invalidFrame() {
    _pending.removeFirst().reply.completeError(
      const FormatException('Invalid history frame'),
    );
    unawaited(close());
  }

  @override
  Future<void> closeTransport() async {
    _deadline?.cancel();
    _deadline = null;
    _connecting?.cancel();
    _connecting = null;
    _body = null;
    while (_pending.isNotEmpty) {
      _pending.removeFirst().reply.completeError(const PipeDisconnected());
    }
    _socket?.destroy();
    _socket = null;
    final input = _input;
    _input = null;
    await input?.cancel();
  }
}
