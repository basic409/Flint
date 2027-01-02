import 'dart:async';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flutter_test/flutter_test.dart';

EventDelta event(String sequence, {String session = 's', Payload? payload}) =>
    EventDelta(
      eventId: 'e$sequence',
      sessionId: session,
      taskId: 't',
      turnId: 'turn',
      sequence: WireU64(sequence),
      timestamp: WireU64('1'),
      payload: payload ?? const PayloadTextDelta(text: '文'),
    );

void main() {
  test(
    'stops at a gap, discards duplicates and waits for consumption',
    () async {
      final feed = SessionFeed(
        'local',
        SessionCursor(sessionId: 's', after: WireU64('9')),
      );
      final barrier = Completer<void>();
      final accepted = <String>[];
      final first = feed.consume(
        EventPage(
          head: WireU64('12'),
          events: [event('9'), event('10'), event('12')],
        ),
        (delta) async {
          accepted.add(delta.sequence.value);
          await barrier.future;
        },
      );
      expect(accepted, ['10']);
      expect(feed.cursor.after!.value, '9');
      barrier.complete();
      expect(await first, isTrue);
      expect(feed.cursor.after!.value, '10');
      final page = EventPage(
        head: WireU64('12'),
        events: [
          event('10'),
          event(
            '11',
            payload: const PayloadApprovalRequested(
              requestId: 'r',
              callId: 'c',
              operation: 'write',
              target: '文件',
              arguments: [],
              impact: 'update',
              risk: '写入工作区文件',
            ),
          ),
          event(
            '12',
            payload: const PayloadTaskStateChanged(state: TaskState.completed),
          ),
        ],
      );
      await expectLater(
        feed.consume(page, (_) => throw StateError('consumer failed')),
        throwsStateError,
      );
      expect(feed.cursor.after!.value, '10');
      expect(
        await feed.consume(page, (delta) => accepted.add(delta.sequence.value)),
        isFalse,
      );
      expect(accepted, ['10', '11', '12']);
      expect(feed.cursor.after!.value, '12');
      await feed.close();
    },
  );

  test('checks session and head without narrowing the sequence', () async {
    final feed = SessionFeed(
      'local',
      SessionCursor(sessionId: 's', after: WireU64('18446744073709551614')),
    );
    final max = WireU64('18446744073709551615');
    for (final page in [
      EventPage(
        head: max,
        events: [event(max.value, session: 'other')],
      ),
      EventPage(head: WireU64('9'), events: []),
      EventPage(head: feed.cursor.after!, events: [event(max.value)]),
      EventPage(head: max, events: List.filled(33, event(max.value))),
    ]) {
      await expectLater(
        feed.consume(page, (_) => fail('unexpected delivery')),
        throwsFormatException,
      );
    }
    expect(
      await feed.consume(
        EventPage(head: max, events: [event(max.value)]),
        (_) {},
      ),
      isFalse,
    );
    expect(feed.cursor.after, max);
  });

  test(
    'rejects arbitrary endpoint paths before opening the transport',
    () async {
      for (final path in [
        'history.sqlite3',
        r'\\server\pipe\flint-history-',
        r'\\.\pipe\other',
      ]) {
        await expectLater(HistoryPipe.connect(path), throwsFormatException);
      }
    },
  );
}
