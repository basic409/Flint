import 'dart:async';
import 'dart:convert';
import 'dart:math' as math;

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart' hide StepState;

import '../generated/protocol.dart';
import '../session_controller.dart';
import 'primitives.dart';
import 'tokens.dart';

// Keep the route surfaces achromatic, including hover and focus.
final _light = _neutral(FlintPalette.light);
final _dark = _neutral(FlintPalette.dark);

FlintPalette _neutral(FlintPalette p) {
  Color gray(Color c) => c.withValues(green: c.r, blue: c.r);
  return p.copyWith(
    bg: gray(p.bg),
    sidebar: gray(p.sidebar),
    fg: gray(p.fg),
    muted: gray(p.muted),
    surface: gray(p.surface),
    elevated: gray(p.elevated),
    popover: gray(p.popover),
    popoverHover: gray(p.popoverHover),
    popoverActive: gray(p.popoverActive),
    hover: gray(p.popoverHover),
    active: gray(p.active),
    pressed: gray(p.pressed),
    accent: gray(p.accent),
    onAccent: gray(p.onAccent),
    accentSurface: gray(p.accentSurface),
  );
}

FlintPalette _ink(BuildContext context) =>
    Theme.of(context).brightness == Brightness.dark ? _dark : _light;

/// Scope neutral chrome to orchestrated turns. Preserve the semantic colors
/// used by file diffs and high-risk approval controls.
ThemeData orchestrationTheme(BuildContext context, bool enabled) {
  final theme = Theme.of(context);
  if (!enabled) return theme;
  final p = _ink(context);
  return theme.copyWith(
    extensions: [
      ...theme.extensions.values.where((e) => e is! FlintPalette),
      p,
    ],
  );
}

class RouteEngine {
  const RouteEngine(this.name, {this.model, this.cli});
  final String name;
  final ModelRef? model;
  final String? cli;

  bool sameAs(RouteEngine other) =>
      cli == other.cli &&
      model?.providerId == other.model?.providerId &&
      model?.modelId == other.model?.modelId;
}

typedef EnginePair = ({RouteEngine planner, RouteEngine executor});

class _Tag extends StatelessWidget {
  const _Tag(this.label);
  final String label;

  @override
  Widget build(BuildContext context) {
    final p = _ink(context);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 2),
      decoration: BoxDecoration(
        color: p.surface,
        border: Border.all(color: p.divider),
        borderRadius: BorderRadius.circular(6),
      ),
      child: Text(
        label,
        maxLines: 1,
        style: FlintText.style(
          size: 10.5,
          weight: FontWeight.w600,
          height: 1.25,
          color: p.muted,
        ),
      ),
    );
  }
}

class _PairLabel extends StatelessWidget {
  const _PairLabel(this.pair);
  final EnginePair pair;

  @override
  Widget build(BuildContext context) {
    final p = _ink(context);
    Widget engine(RouteEngine target) => Row(
      mainAxisSize: MainAxisSize.min,
      spacing: 6,
      children: [
        _Tag(target.cli == null ? 'API' : 'CLI'),
        Flexible(
          child: Text(
            target.name,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: FlintText.style(
              size: 12.5,
              weight: FontWeight.w500,
              color: p.fg,
            ),
          ),
        ),
      ],
    );
    return Semantics(
      label: '规划由 ${pair.planner.name} 负责，执行由 ${pair.executor.name} 负责',
      child: Row(
        mainAxisSize: MainAxisSize.min,
        spacing: 9,
        children: [
          Flexible(child: engine(pair.planner)),
          Text('→', style: FlintText.style(size: 14, color: p.muted)),
          Flexible(child: engine(pair.executor)),
        ],
      ),
    );
  }
}

// Reuse the same focus, pointer and keyboard behavior for both tabs and
// expandable handoffs. No Material elevation or disabled pointer override.
class _Action extends StatefulWidget {
  const _Action({
    super.key,
    required this.child,
    this.focusNode,
    this.onTap,
    this.selected = false,
    this.padding = const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
  });
  final Widget child;
  final FocusNode? focusNode;
  final VoidCallback? onTap;
  final bool selected;
  final EdgeInsets padding;

  @override
  State<_Action> createState() => _ActionState();
}

class _ActionState extends State<_Action> {
  bool hover = false;
  bool focus = false;

  @override
  Widget build(BuildContext context) {
    final p = _ink(context);
    final tap = widget.onTap;
    return Semantics(
      button: true,
      enabled: tap != null,
      selected: widget.selected,
      child: FocusableActionDetector(
        focusNode: widget.focusNode,
        enabled: tap != null,
        shortcuts: const {
          SingleActivator(LogicalKeyboardKey.enter): ActivateIntent(),
          SingleActivator(LogicalKeyboardKey.numpadEnter): ActivateIntent(),
          SingleActivator(LogicalKeyboardKey.space): ActivateIntent(),
        },
        mouseCursor: tap == null ? MouseCursor.defer : SystemMouseCursors.click,
        onShowFocusHighlight: (v) => setState(() => focus = v),
        actions: {
          ActivateIntent: CallbackAction<ActivateIntent>(
            onInvoke: (_) {
              tap?.call();
              return null;
            },
          ),
        },
        child: MouseRegion(
          onEnter: (_) => setState(() => hover = true),
          onExit: (_) => setState(() => hover = false),
          child: GestureDetector(
            onTap: tap,
            behavior: HitTestBehavior.opaque,
            child: AnimatedContainer(
              duration: FlintMotion.resolve(context, FlintMotion.hover),
              curve: Curves.easeOutCubic,
              padding: widget.padding,
              decoration: BoxDecoration(
                borderRadius: BorderRadius.circular(7),
                color: focus || (hover && tap != null)
                    ? p.hover
                    : widget.selected
                    ? p.popover
                    : Colors.transparent,
              ),
              child: widget.child,
            ),
          ),
        ),
      ),
    );
  }
}

// Draw at a fixed logical size so the swap control never needs a symbol font.
class _SwapArrows extends CustomPainter {
  const _SwapArrows(this.color);
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final stroke = Paint()
      ..style = PaintingStyle.stroke
      ..strokeJoin = StrokeJoin.round
      ..strokeCap = StrokeCap.round
      ..strokeWidth = 1.5
      ..color = color;
    canvas.drawPath(
      Path()
        ..moveTo(2, 5)
        ..lineTo(14, 5)
        ..moveTo(11.5, 2.5)
        ..lineTo(14, 5)
        ..lineTo(11.5, 7.5)
        ..moveTo(14, 11)
        ..lineTo(2, 11)
        ..moveTo(4.5, 8.5)
        ..lineTo(2, 11)
        ..lineTo(4.5, 13.5),
      stroke,
    );
  }

  @override
  bool shouldRepaint(_SwapArrows oldDelegate) => color != oldDelegate.color;
}

class _Routes {
  _Routes(
    DesktopSettings settings,
    ModelRef? selected,
    List<DetectedCliEngine>? detected,
  ) {
    final r = settings.routing;
    final models = settings.availableModels.toList();
    RouteEngine api(ModelConfig m, [ModelRef? preferred]) => RouteEngine(
      m.displayName,
      model: m.matchesRef(preferred)
          ? preferred
          : m.matchesRef(selected)
          ? selected
          : m.modelRef,
    );
    final local = <String, RouteEngine>{};
    for (final profile in settings.cliEngines) {
      if (!profile.enabled || profile.program.trim().isEmpty) continue;
      // Probing discovers installed programs, never creates or enables a profile.
      final matches = detected?.where((e) => e.kind == profile.kind);
      final known =
          profile.verifiedDigestShort?.trim().isNotEmpty == true ||
          profile.detectedVersion?.trim().isNotEmpty == true;
      final ready = profile.kind == CliEngineKind.custom
          ? known
          : matches?.any((e) => e.available) ?? known;
      if (ready) local[profile.id] = RouteEngine(profile.name, cli: profile.id);
    }
    readyIds = local.keys.toSet();
    RouteEngine? resolve(String? id, ModelRef? ref) {
      if (id != null) return local[id];
      final model = settings.resolveModel(ref);
      return model == null ? null : api(model, ref);
    }

    final planner = resolve(r.plannerCli, r.planner);
    final executor = resolve(r.executorCli, selected ?? r.executor);
    if (planner != null && executor != null) {
      current = (planner: planner, executor: executor);
    }
    unavailable =
        (r.plannerCli != null && planner == null) ||
        (r.executorCli != null && executor == null);
    void add(RouteEngine from, RouteEngine to) {
      if (presets.length >= 4 ||
          from.sameAs(to) ||
          (current?.planner.sameAs(from) == true &&
              current?.executor.sameAs(to) == true) ||
          presets.any((p) => p.planner.sameAs(from) && p.executor.sameAs(to))) {
        return;
      }
      presets.add((planner: from, executor: to));
    }

    final engines = local.values.toList();
    if (models.isEmpty) {
      for (final e in engines.skip(1).take(3)) {
        add(engines.first, e);
      }
      return;
    }
    final main =
        settings.resolveModel(selected) ??
        settings.resolveModel(r.executor) ??
        models.first;
    final preferred =
        models
            .where(
              (m) => '${m.modelId} ${m.displayName}'.toLowerCase().contains(
                'deepseek',
              ),
            )
            .firstOrNull ??
        main;
    final light = RegExp(
      r'mini|flash|lite|haiku|nano|轻量',
      caseSensitive: false,
    );
    final alternatives = models.where((m) => m != main);
    final small =
        alternatives
            .where((m) => light.hasMatch('${m.modelId} ${m.displayName}'))
            .firstOrNull ??
        alternatives.firstOrNull;
    for (final e in engines.take(small == null ? 3 : 2)) {
      add(e, api(preferred));
    }
    if (engines.isNotEmpty) add(api(main), engines.first);
    if (small != null) add(api(main), api(small));
    if (engines.length > 2) add(engines[2], api(preferred));
    if (engines.isEmpty && small != null) {
      for (final m in alternatives.take(4)) {
        add(api(main), api(m));
      }
    }
  }

  EnginePair? current;
  late final Set<String> readyIds;
  late final bool unavailable;
  final presets = <EnginePair>[];
}

/// Keeps the ordinary picker contract (including its option indices) while
/// giving the composer a second, paired-route view.
class FlintRouteMenu extends FlintPopoverMenu {
  const FlintRouteMenu({
    super.key,
    required super.label,
    required super.options,
    required super.onSelected,
    required super.index,
    super.sectionLabels,
    super.subtitles,
    super.disabledTooltip,
    super.showLockBadge,
    super.icon,
    required this.settings,
    required this.selectedModel,
    required this.command,
    required this.onApply,
    required this.onSettings,
    required this.onRouting,
    required this.selectedCli,
    required this.hasPlanner,
  }) : super(above: true, compact: true);

  final DesktopSettings settings;
  final ModelRef? selectedModel;
  final String? selectedCli;
  final bool hasPlanner;
  final Future<DesktopReply> Function(DesktopCommand)? command;
  final ValueChanged<EnginePair> onApply;
  final VoidCallback onSettings;
  final VoidCallback onRouting;

  @override
  State<FlintRouteMenu> createState() => _RouteMenuState();
}

class _RouteMenuState extends State<FlintRouteMenu>
    with SingleTickerProviderStateMixin {
  final _portal = FlintMenuPortal();
  final _trigger = FocusNode();
  final _focus = FocusNode();
  final _footer = FocusNode();
  late final _motion = AnimationController(vsync: this)
    ..addStatusListener((s) {
      if (s == AnimationStatus.dismissed && !_open) _portal.hide();
    });
  bool _open = false;
  bool _paired = false;
  bool _probing = false;
  List<DetectedCliEngine>? _detected;

  @override
  void didUpdateWidget(FlintRouteMenu oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (_open && widget.onSelected == null) _close();
    if (widget.settings.cliEngines != oldWidget.settings.cliEngines) {
      _detected = null;
      if (_open && _paired) _probe();
    }
  }

  @override
  void dispose() {
    _motion.dispose();
    _trigger.dispose();
    _focus.dispose();
    _footer.dispose();
    _portal.dispose();
    super.dispose();
  }

  void _show() {
    setState(() => _open = true);
    _portal.show(context);
    _motion.duration = FlintMotion.resolve(context, FlintMotion.menuOpen);
    _motion.forward();
    _focus.requestFocus();
    if (_paired) _probe();
  }

  void _close({bool keyboard = false}) {
    if (!_open) return;
    _open = false;
    _motion.duration = FlintMotion.resolve(context, FlintMotion.menuClose);
    _motion.reverse();
    if (_motion.isDismissed) _portal.hide();
    FlintMenuFocus.restore(context, _trigger, keyboard);
  }

  void _choose(VoidCallback action) {
    if (!_open || widget.onSelected == null) return;
    setState(_close);
    action();
  }

  Future<void> _probe() async {
    final command = widget.command;
    if (_probing ||
        command == null ||
        !widget.settings.cliEngines.any(
          (e) => e.enabled && e.kind != CliEngineKind.custom,
        )) {
      return;
    }
    _probing = true;
    List<DetectedCliEngine>? found;
    try {
      final reply = await command(const DesktopCommandProbeCliEngines());
      if (reply is DesktopReplyDetectedCliEngines) found = reply.engines;
    } on Object {
      // A host without discovery can still use previously verified profiles.
    }
    if (!mounted) return;
    setState(() {
      _probing = false;
      _detected = found;
    });
  }

  void _tab(bool paired) {
    if (_paired == paired) return;
    setState(() => _paired = paired);
    _focus.requestFocus();
    if (paired) _probe();
  }

  KeyEventResult _key(FocusNode node, KeyEvent event) {
    if (!_open || event is KeyUpEvent) return KeyEventResult.ignored;
    switch (event.logicalKey) {
      case LogicalKeyboardKey.escape:
        setState(() => _close(keyboard: true));
      case LogicalKeyboardKey.arrowLeft:
        _tab(false);
      case LogicalKeyboardKey.arrowRight:
        _tab(true);
      case LogicalKeyboardKey.arrowUp || LogicalKeyboardKey.arrowDown:
        final down = event.logicalKey == LogicalKeyboardKey.arrowDown;
        // Probing replaces rows asynchronously. Focus attachment order can
        // put the fixed footer before every visible preset.
        final entries =
            node.traversalDescendants
                .where(
                  (n) =>
                      n != _footer &&
                      n.context?.findAncestorWidgetOfExactType<_Action>() !=
                          null,
                )
                .toList()
              ..sort((a, b) => a.rect.top.compareTo(b.rect.top))
              ..add(_footer);
        final index = entries.indexWhere((n) => n.hasPrimaryFocus);
        final base = index >= 0
            ? index
            : !_paired && widget.index >= 0
            ? widget.index
            : (down ? -1 : entries.length);
        final target =
            entries[(base + (down ? 1 : -1)).clamp(0, entries.length - 1)];
        target.requestFocus();
        if (target != _footer) {
          Scrollable.ensureVisible(
            target.context!,
            alignmentPolicy: down
                ? ScrollPositionAlignmentPolicy.keepVisibleAtEnd
                : ScrollPositionAlignmentPolicy.keepVisibleAtStart,
          );
        }
      case LogicalKeyboardKey.enter || LogicalKeyboardKey.numpadEnter
          when node.hasPrimaryFocus:
        if (!_paired && widget.index >= 0) {
          _choose(() => widget.onSelected?.call(widget.index));
        }
      default:
        return KeyEventResult.ignored;
    }
    return KeyEventResult.handled;
  }

  @override
  Widget build(BuildContext context) => TapRegion(
    groupId: _portal,
    onTapOutside: _open ? (_) => setState(_close) : null,
    child: OverlayPortal.overlayChildLayoutBuilder(
      controller: _portal.controller,
      overlayChildBuilder: _popup,
      child: FlintButton(
        focusNode: _trigger,
        label: widget.label,
        icon: widget.icon,
        disabledTooltip: widget.disabledTooltip,
        showLockBadge: widget.showLockBadge,
        trailingIcon: FlintGlyph.chevronsUpDown,
        selected: _open,
        size: FlintButtonSize.toolbar,
        tooltip: _open ? '' : widget.label,
        onPressed: widget.onSelected == null
            ? null
            : () => _open ? setState(_close) : _show(),
      ),
    ),
  );

  Widget _popup(BuildContext context, OverlayChildLayoutInfo info) {
    final p = _ink(context);
    final origin = MatrixUtils.transformPoint(
      info.childPaintTransform,
      Offset.zero,
    );
    final size = info.overlaySize;
    final width = math.min(396.0, size.width - 24);
    final below = size.height - origin.dy - info.childSize.height;
    final above = origin.dy >= below;
    final maxHeight = math.min(424.0, math.max(origin.dy, below) - 20);
    Widget tab(bool paired, String label) => Expanded(
      child: _Action(
        selected: _paired == paired,
        onTap: () => _tab(paired),
        padding: const EdgeInsets.symmetric(vertical: 7),
        child: Center(
          child: Text(
            label,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: FlintText.style(
              size: 12.5,
              weight: FontWeight.w600,
              color: _paired == paired ? p.fg : p.muted,
            ),
          ),
        ),
      ),
    );
    return Positioned(
      left: origin.dx.clamp(12, size.width - width - 12).toDouble(),
      bottom: above ? size.height - origin.dy + 6 : null,
      top: above ? null : origin.dy + info.childSize.height + 6,
      width: width,
      child: TapRegion(
        groupId: _portal,
        child: IgnorePointer(
          ignoring: !_open,
          child: FadeTransition(
            opacity: _motion,
            child: Focus(
              focusNode: _focus,
              onKeyEvent: _key,
              child: Container(
                key: const ValueKey('route-panel'),
                constraints: BoxConstraints(maxHeight: maxHeight),
                decoration: BoxDecoration(
                  color: p.popover,
                  border: Border.all(color: p.divider),
                  borderRadius: BorderRadius.circular(12),
                ),
                padding: const EdgeInsets.all(7),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Container(
                      decoration: BoxDecoration(
                        color: p.surface,
                        borderRadius: BorderRadius.circular(8),
                      ),
                      padding: const EdgeInsets.all(3),
                      // Left and right switch tabs. Up and down stay in the list.
                      child: ExcludeFocus(
                        child: Row(
                          children: [tab(false, '单模型'), tab(true, '跨引擎编排')],
                        ),
                      ),
                    ),
                    Flexible(
                      child: SingleChildScrollView(
                        primary: false,
                        key: ValueKey(_paired),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: _paired ? _pairs(p) : _singles(p),
                        ),
                      ),
                    ),
                    const SizedBox(height: 4),
                    ColoredBox(
                      color: p.divider,
                      child: const SizedBox(height: 1),
                    ),
                    _Action(
                      focusNode: _footer,
                      onTap: () => _choose(
                        _paired ? widget.onRouting : widget.onSettings,
                      ),
                      child: Row(
                        spacing: 8,
                        children: [
                          FlintIcon(
                            FlintGlyph.settings,
                            color: p.muted,
                            size: 14,
                          ),
                          Text(
                            _paired ? '管理角色路由' : '管理模型与厂商…',
                            style: FlintText.style(size: 12, color: p.muted),
                          ),
                        ],
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _heading(FlintPalette p, String title, {bool inline = false}) =>
      Padding(
        padding: inline
            ? const EdgeInsets.symmetric(horizontal: 10)
            : const EdgeInsets.fromLTRB(10, 10, 10, 4),
        child: Text(
          title,
          style: FlintText.style(
            size: 11.5,
            color: p.muted,
            weight: FontWeight.w500,
          ),
        ),
      );

  List<Widget> _singles(FlintPalette p) => [
    for (final (i, label) in widget.options.indexed) ...[
      if (widget.sectionLabels[i] case final heading?) _heading(p, heading),
      _Action(
        onTap: () => _choose(() => widget.onSelected?.call(i)),
        child: Row(
          spacing: 8,
          children: [
            if (i == 0 && widget.hasPlanner)
              FlintIcon(FlintGlyph.plan, size: 15, color: p.muted),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    label,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: FlintText.style(size: 13, color: p.fg),
                  ),
                  if (widget.subtitles[i] case final subtitle?)
                    Text(
                      subtitle,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: FlintText.style(size: 11.5, color: p.muted),
                    ),
                ],
              ),
            ),
            if (widget.index == i)
              FlintIcon(FlintGlyph.check, size: 14, color: p.fg),
          ],
        ),
      ),
    ],
  ];

  List<Widget> _pairs(FlintPalette p) {
    final routes = _Routes(
      widget.settings,
      widget.selectedModel,
      _probing ? const [] : _detected,
    );
    final current = routes.current;
    final canSwap =
        current != null && !current.planner.sameAs(current.executor);
    final swapColor = canSwap ? p.fg : p.muted.withValues(alpha: 0.6);
    final missing =
        routes.unavailable ||
        (widget.selectedCli != null &&
            !routes.readyIds.contains(widget.selectedCli));
    void apply(EnginePair pair) => _choose(() => widget.onApply(pair));
    Widget settingsLink(String label) => _Action(
      onTap: () => _choose(widget.onSettings),
      child: Row(
        spacing: 4,
        children: [
          Flexible(
            child: Text(
              label,
              style: FlintText.style(size: 12, color: p.muted),
            ),
          ),
          FlintIcon(FlintGlyph.chevronRight, size: 12, color: p.muted),
        ],
      ),
    );
    return [
      Row(
        children: [
          _heading(p, '规划 → 执行', inline: true),
          const Spacer(),
          _Action(
            key: const ValueKey('swap-route'),
            onTap: canSwap
                ? () => apply((
                    planner: current.executor,
                    executor: current.planner,
                  ))
                : null,
            child: Row(
              mainAxisSize: MainAxisSize.min,
              spacing: 6,
              children: [
                CustomPaint(
                  size: const Size.square(16),
                  painter: _SwapArrows(swapColor),
                ),
                Text(
                  '互换规划 / 执行',
                  style: FlintText.style(size: 12, color: swapColor),
                ),
              ],
            ),
          ),
        ],
      ),
      if (current != null)
        _Action(
          key: const ValueKey('current-route'),
          onTap: () => apply(current),
          child: Row(
            children: [
              Expanded(
                child: Align(
                  alignment: Alignment.centerLeft,
                  child: _PairLabel(current),
                ),
              ),
              if (widget.hasPlanner && widget.index == 0)
                FlintIcon(FlintGlyph.check, size: 14, color: p.fg)
              else
                Text('启用', style: FlintText.style(size: 12, color: p.muted)),
            ],
          ),
        ),
      if (_probing)
        _heading(p, '正在检查本地引擎…')
      else if (missing ||
          (widget.settings.cliEngines.isNotEmpty && routes.readyIds.isEmpty))
        settingsLink('本地 CLI 尚未就绪，前往设置检查'),
      if (!_probing && routes.presets.isNotEmpty) ...[
        _heading(p, '推荐组合 · 同步更新默认路由'),
        for (final (i, pair) in routes.presets.indexed)
          _Action(
            key: ValueKey('route-preset-$i'),
            onTap: () => apply(pair),
            child: Row(
              children: [
                Expanded(
                  child: Align(
                    alignment: Alignment.centerLeft,
                    child: _PairLabel(pair),
                  ),
                ),
                FlintIcon(FlintGlyph.chevronRight, size: 12, color: p.muted),
              ],
            ),
          ),
      ] else if (!_probing && current == null && !missing)
        settingsLink('添加另一个模型或本地 CLI 来组合使用'),
    ];
  }
}

/// The host's compact delegation report. A successful tool exit alone does
/// not establish that checks ran, or that a correction actually succeeded.
class HandoffReport {
  HandoffReport(TurnActivity activity, String callId) {
    final output = activity.toolInlineOutput(callId);
    if (output == null) return;
    if (!output.trimLeft().startsWith('{')) {
      summary = output;
      return;
    }
    try {
      final json = jsonDecode(output);
      if (json is! Map<String, dynamic>) return;
      if (json['summary'] case final String text) summary = text;
      if (json['repair'] case final String text) correction = text;
      if (json['verification_repairs'] case final int count) {
        repaired = count > 0;
      }
      var checked = false;
      if (json['checks'] case final Map checks) {
        final statuses = [checks['build'], checks['test']];
        checked =
            statuses.contains('passed') &&
            statuses.every((s) => s == 'passed' || s == 'not_configured');
        for (final (id, label) in [('build', '构建'), ('test', '测试')]) {
          final result = switch (checks[id]) {
            'passed' => '通过',
            'failed' => '失败',
            'timeout' => '超时',
            'not_run' => '未运行',
            'not_configured' => '未配置',
            _ => null,
          };
          if (result != null) results.add('$label$result');
        }
        failed = statuses.contains('failed') || statuses.contains('timeout');
      }
      verified =
          json['workspace_verified'] == true &&
          checked &&
          !failed &&
          activity.toolCompletion(callId)?.success == true;
    } on FormatException {
      // Truncated inline reports are still available in the workflow.
    }
  }

  String? summary;
  String? correction;
  final results = <String>[];
  bool repaired = false;
  bool verified = false;
  bool failed = false;
}

// Verification tools are emitted between a delegation and the next one.
// A retry of a normal assignment is not evidence of automatic repair.
Map<String, List<String>> _checksByCall(TurnActivity activity) {
  final checks = <String, List<String>>{};
  String? current;
  for (final id in activity.tools.keys) {
    if (activity.toolDisplayName(id) == 'delegate_task') {
      current = id;
    } else if (current != null && id.startsWith('verify-')) {
      (checks[current] ??= []).add(id);
    }
  }
  return checks;
}

class FlintHandoffCard extends StatefulWidget {
  const FlintHandoffCard({
    super.key,
    required this.engines,
    required this.steps,
    required this.activity,
    required this.summary,
    required this.details,
    this.initiallyExpanded,
    this.durationLabel,
  });
  final EnginePair engines;
  final List<PayloadPlanUpdated> steps;
  final TurnActivity activity;
  final ({String title, String? detail}) Function(String) summary;
  final Widget Function(String? detail, List<String> calls) details;
  final bool? initiallyExpanded;
  final String? durationLabel;

  @override
  State<FlintHandoffCard> createState() => _HandoffCardState();
}

class _HandoffCardState extends State<FlintHandoffCard> {
  bool? _expanded;

  bool _done(List<PayloadPlanUpdated> steps) => steps.every(
    (s) => s.state == StepState.completed || s.state == StepState.skipped,
  );

  @override
  void didUpdateWidget(FlintHandoffCard oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (_done(widget.steps) != _done(oldWidget.steps)) _expanded = null;
  }

  @override
  Widget build(BuildContext context) {
    final p = _ink(context);
    final live = widget.activity;
    final steps = widget.steps;
    final finished = _done(steps);
    final done = steps.where((s) => s.state == StepState.completed).length;
    final expanded =
        _expanded ?? (!finished && (widget.initiallyExpanded ?? true));
    final phase = switch (live.state) {
      TaskState.verifying ||
      TaskState.awaitingReview ||
      TaskState.failedCheck => 2,
      _ when finished => 2,
      _ when steps.every((s) => s.state == StepState.pending) => 0,
      _ => 1,
    };
    late final checks = _checksByCall(live);
    Widget stage(String label, int index) => Text(
      label,
      style: FlintText.style(
        size: 12.5,
        weight: phase == index ? FontWeight.w600 : FontWeight.w400,
        color: phase == index ? p.fg : p.muted,
      ),
    );
    Widget arrow() =>
        Text('→', style: FlintText.style(size: 12, color: p.muted));

    return SelectionContainer.disabled(
      child: RepaintBoundary(
        child: DecoratedBox(
          decoration: BoxDecoration(
            color: p.popover,
            border: Border.all(color: p.divider),
            borderRadius: BorderRadius.circular(10),
          ),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              _Action(
                key: const ValueKey('handoff-header'),
                padding: const EdgeInsets.symmetric(
                  horizontal: 14,
                  vertical: 11,
                ),
                onTap: () => setState(() => _expanded = !expanded),
                child: LayoutBuilder(
                  builder: (context, box) {
                    final pipeline = Row(
                      mainAxisSize: MainAxisSize.min,
                      spacing: 7,
                      children: [
                        if (finished)
                          FlintIcon(FlintGlyph.check, size: 14, color: p.fg),
                        stage('规划', 0),
                        arrow(),
                        stage('执行', 1),
                        arrow(),
                        stage('验收', 2),
                        _Tag('$done/${steps.length}'),
                      ],
                    );
                    final route = _PairLabel(widget.engines);
                    return Row(
                      spacing: 10,
                      children: [
                        if (box.maxWidth >= 478) ...[
                          pipeline,
                          if (!expanded &&
                              widget.durationLabel != null &&
                              box.maxWidth > 600)
                            Text(
                              widget.durationLabel!,
                              style: FlintText.style(size: 11, color: p.muted),
                            ),
                          Expanded(
                            child: Align(
                              alignment: Alignment.centerRight,
                              child: route,
                            ),
                          ),
                        ] else
                          Expanded(
                            child: Column(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              spacing: 6,
                              children: [
                                FittedBox(
                                  fit: BoxFit.scaleDown,
                                  child: pipeline,
                                ),
                                route,
                              ],
                            ),
                          ),
                        _Chevron(expanded),
                      ],
                    );
                  },
                ),
              ),
              _Disclosure(
                expanded: expanded,
                child: () => Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    ColoredBox(
                      color: p.divider,
                      child: const SizedBox(height: 1),
                    ),
                    Padding(
                      padding: const EdgeInsets.all(7),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          for (final step in steps)
                            _Step(
                              key: ValueKey('plan-step-${step.stepId}'),
                              step: step,
                              activity: live,
                              parsed: widget.summary(step.description),
                              checks: checks,
                              details: widget.details,
                            ),
                        ],
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _Disclosure extends StatelessWidget {
  const _Disclosure({required this.expanded, required this.child});
  final bool expanded;
  final Widget Function() child;

  @override
  Widget build(BuildContext context) {
    final target = expanded ? 1.0 : 0.0;
    // Keep the content painted while closing, then release the subtree.
    // Reversing mid-transition continues from the current height.
    return TweenAnimationBuilder<double>(
      tween: Tween(begin: target, end: target),
      duration: FlintMotion.resolve(context, FlintMotion.close),
      curve: Curves.easeOutCubic,
      child: Builder(builder: (_) => child()),
      builder: (context, value, body) {
        if (value == 0) return const SizedBox.shrink();
        return ClipRect(
          child: Align(
            alignment: Alignment.topCenter,
            heightFactor: value,
            child: IgnorePointer(ignoring: !expanded, child: body),
          ),
        );
      },
    );
  }
}

class _Chevron extends StatelessWidget {
  const _Chevron(this.expanded);
  final bool expanded;

  @override
  Widget build(BuildContext context) => AnimatedRotation(
    turns: expanded ? 0.25 : 0,
    duration: FlintMotion.resolve(context, FlintMotion.close),
    curve: Curves.easeOutCubic,
    child: FlintIcon(
      FlintGlyph.chevronRight,
      size: 12,
      color: _ink(context).muted,
    ),
  );
}

class _Step extends StatefulWidget {
  const _Step({
    super.key,
    required this.step,
    required this.activity,
    required this.parsed,
    required this.checks,
    required this.details,
  });
  final PayloadPlanUpdated step;
  final TurnActivity activity;
  final ({String title, String? detail}) parsed;
  final Map<String, List<String>> checks;
  final Widget Function(String? detail, List<String> calls) details;

  @override
  State<_Step> createState() => _StepState();
}

class _StepState extends State<_Step> {
  bool _expanded = false;

  @override
  Widget build(BuildContext context) {
    final p = _ink(context);
    final step = widget.step;
    final live = widget.activity;
    final calls = live.stepCalls(step.stepId);
    final running = step.state == StepState.running && !live.terminal;
    final retry = calls.length > 1;
    final reports = [for (final id in calls) HandoffReport(live, id)];
    final latest = reports.lastOrNull;
    final failedChecks = <String>{};
    final checks = <String>[];
    var repaired = false;
    for (final id in calls) {
      for (final check in widget.checks[id] ?? const <String>[]) {
        final name = live.toolDisplayName(check);
        final success = live.toolCompletion(check)?.success;
        if (success == null) continue;
        if (!success) failedChecks.add(name);
        if (success && failedChecks.contains(name)) repaired = true;
        final label = switch (name) {
          'build' => '构建',
          'test' => '测试',
          _ => name,
        };
        checks.add('$label${success ? "通过" : "失败"}');
      }
    }
    final verified = latest?.verified == true;
    repaired =
        verified &&
        (repaired ||
            latest!.repaired ||
            reports.any((r) => r.correction != null));
    final status = switch (step.state) {
      StepState.completed => '已完成',
      StepState.failed => '失败',
      StepState.skipped => '已跳过',
      StepState.pending => '待执行',
      StepState.running =>
        !running
            ? '已停止'
            : retry
            ? '重试中'
            : '进行中',
    };
    final hasDetail = widget.parsed.detail != null || calls.isNotEmpty;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _Action(
          padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 7),
          onTap: hasDetail
              ? () => setState(() => _expanded = !_expanded)
              : null,
          child: Row(
            spacing: 9,
            children: [
              Semantics(
                label: status,
                child: SizedBox.square(
                  dimension: 15,
                  child: running
                      ? const _Pulse()
                      : step.state == StepState.completed ||
                            step.state == StepState.failed
                      ? FlintIcon(
                          step.state == StepState.completed
                              ? FlintGlyph.check
                              : FlintGlyph.close,
                          size: 14,
                          color: p.fg,
                        )
                      : Container(
                          margin: const EdgeInsets.all(2),
                          decoration: BoxDecoration(
                            shape: BoxShape.circle,
                            border: Border.all(color: p.active),
                          ),
                        ),
                ),
              ),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Text(
                      widget.parsed.title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: FlintText.style(
                        size: 13,
                        height: 1.45,
                        color: step.state == StepState.pending ? p.muted : p.fg,
                        weight: running ? FontWeight.w600 : FontWeight.w400,
                      ),
                    ),
                    if (running)
                      _LatestProgress(activity: live, stepId: step.stepId),
                  ],
                ),
              ),
              if (verified) const _Tag('已验收'),
              if (repaired)
                const _Tag('已自动修复')
              else if (latest?.failed == true)
                const _Tag('验收未通过')
              else if (!verified && step.state != StepState.completed)
                Text(
                  status,
                  style: FlintText.style(size: 11.5, color: p.muted),
                ),
              SizedBox(
                width: 12,
                child: hasDetail ? _Chevron(_expanded) : null,
              ),
            ],
          ),
        ),
        _Disclosure(
          expanded: _expanded,
          child: () => Padding(
            padding: const EdgeInsets.fromLTRB(31, 3, 8, 8),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                if (repaired && failedChecks.isNotEmpty)
                  Text(
                    checks.join(' → '),
                    style: FlintText.style(size: 12, color: p.muted),
                  ),
                widget.details(widget.parsed.detail, calls),
              ],
            ),
          ),
        ),
      ],
    );
  }
}

class _LatestProgress extends StatelessWidget {
  const _LatestProgress({required this.activity, required this.stepId});
  final TurnActivity activity;
  final String stepId;

  String _line() {
    final stage = activity.timeline.lastOrNull;
    final call = activity.stepCalls(stepId).lastOrNull;
    if (activity.state == TaskState.verifying) return '正在验收工作区变更';
    if (stage != null &&
        stage.kind != WorkflowStageKind.tools &&
        stage.role == ModelRole.executor &&
        stage.text.isNotEmpty) {
      final text = stage.text.toString().trimRight();
      if (text.isNotEmpty) {
        return text.substring(text.lastIndexOf('\n') + 1).trim();
      }
    }
    final id = stage?.callIds.lastOrNull;
    if (id != null &&
        id != call &&
        activity.toolDisplayName(id) != 'delegate_task') {
      final detail = activity.toolDetail(id);
      return [
        activity.toolDisplayName(id),
        ?detail,
        if (!activity.toolIsRunning(id))
          activity.toolCompletion(id)?.success == true ? '已完成' : '失败',
      ].join(' · ');
    }
    if (call != null) {
      if (!activity.toolIsRunning(call)) return '等待规划引擎复核';
      final detail = activity.toolDetail(call);
      if (detail != null && detail != activity.steps[stepId]?.description) {
        return detail.split('\n').last;
      }
    }
    return '正在执行任务';
  }

  @override
  Widget build(BuildContext context) => RepaintBoundary(
    child: SizedBox(
      height: MediaQuery.textScalerOf(context).scale(19),
      child: ListenableBuilder(
        listenable: Listenable.merge([
          activity.metaRevision,
          activity.activeBlock,
        ]),
        builder: (context, _) => Text(
          _line(),
          key: ValueKey('progress-$stepId'),
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: FlintText.style(
            size: 12,
            height: 1.5,
            color: _ink(context).muted,
          ),
        ),
      ),
    ),
  );
}

class _Pulse extends StatefulWidget {
  const _Pulse();

  @override
  State<_Pulse> createState() => _PulseState();
}

class _PulseState extends State<_Pulse> with SingleTickerProviderStateMixin {
  late final _motion = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 900),
  );

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (MediaQuery.disableAnimationsOf(context)) {
      _motion.stop();
      _motion.value = 1;
    } else if (!_motion.isAnimating) {
      _motion.repeat(reverse: true);
    }
  }

  @override
  void dispose() {
    _motion.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = _ink(context);
    return RepaintBoundary(
      child: FadeTransition(
        opacity: _motion.drive(
          Tween(
            begin: 0.45,
            end: 1.0,
          ).chain(CurveTween(curve: Curves.easeInOut)),
        ),
        child: Container(
          padding: const EdgeInsets.all(4),
          decoration: BoxDecoration(shape: BoxShape.circle, color: p.active),
          child: DecoratedBox(
            decoration: BoxDecoration(shape: BoxShape.circle, color: p.fg),
          ),
        ),
      ),
    );
  }
}
