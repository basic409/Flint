import 'package:material_ui/material_ui.dart';

import '../budget_monitor.dart';
import 'primitives.dart';
import 'tokens.dart';

class FlintBudgetBanner extends StatelessWidget {
  const FlintBudgetBanner({
    super.key,
    required this.alert,
    this.onCompact,
    this.onDismiss,
  });

  final FlintBudgetAlert alert;
  final VoidCallback? onCompact;

  /// The caller owns the current turn and resets dismissal on a new turn.
  final VoidCallback? onDismiss;

  @override
  Widget build(BuildContext context) {
    if (alert.severity == FlintBudgetSeverity.none) {
      return const SizedBox.shrink();
    }
    final p = FlintPalette.of(context);
    final compact = alert.suggestCompact && onCompact != null
        ? FlintButton(
            label: '压缩对话',
            onPressed: onCompact,
            tonal: true,
            height: 30,
            fontSize: 13,
          )
        : null;

    return FlintFadeIn(
      offsetY: 2,
      duration: FlintMotion.fast,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 9),
        decoration: BoxDecoration(
          color: p.popover,
          border: Border.all(color: p.active),
          borderRadius: BorderRadius.circular(12),
        ),
        child: LayoutBuilder(
          builder: (context, constraints) {
            final narrow = constraints.maxWidth < 380;
            return Row(
              spacing: 10,
              children: [
                SizedBox.square(
                  dimension: 20,
                  child: CircularProgressIndicator(
                    value: alert.ratio,
                    semanticsLabel: alert.shouldConfirmNextTurn
                        ? '预算使用率'
                        : '上下文占用',
                    color: p.fg,
                    backgroundColor: p.active,
                    strokeWidth: 2.5,
                  ),
                ),
                Expanded(
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.start,
                    spacing: 3,
                    children: [
                      Text(
                        alert.title,
                        style: FlintText.style(
                          size: 13,
                          weight: FontWeight.w600,
                          color: p.fg,
                        ),
                      ),
                      Text(
                        alert.subtitle,
                        style: FlintText.style(
                          size: 12,
                          height: 1.4,
                          color: p.muted,
                        ),
                      ),
                      if (narrow && compact != null) compact,
                    ],
                  ),
                ),
                if (!narrow && compact != null) compact,
                if (onDismiss != null)
                  FlintButton(
                    icon: FlintGlyph.close,
                    tooltip: '本轮不再提醒',
                    onPressed: onDismiss,
                    height: 28,
                    iconSize: 14,
                  ),
              ],
            );
          },
        ),
      ),
    );
  }
}

class FlintNextTurnBudgetDialog extends StatelessWidget {
  const FlintNextTurnBudgetDialog({super.key, required this.alert});

  final FlintBudgetAlert alert;

  /// Call from the send action only. Dismissing the dialog keeps the draft.
  static Future<bool> show({
    required BuildContext context,
    required FlintBudgetAlert alert,
  }) async {
    if (!alert.shouldConfirmNextTurn) return true;
    final dark = Theme.of(context).brightness == Brightness.dark;
    final result = await showDialog<bool>(
      context: context,
      barrierColor: Colors.black.withValues(alpha: dark ? 0.52 : 0.26),
      animationStyle: MediaQuery.disableAnimationsOf(context)
          ? AnimationStyle.noAnimation
          : const AnimationStyle(
              duration: FlintMotion.overlayOpen,
              reverseDuration: FlintMotion.overlayClose,
              curve: FlintMotion.easeOut,
            ),
      builder: (_) => FlintNextTurnBudgetDialog(alert: alert),
    );
    return result == true;
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Dialog(
      elevation: 0,
      backgroundColor: p.popover,
      surfaceTintColor: Colors.transparent,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(16),
        side: BorderSide(color: p.active),
      ),
      constraints: const BoxConstraints(maxWidth: 380),
      insetPadding: const EdgeInsets.all(20),
      child: SingleChildScrollView(
        padding: const EdgeInsets.fromLTRB(22, 20, 22, 18),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(
              alert.title,
              style: FlintText.style(
                size: 16,
                weight: FontWeight.w600,
                color: p.fg,
              ),
            ),
            const SizedBox(height: 8),
            Text(
              '${alert.subtitle}继续发送这条消息吗？',
              style: FlintText.style(size: 13.5, height: 1.55, color: p.muted),
            ),
            const SizedBox(height: 20),
            Wrap(
              alignment: WrapAlignment.end,
              spacing: 8,
              runSpacing: 8,
              children: [
                FlintButton(
                  label: '取消',
                  tonal: true,
                  fontSize: 13,
                  onPressed: () => Navigator.of(context).pop(false),
                ),
                FlintButton(
                  label: '继续发送',
                  primary: true,
                  fontSize: 13,
                  onPressed: () => Navigator.of(context).pop(true),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}
