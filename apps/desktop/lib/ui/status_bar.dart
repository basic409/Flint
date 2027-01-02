import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import '../session_controller.dart';
import '../usage_summary.dart';
import 'primitives.dart';
import 'tokens.dart';

/// The shell owns actions and selection locks. Only the readout listens for
/// usage events. Token deltas do not trigger a ledger read.
class FlintStatusBar extends StatelessWidget {
  const FlintStatusBar({
    super.key,
    required this.connected,
    required this.connecting,
    required this.workspace,
    required this.branch,
    required this.session,
    required this.model,
    required this.configuredLimit,
    required this.useCli,
    required this.orchestrating,
    required this.mode,
  });

  static const height = 26.0;
  final bool connected;
  final bool connecting;
  final Workspace? workspace;
  final String? branch;
  final SessionController? session;
  final ModelRef? model;
  final int? configuredLimit;
  final bool useCli;
  final bool orchestrating;
  final AgentMode mode;

  String get _modeLabel {
    if (useCli) return 'CLI · 只读';
    final engine = orchestrating ? '编排' : '执行';
    if (workspace == null) return '$engine · 对话';
    return '$engine · ${mode.label}';
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final status = session?.status;
    final online =
        connected &&
        !connecting &&
        (status == null || status == SessionStatus.online);
    final connection = connecting
        ? '连接中'
        : !connected
        ? '离线'
        : switch (status) {
            null || SessionStatus.online => '在线',
            SessionStatus.connecting => '连接中',
            SessionStatus.reconnecting => '重连中',
            SessionStatus.rejected => '连接被拒绝',
            SessionStatus.invalid => '数据异常',
            SessionStatus.failed => '离线',
          };
    final project = workspace?.displayName ?? '未绑定工作区';
    final location = branch == null || branch!.isEmpty
        ? project
        : '$project  /  $branch';
    return SizedBox(
      height: height,
      child: Material(
        color: p.sidebar,
        child: DefaultTextStyle(
          style: FlintText.style(size: 12.5, color: p.muted, height: 1.15),
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          child: LayoutBuilder(
            builder: (context, box) {
              // Keep the full connection state in the tooltip at small widths.
              final width =
                  box.maxWidth *
                  12.5 /
                  MediaQuery.textScalerOf(context).scale(12.5);
              return Padding(
                padding: const EdgeInsets.symmetric(horizontal: 10),
                child: Row(
                  spacing: 8,
                  children: [
                    Tooltip(
                      message: '服务$connection',
                      child: DecoratedBox(
                        decoration: BoxDecoration(
                          color: online ? p.fg : p.pressed,
                          shape: BoxShape.circle,
                        ),
                        child: const SizedBox.square(dimension: 7),
                      ),
                    ),
                    if (width >= 520)
                      Text(
                        '服务$connection',
                        style: TextStyle(color: online ? p.muted : p.fg),
                      ),
                    if (width >= 420) ...[
                      FlintIcon(
                        branch == null ? FlintGlyph.folder : FlintGlyph.branch,
                        size: 13,
                        color: p.muted,
                      ),
                      Expanded(
                        flex: 4,
                        child: Tooltip(
                          message: location,
                          child: Text(location),
                        ),
                      ),
                    ],
                    Expanded(
                      flex: 3,
                      child: Tooltip(
                        message: _modeLabel,
                        child: Text(_modeLabel, style: TextStyle(color: p.fg)),
                      ),
                    ),
                    if (width >= 320)
                      Expanded(
                        flex: 5,
                        child: _UsageReadout(
                          key: ObjectKey(session),
                          session: session,
                          model: model,
                          configuredLimit: configuredLimit,
                          role: orchestrating
                              ? ModelRole.planner
                              : ModelRole.executor,
                          useCli: useCli,
                        ),
                      ),
                  ],
                ),
              );
            },
          ),
        ),
      ),
    );
  }
}

class _UsageReadout extends StatefulWidget {
  const _UsageReadout({
    super.key,
    required this.session,
    required this.model,
    required this.role,
    required this.configuredLimit,
    required this.useCli,
  });

  final SessionController? session;
  final ModelRef? model;
  final ModelRole role;
  final int? configuredLimit;
  final bool useCli;

  @override
  State<_UsageReadout> createState() => _UsageReadoutState();
}

class _UsageReadoutState extends State<_UsageReadout> {
  Usage? _sample;
  Future<SessionUsageTotals?>? _totals;

  @override
  void initState() {
    super.initState();
    widget.session?.meterRevision.addListener(_changed);
    _refreshLedger();
  }

  @override
  void dispose() {
    widget.session?.meterRevision.removeListener(_changed);
    super.dispose();
  }

  void _changed() => setState(_refreshLedger);

  void _refreshLedger() {
    final session = widget.session;
    if (session == null || !session.desktopReady) {
      _totals = null;
      return;
    }
    // Review updates also bump meterRevision. Only query the ledger on
    // connection and on new usage, never on hover, resize or token deltas.
    final latest = session.head?.latestUsage;
    if (_totals != null && identical(latest, _sample)) return;
    _sample = latest;
    _totals = _readTotals(session);
  }

  // The optional ledger can be unavailable during replay or a reconnect.
  // Attach the error handler immediately, before the next widget frame.
  Future<SessionUsageTotals?> _readTotals(SessionController session) async {
    try {
      return await session.loadUsageTotals();
    } on Object {
      return null;
    }
  }

  String _cost(SessionUsageTotals? totals) {
    if (totals == null) {
      final turn = widget.useCli ? null : widget.session?.head?.summary?.cost;
      return turn == null ? '费用 —' : '本轮 $turn';
    }
    final charges = totals.display;
    if (charges.subtotals.isEmpty) return '费用 —';
    return [
      for (final amount in charges.subtotals)
        '${amount.confidence == Confidence.estimated ? '约 ' : ''}${amount.currency} ${amount.amount}',
      if (charges.unknownRequests.value != '0') '部分未知',
    ].join(' + ');
  }

  @override
  Widget build(BuildContext context) {
    final meter =
        widget.session?.contextMeter(
          model: widget.model,
          role: widget.role,
          configuredLimit: widget.configuredLimit,
          useCli: widget.useCli,
        ) ??
        ContextMeter(limit: widget.useCli ? null : widget.configuredLimit);
    final reading = meter.ratio == null ? meter.compact : meter.waterline;
    final prefix = meter.previous
        ? '上次'
        : meter.confidence == Confidence.estimated
        ? '约'
        : '';
    return FutureBuilder<SessionUsageTotals?>(
      future: _totals,
      builder: (context, snapshot) {
        final cost = _cost(
          snapshot.connectionState == ConnectionState.done
              ? snapshot.data
              : null,
        );
        return Tooltip(
          message:
              '上下文 ${meter.exact} · ${confidenceLabel(meter.confidence)}  /  $cost',
          child: Text(
            '上下文 $prefix$reading   ·   $cost',
            textAlign: TextAlign.right,
          ),
        );
      },
    );
  }
}
