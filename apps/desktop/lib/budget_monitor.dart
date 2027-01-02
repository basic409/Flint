import 'generated/protocol.dart';
import 'usage_summary.dart';

extension BudgetPolicy on BudgetConfig {
  bool appliesTo(String? sessionId) =>
      dailyBudgetUsdMicros != null ||
      (sessionId != null && sessionBudgetUsdMicros != null);

  bool sameAs(BudgetConfig other) =>
      contextWarnPercent == other.contextWarnPercent &&
      sessionBudgetUsdMicros == other.sessionBudgetUsdMicros &&
      dailyBudgetUsdMicros == other.dailyBudgetUsdMicros &&
      confirmBeforeOverBudget == other.confirmBeforeOverBudget;
}

/// Convert decimal input without passing through floating point or rounding.
WireU64? parseBudgetUsd(String text) {
  final value = text.trim();
  if (value.isEmpty) return null;
  final match = RegExp(r'^(\d{1,14})(?:\.(\d{1,6}))?$').firstMatch(value);
  if (match == null) throw const FormatException();
  final fraction = (match[2] ?? '').padRight(6, '0');
  final micros = BigInt.parse('${match[1]}$fraction');
  if (micros == BigInt.zero) throw const FormatException();
  return WireU64(micros.toString());
}

String formatBudgetUsd(WireU64 amount) {
  final digits = amount.value.padLeft(7, '0');
  final split = digits.length - 6;
  final fraction = digits.substring(split).replaceFirst(RegExp(r'0+$'), '');
  return digits.substring(0, split) + (fraction.isEmpty ? '' : '.$fraction');
}

Future<BudgetSummary> readBudgetSummary(
  Future<DesktopReply> Function(DesktopCommand) command,
  String? sessionId,
) async {
  final reply = await command(
    DesktopCommandGetBudgetSummary(sessionId: sessionId),
  );
  if (reply is! DesktopReplyBudgetSummary || reply.sessionId != sessionId) {
    throw const FormatException('Unexpected budget summary');
  }
  return reply.summary;
}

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

/// Temporary reminders require complete USD totals. Persistent limits use the
/// known lower bound, explicitly labelling any unpriced requests in that scope.
FlintBudgetAlert evaluateBudgetAlert({
  FlintBudgetConfig config = const FlintBudgetConfig(),
  BudgetConfig? budget,
  BudgetSummary? summary,
  ContextMeter meter = const ContextMeter(),
  String? contextRole,
  double? sessionCostUsd,
  double? dailyCostUsd,
}) {
  const nearCap = 0.85;
  final contextRatio = meter.ratio ?? 0.0;
  final threshold = budget?.contextWarnPercent ?? config.contextWarnPercent;
  final high = contextRatio >= threshold.clamp(1, 100) / 100;
  final contextLabel = high
      ? '${contextRole == null ? '' : '$contextRole · '}${meter.previous ? '上次' : ''}上下文已用'
            '${meter.confidence == Confidence.estimated ? '约' : ''} ${meter.waterline}'
      : '';

  // Compare before clamping, so the larger overrun wins. Prefer the session
  // on ties and keep the context action available under a cost warning.
  FlintBudgetAlert? costAlert;
  var highest = 0.0;
  void consider(
    String scope,
    String spent,
    String cap,
    double ratio,
    int comparison, {
    bool partial = false,
  }) {
    highest = ratio;
    final status = comparison > 0
        ? '已超过'
        : comparison == 0
        ? '已达到'
        : '接近';
    costAlert = FlintBudgetAlert._(
      severity: comparison >= 0
          ? FlintBudgetSeverity.costExceeded
          : FlintBudgetSeverity.costNearCap,
      title: '$scope费用$status上限',
      subtitle:
          '${partial ? '已知费用' : '已用'} $spent 美元，上限 $cap 美元。'
          '${partial ? '含未定价请求。' : ''}'
          '${high ? '$contextLabel，可先压缩。' : ''}',
      ratio: ratio.clamp(nearCap, 1.0),
      suggestCompact: high,
    );
  }

  if (budget != null && summary != null) {
    // Rank the two limits exactly. Adjacent u64 amounts can produce the
    // same double even when one has reached the limit and the other hasn't.
    var bestAmount = BigInt.zero;
    var bestLimit = BigInt.one;
    for (final (scope, spent, cap, partial) in [
      (
        '本次会话',
        summary.sessionUsdMicros,
        budget.sessionBudgetUsdMicros,
        summary.sessionHasUnknownCost,
      ),
      (
        '今日',
        summary.dailyUsdMicros,
        budget.dailyBudgetUsdMicros,
        summary.dailyHasUnknownCost,
      ),
    ]) {
      if (cap == null || cap.value == '0') continue;
      final amount = BigInt.parse(spent.value);
      final limit = BigInt.parse(cap.value);
      if (amount * BigInt.from(100) < limit * BigInt.from(85)) continue;
      if (amount * bestLimit <= bestAmount * limit) continue;
      bestAmount = amount;
      bestLimit = limit;
      consider(
        scope,
        formatBudgetUsd(spent),
        formatBudgetUsd(cap),
        amount / limit,
        amount.compareTo(limit),
        partial: partial,
      );
    }
  }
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
    consider(scope, _usd(spent), _usd(cap), ratio, spent.compareTo(cap));
  }
  return costAlert ??
      FlintBudgetAlert._(
        severity: high
            ? FlintBudgetSeverity.contextHigh
            : FlintBudgetSeverity.none,
        title: contextLabel,
        subtitle: high ? '压缩对话可为后续消息腾出空间。' : '',
        ratio: contextRatio,
        suggestCompact: high,
      );
}

String _usd(double amount) =>
    amount.toString().replaceFirst(RegExp(r'\.0$'), '');
