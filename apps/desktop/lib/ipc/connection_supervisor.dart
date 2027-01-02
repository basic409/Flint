import 'dart:async';

enum ConnectionPhase { connecting, connected, reconnecting, disconnected }

final class ConnectionStatus {
  const ConnectionStatus.connecting({int attempt = 0})
    : this._(ConnectionPhase.connecting, attempt: attempt);
  const ConnectionStatus.connected() : this._(ConnectionPhase.connected);
  const ConnectionStatus.reconnecting(int attempt, Duration nextRetryIn)
    : this._(
        ConnectionPhase.reconnecting,
        attempt: attempt,
        nextRetryIn: nextRetryIn,
      );
  const ConnectionStatus.disconnected(Object reason)
    : this._(ConnectionPhase.disconnected, reason: reason);

  const ConnectionStatus._(
    this.phase, {
    this.attempt = 0,
    this.nextRetryIn = Duration.zero,
    this.reason,
  });

  final ConnectionPhase phase;
  final int attempt;
  final Duration nextRetryIn;
  final Object? reason;

  bool get canRetry =>
      phase == ConnectionPhase.reconnecting ||
      phase == ConnectionPhase.disconnected;
}

/// One retry timer and one connection attempt per owner. The owner releases
/// both live and opening handles synchronously when disconnect is called.
final class ConnectionSupervisor {
  ConnectionSupervisor({
    required this.connect,
    required this.disconnect,
    required this.shouldRetry,
    required this.onChanged,
  });

  final Future<void> Function() connect;
  final void Function() disconnect;
  final bool Function(Object error) shouldRetry;
  final void Function() onChanged;
  ConnectionStatus _status = const ConnectionStatus.connecting();
  ConnectionStatus get status => _status;
  Timer? _retry;
  int _attempt = 0;
  int _generation = 0;
  bool _disposed = false;

  void reconnectNow() {
    if (_disposed) return;
    // A click from the retry pill can arrive after its timer has fired but
    // before the new frame hides the action. Keep that attempt in flight.
    if (_attempt > 0 && _status.phase == ConnectionPhase.connecting) return;
    _attempt = 0;
    final generation = _reset();
    unawaited(_start(generation));
  }

  int _reset() {
    // Owner callbacks can synchronously dispose or replace this attempt.
    final generation = ++_generation;
    _retry?.cancel();
    _retry = null;
    disconnect();
    return generation;
  }

  Future<void> _start(int generation) async {
    if (_disposed || _generation != generation) return;
    _retry = null;
    _status = ConnectionStatus.connecting(attempt: _attempt);
    onChanged();
    if (_generation != generation) return;
    try {
      await connect();
    } on Object catch (error) {
      if (_generation == generation) _failed(error);
      return;
    }
    if (_generation != generation) return;
    _attempt = 0;
    _status = const ConnectionStatus.connected();
    onChanged();
  }

  void connectionLost(Object reason) {
    if (!_disposed && _status.phase == ConnectionPhase.connected) {
      _failed(reason);
    }
  }

  void _failed(Object error) {
    final generation = _reset();
    if (_disposed || _generation != generation) return;
    final retry = shouldRetry(error);
    if (_disposed || _generation != generation) return;
    if (retry) {
      final delay = Duration(milliseconds: 500 << _attempt.clamp(0, 4));
      _status = ConnectionStatus.reconnecting(++_attempt, delay);
      _retry = Timer(delay, () => _start(generation));
    } else {
      _status = ConnectionStatus.disconnected(error);
    }
    onChanged();
  }

  void dispose() {
    if (_disposed) return;
    _disposed = true;
    _reset();
  }
}
