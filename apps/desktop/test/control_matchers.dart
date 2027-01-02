import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

/// Enabled controls, neutral disabled controls, text fields and panel dividers.
final isControlCursor = isIn(const <MouseCursor>[
  MouseCursor.defer,
  SystemMouseCursors.basic,
  SystemMouseCursors.click,
  SystemMouseCursors.text,
  SystemMouseCursors.resizeColumn,
]);
