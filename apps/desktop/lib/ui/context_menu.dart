import 'dart:math' as math;

import 'package:flutter/foundation.dart' show defaultTargetPlatform;
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'primitives.dart';
import 'tokens.dart';

typedef FlintActionAvailability = ({
  Listenable changes,
  String? Function() reason,
});

final class FlintMenuAction {
  const FlintMenuAction({
    required this.label,
    required this.icon,
    required this.onTap,
    required this.shortcut,
    this.availability,
  });

  factory FlintMenuAction.copy(String text, {String label = '复制'}) {
    final mac = defaultTargetPlatform == TargetPlatform.macOS;
    return FlintMenuAction(
      label: label,
      icon: FlintGlyph.copy,
      shortcut: SingleActivator(
        LogicalKeyboardKey.keyC,
        control: !mac,
        meta: mac,
      ),
      onTap: () => Clipboard.setData(ClipboardData(text: text)),
    );
  }

  const FlintMenuAction.inspect(VoidCallback open)
    : this(
        label: '在检查器打开',
        icon: FlintGlyph.fileCode,
        shortcut: const SingleActivator(LogicalKeyboardKey.keyO),
        onTap: open,
      );

  String get hint {
    final key = shortcut.trigger;
    final label = key == LogicalKeyboardKey.delete
        ? 'Del'
        : key == LogicalKeyboardKey.backspace
        ? '⌫'
        : key.keyLabel;
    if (shortcut.meta) return '⌘$label';
    return shortcut.control ? 'Ctrl+$label' : label;
  }

  final SingleActivator shortcut;
  final String label;
  final FlintGlyph icon;
  final VoidCallback onTap;
  final FlintActionAvailability? availability;
}

/// A turn supplies its own actions. While the reader has selected text,
/// leave secondary clicks to the SelectionArea's selection toolbar.
class FlintMessageMenu extends InheritedNotifier<ValueNotifier<bool>> {
  const FlintMessageMenu({
    super.key,
    required ValueNotifier<bool> selecting,
    required this.actions,
    required super.child,
  }) : super(notifier: selecting);

  final List<FlintMenuAction> Function(String text, String? language) actions;

  static GestureTapUpCallback? fileTap(
    BuildContext context,
    String path, {
    VoidCallback? open,
  }) => _secondaryTap(
    context,
    (_) => [
      FlintMenuAction.copy(path, label: '复制路径'),
      if (open != null) FlintMenuAction.inspect(open),
    ],
  );

  static GestureTapUpCallback? _secondaryTap(
    BuildContext context,
    List<FlintMenuAction> Function(FlintMessageMenu) items,
  ) {
    final menu = context.dependOnInheritedWidgetOfExactType<FlintMessageMenu>();
    if (menu == null || menu.notifier!.value) return null;
    return (details) => showFlintActionMenu(
      context: context,
      anchor: details.globalPosition,
      items: items(menu),
    );
  }

  @override
  bool updateShouldNotify(FlintMessageMenu oldWidget) =>
      actions != oldWidget.actions || super.updateShouldNotify(oldWidget);
}

class FlintMessageTarget extends StatelessWidget {
  const FlintMessageTarget({
    super.key,
    required this.text,
    this.language,
    required this.child,
  });

  final String text;
  final String? language;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onSecondaryTapUp: FlintMessageMenu._secondaryTap(
        context,
        (menu) => menu.actions(text, language),
      ),
      child: child,
    );
  }
}

/// Anchored action popover matching `FlintPopoverMenu`.
void showFlintActionMenu({
  required BuildContext context,
  required Offset anchor,
  required List<FlintMenuAction> items,
}) {
  if (items.isEmpty) return;
  final focus = FlintMenuFocus.of(context);
  late final ContextMenuController controller;
  controller = ContextMenuController(
    onRemove: () => focus?.activeMenus.remove(controller),
  );
  focus?.activeMenus.add(controller);
  controller.show(
    context: context,
    contextMenuBuilder: (_) => _ActionMenuOverlay(
      anchor: anchor,
      items: items,
      onDismiss: (action) {
        controller.remove();
        // A streaming update can replace the source row during the fade.
        focus?.resolve()?.requestFocus();
        if (context.mounted && action?.availability?.reason() == null) {
          action?.onTap();
        }
      },
    ),
  );
}

class _ActionMenuOverlay extends StatefulWidget {
  const _ActionMenuOverlay({
    required this.anchor,
    required this.items,
    required this.onDismiss,
  });

  final Offset anchor;
  final List<FlintMenuAction> items;
  final ValueChanged<FlintMenuAction?> onDismiss;

  @override
  State<_ActionMenuOverlay> createState() => _ActionMenuOverlayState();
}

class _ActionMenuOverlayState extends State<_ActionMenuOverlay>
    with SingleTickerProviderStateMixin {
  late final AnimationController _anim = AnimationController(
    vsync: this,
    duration: FlintMotion.menuOpen,
    reverseDuration: FlintMotion.menuClose,
  );
  late final CurvedAnimation _curved = CurvedAnimation(
    parent: _anim,
    curve: FlintMotion.easeOut,
    reverseCurve: FlintMotion.easeExit,
  );
  final _focus = FocusScopeNode(
    traversalEdgeBehavior: TraversalEdgeBehavior.closedLoop,
  );
  bool _closing = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (MediaQuery.disableAnimationsOf(context)) {
      _anim.value = _closing ? 0 : 1;
    } else if (_anim.isDismissed && !_closing) {
      _anim.forward();
    }
  }

  @override
  void dispose() {
    _focus.dispose();
    _curved.dispose();
    _anim.dispose();
    super.dispose();
  }

  void _close([FlintMenuAction? action]) {
    if (_closing) return;
    _closing = true;
    // Keep key events inside the menu until it is actually gone.
    void dismiss() {
      if (!mounted) return;
      _focus.unfocus(disposition: UnfocusDisposition.previouslyFocusedChild);
      widget.onDismiss(action);
    }

    if (MediaQuery.disableAnimationsOf(context)) {
      dismiss();
    } else {
      _anim.reverse().whenCompleteOrCancel(dismiss);
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final screen = MediaQuery.sizeOf(context);
    const inset = 8.0;
    const padding = 5.0;
    const spacing = 3.0;
    final width = math.min(224.0, math.max(0.0, screen.width - 2 * inset));
    final height = math.min(
      widget.items.length * (FlintButtonSize.toolbar.height + spacing) +
          2 * padding -
          spacing,
      math.max(0.0, screen.height - 2 * inset),
    );
    final flipUp = widget.anchor.dy + height > screen.height - inset;
    final left = widget.anchor.dx.clamp(
      inset,
      math.max(inset, screen.width - width - inset),
    );
    final top = (widget.anchor.dy - (flipUp ? height : 0)).clamp(
      inset,
      math.max(inset, screen.height - height - inset),
    );
    final first = widget.items
        .where((item) => item.availability?.reason() == null)
        .firstOrNull;

    return FocusScope(
      node: _focus,
      autofocus: true,
      onKeyEvent: (_, event) {
        if (_closing) return KeyEventResult.handled;
        if (event is KeyUpEvent) return KeyEventResult.ignored;
        if (event is KeyDownEvent) {
          for (final item in widget.items) {
            if (item.shortcut.accepts(event, HardwareKeyboard.instance)) {
              if (item.availability?.reason() == null) _close(item);
              return KeyEventResult.handled;
            }
          }
        }
        if (event.logicalKey == LogicalKeyboardKey.arrowDown) {
          _focus.focusedChild?.nextFocus();
          return KeyEventResult.handled;
        }
        if (event.logicalKey == LogicalKeyboardKey.arrowUp) {
          _focus.focusedChild?.previousFocus();
          return KeyEventResult.handled;
        }
        if (event.logicalKey == LogicalKeyboardKey.escape) {
          _close();
          return KeyEventResult.handled;
        }
        return KeyEventResult.ignored;
      },
      child: Stack(
        children: [
          Positioned.fill(
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: _close,
              onSecondaryTap: _close,
            ),
          ),
          Positioned(
            left: snapToPixel(context, left.toDouble()),
            top: snapToPixel(context, top.toDouble()),
            width: width,
            height: height,
            child: AnimatedBuilder(
              animation: _curved,
              builder: (context, child) {
                final t = _curved.value.clamp(0.0, 1.0);
                final dy = snapToPixel(
                  context,
                  (flipUp ? 6.0 : -6.0) * (1.0 - t),
                );
                return Transform.translate(offset: Offset(0, dy), child: child);
              },
              child: FadeTransition(
                opacity: _curved,
                child: Material(
                  key: const ValueKey('flint-context-menu'),
                  color: p.popover,
                  shape: p.popoverShape(FlintButtonSize.radius + 5),
                  clipBehavior: Clip.antiAlias,
                  child: SingleChildScrollView(
                    primary: false,
                    padding: const EdgeInsets.all(padding),
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      spacing: spacing,
                      children: [
                        for (final item in widget.items)
                          _ActionMenuRow(
                            item: item,
                            autofocus: item == first,
                            onTap: () => _close(item),
                          ),
                      ],
                    ),
                  ),
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _ActionMenuRow extends StatelessWidget {
  const _ActionMenuRow({
    required this.item,
    required this.onTap,
    required this.autofocus,
  });

  final bool autofocus;

  final FlintMenuAction item;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final availability = item.availability;
    if (availability == null) return _enabled(context);
    return ListenableBuilder(
      listenable: availability.changes,
      builder: (context, _) {
        final reason = availability.reason();
        if (reason == null) return _enabled(context);
        return FlintButton(
          size: FlintButtonSize.toolbar,
          label: item.label,
          icon: item.icon,
          alignment: Alignment.centerLeft,
          showLockBadge: true,
          disabledTooltip: reason,
          onPressed: null,
        );
      },
    );
  }

  Widget _enabled(BuildContext context) {
    final p = FlintPalette.of(context);
    final fg = p.fg;
    final row = SizedBox(
      height: FlintButtonSize.toolbar.height,
      child: TextButton(
        autofocus: autofocus,
        onFocusChange: (focused) {
          // Focus traversal normally scrolls in the direction of travel.
          // Wrapping from the first row to the last reverses that direction.
          if (focused) {
            Scrollable.ensureVisible(context, alignment: 0.5);
          }
        },
        onPressed: onTap,
        style: ButtonStyle(
          animationDuration: FlintMotion.resolve(context, FlintMotion.press),
          padding: const WidgetStatePropertyAll(
            EdgeInsets.symmetric(horizontal: 10),
          ),
          shape: WidgetStatePropertyAll(
            RoundedRectangleBorder(
              borderRadius: BorderRadius.circular(FlintButtonSize.radius),
            ),
          ),
          overlayColor: const WidgetStatePropertyAll(Colors.transparent),
          backgroundColor: WidgetStateProperty.resolveWith((states) {
            final pressed = states.contains(WidgetState.pressed);
            if (!pressed && !states.contains(WidgetState.hovered)) {
              return Colors.transparent;
            }
            return pressed ? p.popoverActive : p.popoverHover;
          }),
          side: const WidgetStatePropertyAll(BorderSide.none),
        ),
        child: Row(
          spacing: 8,
          children: [
            if (MediaQuery.sizeOf(context).width >= 120)
              FlintIcon(item.icon, size: 14, color: fg),
            Expanded(
              child: Text(
                item.label,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: FlintText.style(
                  size: 13,
                  weight: FontWeight.w500,
                  color: fg,
                ),
              ),
            ),
            if (MediaQuery.sizeOf(context).width >= 200)
              Text(
                item.hint,
                maxLines: 1,
                style: FlintText.style(size: 12, color: p.muted),
              ),
          ],
        ),
      ),
    );
    return FlintFocusRing(radius: 7, child: row);
  }
}
