import 'package:material_ui/material_ui.dart';

import 'tokens.dart';

typedef LineDelta = ({int added, int removed});

LineDelta? totalLines(Iterable<LineDelta?> deltas) {
  var added = 0;
  var removed = 0;
  for (final delta in deltas.nonNulls) {
    added += delta.added;
    removed += delta.removed;
  }
  if (added == 0 && removed == 0) return null;
  return (added: added, removed: removed);
}

class LineDeltaLabel extends StatelessWidget {
  const LineDeltaLabel(this.delta, {super.key, this.compact = false});

  final LineDelta delta;
  final bool compact;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return FittedBox(
      fit: BoxFit.scaleDown,
      child: Text.rich(
        TextSpan(
          children: [
            TextSpan(
              text: '+${delta.added}',
              style: TextStyle(color: p.diffAddFg),
            ),
            const TextSpan(text: ' '),
            TextSpan(
              text: '-${delta.removed}',
              style: TextStyle(color: p.diffDelFg),
            ),
          ],
        ),
        maxLines: 1,
        style: FlintText.style(
          size: compact ? 11 : 12,
          weight: FontWeight.w600,
          monospace: true,
        ),
      ),
    );
  }
}
