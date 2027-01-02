// Driven by the Rust export_dart tests. Keep the harness independent of Flutter.
import 'dart:convert';
import 'dart:io';

import 'package:flint/generated/protocol.dart';

final _decoders = <String, Object Function(Object?)>{
  'EventDelta': EventDelta.fromJson,
  'EventPage': EventPage.fromJson,
  'Payload': Payload.fromJson,
  'HistoryPage': HistoryPage.fromJson,
  'CostSnapshot': CostSnapshot.fromJson,
  'SessionCursor': SessionCursor.fromJson,
  'EventQuery': EventQuery.fromJson,
  'Subscribe': Subscribe.fromJson,
  'DesktopCommand': DesktopCommand.fromJson,
  'DesktopReply': DesktopReply.fromJson,
  'WorkspaceRuntimeEnv': WorkspaceRuntimeEnv.fromJson,
  'HistoryQuery': HistoryQuery.fromJson,
  'BackendError': BackendError.fromJson,
  'BackendControl': BackendControl.fromJson,
  'BackendCapabilities': BackendCapabilities.fromJson,
  'WorktreeJob': WorktreeJob.fromJson,
  'TrialReport': TrialReport.fromJson,
  'RenderTrace': RenderTrace.fromJson,
  'InlineText': InlineText.fromJson,
  'WireU64': WireU64.fromJson,
};

Object? _decode(Object? request) {
  if (request case [final String model, final input]) {
    final decode = _decoders[model];
    if (decode == null) throw StateError('No decoder for $model');
    try {
      return decode(input);
    } on FormatException {
      // Null denotes a rejected input. Every tested top-level type is non-null.
      return null;
    }
  }
  throw StateError('Invalid test envelope');
}

Future<void> main() async {
  final requests =
      jsonDecode(await stdin.transform(utf8.decoder).join()) as List;
  final max = WireU64('18446744073709551615');
  final response = [
    requests.map(_decode).toList(),
    const HistoryQuery(sessionId: '会话', before: 1951, limit: 50),
    SessionCursor(sessionId: '会话', after: max),
    const BackendControlReply(taskId: 't', requestId: 'r', approved: false),
    EventDelta(
      eventId: 'e',
      sessionId: '会话',
      taskId: 't',
      turnId: 'n',
      sequence: WireU64('9007199254740993'),
      timestamp: max,
      payload: const PayloadTextDelta(text: '中文\n🪨'),
    ),
  ];
  stdout.add(utf8.encode(jsonEncode(response)));
  await stdout.flush();
}
