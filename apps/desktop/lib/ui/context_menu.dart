import 'dart:math' as math;

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'tokens.dart';

@immutable
class FlintContextMenuItem {
  const FlintContextMenuItem({
    required this.label,
    required this.onSelected,
    this.shortcut,
    this.startsGroup = false,
    this.danger = false,
  });

  final String label;
  final VoidCallback? onSelected;
  final String? shortcut;
  final bool startsGroup;
  final bool danger;
}

/// Secondary click for a region, or [show] for an existing keyboard trigger.
/// A modal route owns dismissal and restores the previous focus on Escape.
class FlintContextMenu extends StatelessWidget {
  const FlintContextMenu({super.key, required this.items, required this.child});

  final List<FlintContextMenuItem> items;
  final Widget child;

  static Future<void> show(
    BuildContext context, {
    required List<FlintContextMenuItem> items,
    Offset? globalPosition,
  }) async {
    if (items.isEmpty) return;
    final overlay =
        Navigator.of(context).overlay!.context.findRenderObject() as RenderBox;
    final target = context.findRenderObject()! as RenderBox;
    final origin = overlay.globalToLocal(
      globalPosition ?? target.localToGlobal(Offset.zero),
    );
    final anchor = origin & (globalPosition == null ? target.size : Size.zero);
    final selected = await showGeneralDialog<FlintContextMenuItem>(
      context: context,
      useRootNavigator: false,
      barrierDismissible: true,
      barrierLabel: '关闭菜单',
      barrierColor: Colors.transparent,
      transitionDuration: Duration.zero,
      pageBuilder: (context, _, _) => Stack(
        children: [
          Positioned.fill(
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              onSecondaryTap: () => Navigator.of(context).pop(),
              onTap: () => Navigator.of(context).pop(),
            ),
          ),
          CustomSingleChildLayout(
            delegate: _MenuPosition(anchor),
            child: _MenuBody(items: items),
          ),
        ],
      ),
    );
    if (context.mounted) selected?.onSelected?.call();
  }

  @override
  Widget build(BuildContext context) {
    if (items.isEmpty) return child;
    return Focus(
      canRequestFocus: false,
      includeSemantics: false,
      onKeyEvent: (_, event) {
        if (event is! KeyDownEvent ||
            !(event.logicalKey == LogicalKeyboardKey.contextMenu ||
                const SingleActivator(
                  LogicalKeyboardKey.f10,
                  shift: true,
                ).accepts(event, HardwareKeyboard.instance))) {
          return KeyEventResult.ignored;
        }
        show(context, items: items);
        return KeyEventResult.handled;
      },
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onSecondaryTapUp: (details) =>
            show(context, items: items, globalPosition: details.globalPosition),
        child: child,
      ),
    );
  }
}

class _MenuPosition extends SingleChildLayoutDelegate {
  const _MenuPosition(this.anchor);

  final Rect anchor;
  static const _margin = 6.0;

  @override
  BoxConstraints getConstraintsForChild(BoxConstraints constraints) =>
      BoxConstraints(
        maxWidth: math.min(
          288.0,
          math.max(0.0, constraints.maxWidth - _margin * 2),
        ),
        maxHeight: math.max(0.0, constraints.maxHeight - _margin * 2),
      );

  @override
  Offset getPositionForChild(Size size, Size childSize) {
    // Prefer the lower left of a keyboard trigger. Flip around the entire
    // trigger (or the pointer) before clamping into a very small window.
    final maxX = math.max(_margin, size.width - childSize.width - _margin);
    final maxY = math.max(_margin, size.height - childSize.height - _margin);
    final x = anchor.left <= maxX
        ? anchor.left
        : anchor.right - childSize.width;
    final y = anchor.bottom <= maxY
        ? anchor.bottom
        : anchor.top - childSize.height;
    return Offset(x.clamp(_margin, maxX), y.clamp(_margin, maxY));
  }

  @override
  bool shouldRelayout(_MenuPosition oldDelegate) =>
      oldDelegate.anchor != anchor;
}

class _MenuBody extends StatefulWidget {
  const _MenuBody({required this.items});

  final List<FlintContextMenuItem> items;

  @override
  State<_MenuBody> createState() => _MenuBodyState();
}

class _MenuBodyState extends State<_MenuBody> {
  late final _nodes = [for (final _ in widget.items) FocusNode()];
  int _index = -1;

  @override
  void dispose() {
    for (final node in _nodes) {
      node.dispose();
    }
    super.dispose();
  }

  void _move(int step) {
    final length = widget.items.length;
    var i = _index < 0 && step < 0 ? 0 : _index;
    for (var n = 0; n < length; n++) {
      i = (i + step) % length;
      if (widget.items[i].onSelected == null) continue;
      _index = i;
      _nodes[i].requestFocus();
      Scrollable.ensureVisible(_nodes[i].context!, alignment: 0.5);
      break;
    }
  }

  KeyEventResult _onKey(FocusNode node, KeyEvent event) {
    if (event is KeyUpEvent) return KeyEventResult.ignored;
    final key = event.logicalKey;
    if (key == LogicalKeyboardKey.escape) {
      Navigator.of(context).pop();
    } else if (key == LogicalKeyboardKey.arrowUp ||
        key == LogicalKeyboardKey.arrowDown ||
        key == LogicalKeyboardKey.tab) {
      _move(
        key == LogicalKeyboardKey.arrowUp ||
                key == LogicalKeyboardKey.tab &&
                    HardwareKeyboard.instance.isShiftPressed
            ? -1
            : 1,
      );
    } else if (key == LogicalKeyboardKey.enter ||
        key == LogicalKeyboardKey.numpadEnter) {
      if (_index < 0) _move(1);
      if (_index >= 0) Navigator.of(context).pop(widget.items[_index]);
    } else {
      return KeyEventResult.ignored;
    }
    return KeyEventResult.handled;
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Material(
      key: const ValueKey('flint-context-menu'),
      color: p.popover,
      borderRadius: BorderRadius.circular(8),
      child: Focus(
        autofocus: true,
        onKeyEvent: _onKey,
        child: SingleChildScrollView(
          primary: false,
          padding: const EdgeInsets.all(5),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              for (final (i, item) in widget.items.indexed) ...[
                if (i > 0 && item.startsGroup) const SizedBox(height: 6),
                _row(i, item, p),
              ],
            ],
          ),
        ),
      ),
    );
  }

  Widget _row(int i, FlintContextMenuItem item, FlintPalette p) {
    final enabled = item.onSelected != null;
    final color = !enabled
        ? p.muted
        : item.danger
        ? p.dangerFg
        : p.fg;
    return MouseRegion(
      onHover: enabled
          ? (_) {
              if (_index != i) {
                _index = i;
                _nodes[i].requestFocus();
              }
            }
          : null,
      child: TextButton(
        focusNode: _nodes[i],
        onPressed: enabled ? () => Navigator.of(context).pop(item) : null,
        style: ButtonStyle(
          animationDuration: Duration.zero,
          minimumSize: const WidgetStatePropertyAll(Size(0, 30)),
          padding: const WidgetStatePropertyAll(
            EdgeInsets.symmetric(horizontal: 10),
          ),
          shape: WidgetStatePropertyAll(
            RoundedRectangleBorder(
              borderRadius: BorderRadius.circular(FlintButtonSize.radius),
            ),
          ),
          mouseCursor: WidgetStatePropertyAll(
            enabled ? SystemMouseCursors.click : SystemMouseCursors.basic,
          ),
          overlayColor: const WidgetStatePropertyAll(Colors.transparent),
          backgroundColor: WidgetStateProperty.resolveWith(
            (states) => states.contains(WidgetState.pressed)
                ? p.popoverActive
                : states.contains(WidgetState.focused)
                ? p.popoverHover
                : Colors.transparent,
          ),
        ),
        child: LayoutBuilder(
          builder: (context, bounds) => Row(
            spacing: 8,
            children: [
              Expanded(
                child: Text(
                  item.label,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: FlintText.style(
                    size: 13,
                    color: color,
                    weight: item.danger ? FontWeight.w600 : FontWeight.w500,
                  ),
                ),
              ),
              if (item.shortcut case final shortcut?)
                ConstrainedBox(
                  constraints: BoxConstraints(maxWidth: bounds.maxWidth * 0.42),
                  child: Text(
                    shortcut,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: FlintText.style(size: 12, color: p.muted),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}
