import 'package:flint/ui/tokens.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

/// Neutrals have a slight blue bias, including interpolated control states.
final isCoolNeutral = predicate<Color>(
  (color) =>
      (color.r - color.g).abs() < 0.001 &&
      color.b >= color.g &&
      color.b - color.g <= 9 / 255 + 0.001,
  'a cool neutral with at most nine levels of blue tint',
);

final isFlintSurface = anyOf(
  isCoolNeutral,
  isIn({
    for (final p in [FlintPalette.light, FlintPalette.dark]) ...[
      p.diffAddBg,
      p.diffDelBg,
      p.dangerBg,
    ],
  }),
);

final isDesktopCursor = isIn(const [
  MouseCursor.defer,
  SystemMouseCursors.basic,
  SystemMouseCursors.click,
  SystemMouseCursors.text,
  SystemMouseCursors.resizeColumn,
]);

Finder keyboardHighlight(Color color) => find.byWidgetPredicate((widget) {
  if (widget case DecoratedBox(
    position: DecorationPosition.foreground,
    decoration: BoxDecoration(border: final border),
  )) {
    return border == Border.all(color: color);
  }
  return false;
});
