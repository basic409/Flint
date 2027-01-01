import 'dart:async';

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
    required this.onChanged,
  });

  final DaemonEndpointProfile profile;
  final Future<DesktopReply> Function(DesktopCommand)? commandOverride;
  final void Function() onChanged;
  late final supervisor = ConnectionSupervisor(
    connect: _connect,
    disconnect: _disconnect,
    shouldRetry: (error) =>
        error is BackendErrorUnavailable ||
        (error is PipeDisconnected &&
            error is! DesktopDaemonMismatch &&
            error is! DesktopDaemonMissing),
    onChanged: onChanged,
  );
  ConnectionStatus get status => supervisor.status;
  late DesktopReplySessions initialSessions;
  Set<HistoryPipe> _pipes = {};
  HistoryPipe? _control;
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
    if (commandOverride == null &&
        profile.kind == DaemonEndpointKind.loopbackTcp) {
      final pipe = await _open();
      if (pipes != _pipes) throw const PipeDisconnected();
      _control = pipe;
    }
    // Only the read-only session catalog is repeated on reconnect.
    final reply = await _send(const DesktopCommandSessions());
    if (pipes != _pipes || _control?.isClosed == true) {
      throw const PipeDisconnected();
    }
    if (reply is! DesktopReplySessions) throw const FormatException();
    initialSessions = reply;
  }

  Future<HistoryPipe> openPipe() async {
    if (status.phase != ConnectionPhase.connected) {
      throw const PipeDisconnected();
    }
    return _open();
  }

  Future<DesktopReply> _send(DesktopCommand request) async {
    if (commandOverride case final command?) return command(request);
    if (_control case final pipe?) return pipe.send(request);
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

  void _disconnect() {
    final pipes = _pipes;
    _pipes = {};
    _control = null;
    for (final pipe in pipes) {
      unawaited(pipe.close());
    }
  }

  void dispose() {
    _disposed = true;
    supervisor.dispose();
  }
}
