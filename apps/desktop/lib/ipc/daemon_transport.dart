import 'dart:async';

import 'package:flutter/foundation.dart';

import '../generated/protocol.dart';
import 'connection_supervisor.dart';
import 'history_pipe.dart';
import 'loopback_tcp_pipe.dart';
import 'remote_profiles.dart';

/// One immutable destination per workbench. Control, long polling, paging and
/// connection-bound reviews have separate handles but share a lifetime.
final class DaemonTransport {
  DaemonTransport(
    this.profile, {
    this.commandOverride,
    this.startDaemon,
    required this.onChanged,
  });

  final DaemonEndpointProfile profile;
  final Future<DesktopReply> Function(DesktopCommand)? commandOverride;
  final Future<void> Function()? startDaemon;
  final void Function() onChanged;
  late final supervisor = ConnectionSupervisor(
    connect: _connect,
    disconnect: _disconnect,
    shouldRetry: (error) =>
        error is BackendErrorUnavailable ||
        (error is PipeDisconnected &&
            error is! DesktopDaemonMismatch &&
            error is! DesktopDaemonMissing &&
            error is! DesktopDaemonPermissionDenied),
    onChanged: onChanged,
  );
  ConnectionStatus get status => supervisor.status;
  // Measure existing control requests only. A manual probe, long poll or a
  // connection handshake would describe a different round trip.
  final _latencyMs = ValueNotifier<int?>(null);
  ValueListenable<int?> get latencyMs => _latencyMs;
  late DesktopReplySessions initialSessions;
  Set<HistoryPipe> _pipes = {};
  HistoryPipe? _control;
  Completer<void>? _startupWait;
  bool _disposed = false;

  // Keep the profile store's Flutter dependency out of the standalone
  // history probe, which compiles HistoryPipe and SessionFeed with Dart.
  static Future<HistoryPipe> connectProfile(
    DaemonEndpointProfile profile, {
    void Function(HistoryPipe)? onOpening,
  }) async {
    switch (profile.kind) {
      case DaemonEndpointKind.localDefault:
        final error = validateDaemonEndpointProfile(profile);
        if (error != null) throw FormatException(error);
        return HistoryPipe.connect(HistoryPipe.desktop);
      case DaemonEndpointKind.loopbackTcp:
        return LoopbackTcpPipe.connect(profile, onOpening: onOpening);
      case DaemonEndpointKind.unixSocket:
        throw UnsupportedError('Unix socket');
    }
  }

  Future<HistoryPipe> _open() async {
    if (_disposed) throw const PipeDisconnected();
    final pipes = _pipes;
    void track(HistoryPipe pipe) {
      if (!pipes.add(pipe)) return;
      unawaited(
        pipe.done.then((_) {
          pipes.remove(pipe);
          if (_control == pipe) {
            supervisor.connectionLost(const PipeDisconnected());
          }
        }),
      );
    }

    final HistoryPipe pipe;
    try {
      pipe = await connectProfile(profile, onOpening: track);
    } on PipeDisconnected catch (error) {
      // Local commands each open a new handle. Only a failed open signals
      // daemon loss. A lost acknowledgement can be reconciled immediately
      // on another handle, without interrupting unrelated subscriptions.
      if (pipes == _pipes && profile.kind == DaemonEndpointKind.localDefault) {
        supervisor.connectionLost(error);
      }
      rethrow;
    }
    if (pipes != _pipes || pipe.isClosed) {
      await pipe.close();
      throw const PipeDisconnected();
    }
    track(pipe);
    return pipe;
  }

  Future<void> _connect() async {
    final pipes = _pipes;
    if (commandOverride != null) {
      // Embedded clients use the same destination rules as the wire transport.
      final error = validateDaemonEndpointProfile(profile);
      if (error != null) throw FormatException(error);
      if (!profile.enabled) throw const FormatException('连接已停用。');
      if (profile.kind == DaemonEndpointKind.unixSocket) {
        throw UnsupportedError('Unix socket');
      }
    } else if (profile.kind == DaemonEndpointKind.loopbackTcp) {
      final pipe = await _open();
      if (pipes != _pipes || pipe.isClosed) throw const PipeDisconnected();
      _control = pipe;
    }
    // Only the read-only session catalog is repeated on reconnect.
    final reply = await _bootstrapSessions();
    if (pipes != _pipes || _control?.isClosed == true) {
      throw const PipeDisconnected();
    }
    if (reply is! DesktopReplySessions) throw const FormatException();
    initialSessions = reply;
  }

  Future<DesktopReply> _bootstrapSessions() async {
    const sessions = DesktopCommandSessions();
    final pipes = _pipes;
    final start = startDaemon;
    try {
      return await _send(sessions);
    } on DesktopDaemonMissing {
      // Only initial startup or an explicit retry may launch the bundled
      // daemon. Automatic reconnects and other commands never start it.
      if (pipes != _pipes ||
          profile.kind != DaemonEndpointKind.localDefault ||
          status.attempt != 0 ||
          start == null) {
        rethrow;
      }
    }
    await start();
    final clock = Stopwatch()..start();
    while (pipes == _pipes && clock.elapsed < const Duration(seconds: 5)) {
      // Disconnect completes the wait and cancels its timeout on profile change.
      final wait = _startupWait = Completer<void>();
      await wait.future.timeout(
        const Duration(milliseconds: 50),
        onTimeout: () {},
      );
      if (pipes != _pipes) break;
      _startupWait = null;
      try {
        return await _send(sessions);
      } on DesktopDaemonMissing {
        // The child has not bound its socket yet.
      }
    }
    throw const PipeDisconnected();
  }

  Future<HistoryPipe> openPipe() async {
    // Disconnect clears the control channel before notifying listeners. A
    // synchronous listener may still see 'connected' during that transition.
    if (status.phase != ConnectionPhase.connected ||
        (profile.kind == DaemonEndpointKind.loopbackTcp &&
            _control?.isClosed != false)) {
      throw const PipeDisconnected();
    }
    return _open();
  }

  Future<DesktopReply> _send(DesktopCommand request) async {
    if (commandOverride case final command?) return command(request);
    if (profile.kind == DaemonEndpointKind.loopbackTcp) {
      // A listener may run during teardown before the next status is visible.
      // Never open a one-shot connection in place of a lost control channel.
      final pipe = _control;
      if (pipe == null || pipe.isClosed) throw const PipeDisconnected();
      final clock = Stopwatch()..start();
      final reply = await pipe.send(request);
      if (pipe == _control && !pipe.isClosed) {
        _latencyMs.value = clock.elapsedMilliseconds;
      }
      return reply;
    }
    // Native commands retain their original one-shot worker and handle.
    final pipe = await _open();
    try {
      return await pipe.send(request);
    } finally {
      await pipe.close();
    }
  }

  Future<DesktopReply> command(DesktopCommand request) async {
    if (_disposed || status.phase != ConnectionPhase.connected) {
      throw const PipeDisconnected();
    }
    final pipes = _pipes;
    final reply = await _send(request);
    if (pipes != _pipes) throw const PipeDisconnected();
    return reply;
  }

  void retry() {
    // A settings action can outlive the failed attempt or even its profile.
    if (!_disposed && status.canRetry) supervisor.reconnectNow();
  }

  void _disconnect() {
    final pipes = _pipes;
    _pipes = {};
    _startupWait?.complete();
    _startupWait = null;
    _control = null;
    for (final pipe in pipes) {
      unawaited(pipe.close());
    }
    if (!_disposed) _latencyMs.value = null;
  }

  void dispose() {
    if (_disposed) return;
    _disposed = true;
    supervisor.dispose();
    _latencyMs.dispose();
  }
}
