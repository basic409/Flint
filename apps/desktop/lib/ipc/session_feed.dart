import 'dart:async';

import '../generated/protocol.dart';
import 'history_pipe.dart';

/// Keep one cursor per bound session. The consumer owns acknowledgement:
/// throwing or pausing in accept leaves that event eligible for redelivery.
final class SessionFeed {
  SessionFeed(this.endpoint, SessionCursor cursor, {this.openPipe})
    : _cursor = cursor;

  final String endpoint;
  final HistoryPipeOpener? openPipe;
  Future<HistoryPipe> connect({void Function(HistoryPipe)? onOpening}) {
    final open = openPipe;
    if (open == null) {
      return HistoryPipe.connect(endpoint, onOpening: onOpening);
    }
    if (open is CancellableHistoryPipeOpener) {
      return open(onOpening: onOpening);
    }
    return open();
  }

  SessionCursor _cursor;
  SessionCursor get cursor => _cursor;
  HistoryPipe? _active;
  bool _running = false;
  final _stopped = Completer<void>();

  Future<void> close() async {
    if (!_stopped.isCompleted) _stopped.complete();
    await _active?.close();
  }

  Future<void> follow({
    required FutureOr<void> Function(HistoryPage) synchronize,
    required FutureOr<void> Function(EventDelta) accept,
    required void Function() disconnected,
    void Function(bool)? onCaughtUp,
    bool Function(EventPage)? refreshHistory,
    void Function(HistoryPage, Duration)? onSnapshot,
  }) async {
    if (_running) throw StateError('Subscription already active');
    Future<void> sync(HistoryPipe pipe) async {
      final clock = onSnapshot == null ? null : (Stopwatch()..start());
      final snapshot = await pipe.page(cursor.sessionId);
      if (_stopped.isCompleted) return;
      await synchronize(snapshot);
      onSnapshot?.call(snapshot, clock!.elapsed);
    }

    _running = true;
    var delayMs = 100;
    try {
      while (!_stopped.isCompleted) {
        try {
          final pipe = await connect(
            onOpening: (opening) {
              if (_stopped.isCompleted) {
                unawaited(opening.close());
              } else {
                _active = opening;
              }
            },
          );
          _active = pipe;
          if (_stopped.isCompleted) break;
          await sync(pipe);
          var catchUp = false;
          while (!_stopped.isCompleted) {
            final replaying = catchUp;
            final page = catchUp
                ? await pipe.replay(
                    EventQuery(
                      sessionId: cursor.sessionId,
                      after: cursor.after ?? WireU64('0'),
                      limit: 32,
                    ),
                  )
                : await pipe.subscribe(cursor);
            if (_stopped.isCompleted) break;
            // A new turn's prompt and the final published answer live in
            // history. Refresh once per batch before accepting its events.
            if (refreshHistory?.call(page) ?? false) {
              await sync(pipe);
              if (_stopped.isCompleted) break;
            }
            final before = cursor.after;
            catchUp = await consume(page, accept);
            if (!_stopped.isCompleted) onCaughtUp?.call(!catchUp);
            if (replaying && catchUp && before == cursor.after) {
              // A persistent hole must never be acknowledged or cause a spin.
              throw const FormatException('Missing replay page');
            }
            delayMs = 100;
          }
          // A consumer can close the feed from inside its final callback.
          // Only a transport failure should enter the reconnect path.
          break;
        } on PipeDisconnected {
          if (_stopped.isCompleted) break;
        } on BackendErrorUnavailable {
          if (_stopped.isCompleted) break;
        } finally {
          await _active?.close();
          _active = null;
        }
        if (_stopped.isCompleted) break;
        disconnected();
        await _stopped.future.timeout(
          Duration(milliseconds: delayMs),
          onTimeout: () {},
        );
        delayMs = (delayMs * 2).clamp(100, 2000);
      }
    } finally {
      _running = false;
    }
  }

  /// Returns true when the next demand must repair a gap or drain a backlog
  /// via EventQuery.after. Never buffer the suffix across a gap.
  Future<bool> consume(
    EventPage page,
    FutureOr<void> Function(EventDelta) accept,
  ) async {
    var after = BigInt.parse(cursor.after?.value ?? '0');
    final head = BigInt.parse(page.head.value);
    if (head < after || page.events.length > 32) {
      throw const FormatException('Invalid session head or event count');
    }
    for (final event in page.events) {
      if (_stopped.isCompleted) return false;
      final sequence = BigInt.parse(event.sequence.value);
      if (event.sessionId != cursor.sessionId ||
          sequence > head ||
          sequence == BigInt.zero) {
        throw const FormatException('Invalid event identity');
      }
      if (sequence <= after) continue;
      if (sequence != after + BigInt.one) return true;
      await accept(event);
      _cursor = SessionCursor(
        sessionId: cursor.sessionId,
        after: event.sequence,
      );
      after = sequence;
    }
    return after < head;
  }
}
