import 'generated/protocol.dart' show Confidence, SessionUsageTotals;
import 'usage_summary.dart';

final class FlintBudgetConfig {
  const FlintBudgetConfig({
    this.contextWarnPercent = 80,
    this.sessionCostCapUsd,
    this.dailyCostCapUsd,
  });

  /// Whole percent, limited to 1–100 during evaluation.
  final int contextWarnPercent;

  /// Only positive, finite caps enable cost reminders.
  final double? sessionCostCapUsd;
  final double? dailyCostCapUsd;
}

enum FlintBudgetSeverity { none, contextHigh, costNearCap, costExceeded }

/// Kept by the shell when an idle session's live controller is evicted.
final class FlintSessionBudget {
  double? limitUsd;
  int? dismissedTurn;
  int? compactedTurn;
}

/// The validated ledger may have several confidence groups. Never compare
/// partial charges or a mixture of currencies against a dollar limit.
double? completeCostUsd(SessionUsageTotals totals) {
  for (final side in [totals.display, totals.original]) {
    if (side.unknownRequests.value != '0' ||
        side.subtotals.any((row) => row.currency != 'USD')) {
      continue;
    }
    return side.subtotals.fold<double>(
      0,
      (sum, row) => sum + double.parse(row.amount),
    );
  }
  return null;
}

final class FlintBudgetAlert {
  const FlintBudgetAlert._({
    required this.severity,
    required this.ratio,
    this.title = '',
    this.subtitle = '',
    this.suggestCompact = false,
  });

  final FlintBudgetSeverity severity;
  final String title;
  final String subtitle;

  /// Fraction of the selected cost cap, otherwise context occupancy.
  final double ratio;
  final bool suggestCompact;

  /// Only check when starting a new turn. In-flight work always continues.
  bool get shouldConfirmNextTurn =>
      severity == FlintBudgetSeverity.costNearCap ||
      severity == FlintBudgetSeverity.costExceeded;
}

/// Supply complete USD totals from the session and daily ledgers independently.
/// Pass null for unknown pricing, partial totals or other currencies.
FlintBudgetAlert evaluateBudgetAlert({
  FlintBudgetConfig config = const FlintBudgetConfig(),
  ContextMeter meter = const ContextMeter(),
  String? contextRole,
  double? sessionCostUsd,
  double? dailyCostUsd,
}) {
  const nearCap = 0.85;
  final contextRatio = meter.ratio ?? 0.0;
  final high = contextRatio >= config.contextWarnPercent.clamp(1, 100) / 100;
  final contextLabel = high
      ? '${contextRole == null ? '' : '$contextRole · '}${meter.previous ? '上次' : ''}上下文已用'
            '${meter.confidence == Confidence.estimated ? '约' : ''} ${meter.waterline}'
      : '';

  // Compare before clamping, so the larger overrun wins. Prefer the session
  // on ties and keep the context action available under a cost warning.
  FlintBudgetAlert? costAlert;
  var highest = 0.0;
  for (final (scope, spent, cap) in [
    ('本次会话', sessionCostUsd, config.sessionCostCapUsd),
    ('今日', dailyCostUsd, config.dailyCostCapUsd),
  ]) {
    if (spent == null ||
        !spent.isFinite ||
        spent < 0 ||
        cap == null ||
        !cap.isFinite ||
        cap <= 0) {
      continue;
    }
    final ratio = spent / cap;
    // Decimal inputs such as 0.0595 / 0.07 can round one ULP below 85%.
    if (ratio < nearCap - 1e-16 || ratio <= highest) continue;
    highest = ratio;
    final reached = spent >= cap;
    final status = spent > cap
        ? '已超过'
        : reached
        ? '已达到'
        : '接近';
    costAlert = FlintBudgetAlert._(
      severity: reached
          ? FlintBudgetSeverity.costExceeded
          : FlintBudgetSeverity.costNearCap,
      title: '$scope费用$status上限',
      subtitle:
          '已用 ${_usd(spent)} 美元，上限 ${_usd(cap)} 美元。'
          '${high ? '$contextLabel，可先压缩。' : ''}',
      ratio: ratio.clamp(nearCap, 1.0),
      suggestCompact: high,
    );
  }
  if (costAlert != null) return costAlert;
  return FlintBudgetAlert._(
    severity: high ? FlintBudgetSeverity.contextHigh : FlintBudgetSeverity.none,
    title: contextLabel,
    subtitle: high ? '压缩对话可为后续消息腾出空间。' : '',
    ratio: contextRatio,
    suggestCompact: high,
  );
}

String _usd(double amount) =>
    amount.toString().replaceFirst(RegExp(r'\.0$'), '');
