import 'dart:math' as math;

import 'package:flutter/foundation.dart' show ValueListenable;
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../ipc/connection_supervisor.dart';
import '../ipc/remote_profiles.dart';
import 'display_prefs.dart';
import 'primitives.dart';
import 'remote_daemon_panel.dart';
import 'tokens.dart';

/// Only the active transport drives the pill. Profile probes remain in settings.
class FlintStatusStrip extends StatelessWidget {
  const FlintStatusStrip({
    super.key,
    required this.profile,
    required this.status,
    required this.latencyMs,
    required this.display,
    required this.onManage,
    required this.onRetry,
  });

  final DaemonEndpointProfile profile;
  final ConnectionStatus status;
  final ValueListenable<int?> latencyMs;
  final DisplayPrefs display;
  final VoidCallback onManage;
  final VoidCallback onRetry;

  bool get showConnection =>
      status.canRetry ||
      profile.kind != DaemonEndpointKind.localDefault ||
      status.attempt > 0;

  @override
  Widget build(BuildContext context) {
    return Row(
      mainAxisAlignment: MainAxisAlignment.end,
      mainAxisSize: MainAxisSize.min,
      spacing: 4,
      children: [
        if (showConnection)
          Flexible(
            child: ValueListenableBuilder<int?>(
              valueListenable: latencyMs,
              builder: (context, ms, _) => DaemonConnectionPill(
                profile: profile,
                status: status,
                latencyMs: ms,
                onManage: onManage,
                onRetry: onRetry,
              ),
            ),
          ),
        if (status.canRetry)
          FlintButton(
            key: const ValueKey('status-manage'),
            icon: FlintGlyph.link,
            iconSize: 14,
            height: FlintControl.compact,
            tooltip: '切换连接配置',
            onPressed: onManage,
          ),
        _ReadingMenu(display: display),
      ],
    );
  }
}

class _ReadingMenu extends StatefulWidget {
  const _ReadingMenu({required this.display});
  final DisplayPrefs display;

  @override
  State<_ReadingMenu> createState() => _ReadingMenuState();
}

class _ReadingMenuState extends State<_ReadingMenu> {
  final _portal = OverlayPortalController();
  final _trigger = FocusNode();
  final _menu = FocusScopeNode();

  @override
  void dispose() {
    _trigger.dispose();
    _menu.dispose();
    super.dispose();
  }

  void _close() {
    if (mounted && _portal.isShowing) setState(_portal.hide);
  }

  @override
  Widget build(BuildContext context) => TapRegion(
    groupId: _portal,
    onTapOutside: (_) => _close(),
    child: OverlayPortal.overlayChildLayoutBuilder(
      controller: _portal,
      overlayChildBuilder: _popup,
      child: ListenableBuilder(
        listenable: widget.display,
        builder: (context, _) {
          final prefs = widget.display;
          return SizedBox(
            width: FlintControl.toolbar,
            child: FlintButton(
              key: const ValueKey('status-reading'),
              label: 'Aa',
              tooltip: '阅读排版 · ${prefs.density.label} · ${prefs.size.percent}%',
              focusNode: _trigger,
              selected: _portal.isShowing,
              height: FlintControl.toolbar,
              padding: EdgeInsets.zero,
              onPressed: () {
                if (_portal.isShowing) {
                  _close();
                } else {
                  setState(_portal.show);
                  WidgetsBinding.instance.addPostFrameCallback((_) {
                    if (mounted && _portal.isShowing) _menu.requestFocus();
                  });
                }
              },
            ),
          );
        },
      ),
    ),
  );

  Widget _popup(BuildContext context, OverlayChildLayoutInfo info) {
    final p = FlintPalette.of(context);
    final anchor = MatrixUtils.transformPoint(
      info.childPaintTransform,
      info.childSize.bottomRight(Offset.zero),
    );
    final width = math.min(272.0, info.overlaySize.width - 16);
    final prefs = widget.display;
    return Positioned(
      top: anchor.dy + 6,
      left: (anchor.dx - width).clamp(8.0, info.overlaySize.width - width - 8),
      width: width,
      child: TapRegion(
        groupId: _portal,
        child: FocusScope(
          node: _menu,
          onFocusChange: (focused) {
            if (!focused) _close();
          },
          onKeyEvent: (_, event) {
            if (event is! KeyDownEvent ||
                event.logicalKey != LogicalKeyboardKey.escape ||
                editorIsComposing) {
              return KeyEventResult.ignored;
            }
            _close();
            _trigger.requestFocus();
            return KeyEventResult.handled;
          },
          child: FlintFadeIn(
            child: Container(
              key: const ValueKey('reading-popover'),
              decoration: BoxDecoration(
                color: p.popover,
                borderRadius: BorderRadius.circular(12),
                border: Border.all(color: p.divider),
              ),
              padding: const EdgeInsets.all(14),
              child: ListenableBuilder(
                listenable: prefs,
                builder: (context, _) => Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  spacing: 8,
                  children: [
                    Text(
                      '界面密度',
                      style: FlintText.style(size: 12, color: p.muted),
                    ),
                    FlintPillTabs(
                      labels: [for (final d in DisplayDensity.values) d.label],
                      index: prefs.density.index,
                      itemHeight: FlintControl.compact,
                      onChanged: (i) =>
                          prefs.update(density: DisplayDensity.values[i]),
                    ),
                    Text(
                      '正文与代码字号',
                      style: FlintText.style(size: 12, color: p.muted),
                    ),
                    FlintPillTabs(
                      labels: [
                        for (final s in ReadingSize.values) '${s.percent}%',
                      ],
                      index: prefs.size.index,
                      itemHeight: FlintControl.compact,
                      onChanged: (i) =>
                          prefs.update(size: ReadingSize.values[i]),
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
}
