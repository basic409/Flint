import 'package:material_ui/material_ui.dart';

import '../budget_monitor.dart';
import 'primitives.dart';
import 'tokens.dart';

class FlintBudgetBanner extends StatelessWidget {
  const FlintBudgetBanner({
    super.key,
    required this.alert,
    this.onCompact,
    this.compactDisabledTooltip,
    this.onDismiss,
  });

  final FlintBudgetAlert alert;
  final VoidCallback? onCompact;
  final String? compactDisabledTooltip;

  /// The caller owns the current turn and resets dismissal on a new turn.
  final VoidCallback? onDismiss;

  @override
  Widget build(BuildContext context) {
    if (alert.severity == FlintBudgetSeverity.none) {
      return const SizedBox.shrink();
    }
    final p = FlintPalette.of(context);
    final compact =
        alert.suggestCompact &&
            (onCompact != null || compactDisabledTooltip != null)
        ? FlintButton(
            size: FlintButtonSize.compact,
            label: '立即压缩',
            onPressed: onCompact,
            disabledTooltip: compactDisabledTooltip,
            showLockBadge: true,
            tonal: true,
          )
        : null;

    return FlintFadeIn(
      offsetY: 2,
      duration: FlintMotion.fast,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
        decoration: BoxDecoration(
          color: p.popover,
          borderRadius: BorderRadius.circular(12),
        ),
        child: LayoutBuilder(
          builder: (context, constraints) {
            final narrow = constraints.maxWidth < 380;
            return Row(
              spacing: 8,
              children: [
                SizedBox.square(
                  dimension: 20,
                  child: CircularProgressIndicator(
                    value: alert.ratio,
                    semanticsLabel: alert.shouldConfirmNextTurn
                        ? '预算使用率'
                        : '上下文占用',
                    color: p.fg,
                    backgroundColor: p.elevated,
                    strokeWidth: 2.5,
                  ),
                ),
                Expanded(
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.start,
                    spacing: 4,
                    children: [
                      Text(
                        alert.title,
                        style: FlintText.style(
                          monospace: !alert.shouldConfirmNextTurn,
                          size: 13,
                          weight: FontWeight.w600,
                          color: p.fg,
                        ),
                      ),
                      Text(
                        alert.subtitle,
                        style: FlintText.style(
                          monospace: alert.shouldConfirmNextTurn,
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
                    size: FlintButtonSize.compact,
                    icon: FlintGlyph.close,
                    tooltip: '本轮不再提醒',
                    onPressed: onDismiss,
                  ),
              ],
            );
          },
        ),
      ),
    );
  }
}

class FlintCostReminderDialog extends StatefulWidget {
  const FlintCostReminderDialog({super.key, this.limit});

  final double? limit;

  @override
  State<FlintCostReminderDialog> createState() =>
      _FlintCostReminderDialogState();
}

class _FlintCostReminderDialogState extends State<FlintCostReminderDialog> {
  late final _amount = TextEditingController(
    text: widget.limit?.toString() ?? '',
  );
  final _focus = FocusNode();

  @override
  void dispose() {
    _amount.dispose();
    _focus.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Dialog(
      elevation: 0,
      backgroundColor: p.popover,
      surfaceTintColor: Colors.transparent,
      constraints: const BoxConstraints(maxWidth: 380),
      insetPadding: const EdgeInsets.all(16),
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(16)),
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 12,
          children: [
            Text(
              '会话费用提醒',
              style: FlintText.style(
                size: 16,
                weight: FontWeight.w600,
                color: p.fg,
              ),
            ),
            Text(
              '费用达到上限的 85% 时提醒，仅在本次启动期间生效。费用不完整时不提醒。',
              style: FlintText.style(size: 13, height: 1.5, color: p.muted),
            ),
            FlintField(
              controller: _amount,
              focusNode: _focus,
              hint: '费用上限（美元）',
            ),
            Wrap(
              alignment: WrapAlignment.end,
              spacing: 8,
              runSpacing: 8,
              children: [
                if (widget.limit != null)
                  FlintButton(
                    label: '关闭提醒',
                    danger: true,
                    onPressed: () => Navigator.pop(context, 0.0),
                  ),
                FlintButton(
                  label: '取消',
                  tonal: true,
                  onPressed: () => Navigator.pop(context),
                ),
                ValueListenableBuilder(
                  valueListenable: _amount,
                  builder: (context, value, _) {
                    final amount = double.tryParse(value.text.trim());
                    return FlintButton(
                      label: '保存',
                      primary: true,
                      disabledTooltip: '请输入大于零的金额',
                      onPressed: amount != null && amount.isFinite && amount > 0
                          ? () => Navigator.pop(context, amount)
                          : null,
                    );
                  },
                ),
              ],
            ),
          ],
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
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(16)),
      constraints: const BoxConstraints(maxWidth: 380),
      insetPadding: const EdgeInsets.all(16),
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(16),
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
            Container(
              padding: const EdgeInsets.all(12),
              decoration: BoxDecoration(
                color: p.surface,
                borderRadius: BorderRadius.circular(8),
              ),
              child: Text(
                alert.subtitle,
                style: FlintText.style(
                  size: 13,
                  height: 1.5,
                  monospace: true,
                  color: p.fg,
                ),
              ),
            ),
            const SizedBox(height: 12),
            Text('继续发送这条消息吗？', style: FlintText.style(size: 14, color: p.fg)),
            const SizedBox(height: 16),
            Wrap(
              alignment: WrapAlignment.end,
              spacing: 8,
              runSpacing: 8,
              children: [
                FlintButton(
                  label: '取消',
                  tonal: true,
                  onPressed: () => Navigator.of(context).pop(false),
                ),
                FlintButton(
                  label: '继续发送',
                  primary: true,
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
