import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const desktopCursors = [
  MouseCursor.defer,
  SystemMouseCursors.basic,
  SystemMouseCursors.click,
  SystemMouseCursors.text,
  SystemMouseCursors.resizeColumn,
];

Finder keyboardHighlight(Color color) => find.byWidgetPredicate((widget) {
  if (widget case DecoratedBox(
    position: DecorationPosition.foreground,
    decoration: BoxDecoration(border: final border),
  )) {
    return border == Border.all(color: color);
  }
  return false;
});
