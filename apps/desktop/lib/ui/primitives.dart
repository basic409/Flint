import 'dart:math' as math;

import 'package:flutter/foundation.dart' show mapEquals;
import 'package:flutter/gestures.dart' show GestureBinding;
import 'package:flutter/physics.dart' show SpringSimulation;
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import 'tokens.dart';

bool isComposingText(TextEditingValue value) =>
    value.isComposingRangeValid && !value.composing.isCollapsed;

EditableTextState? get focusedEditor => FocusManager
    .instance
    .primaryFocus
    ?.context
    ?.findAncestorStateOfType<EditableTextState>();

bool get editorIsComposing {
  final editor = focusedEditor;
  return editor != null && isComposingText(editor.widget.controller.value);
}

extension WorkspaceLabel on Workspace {
  String get displayName => alias ?? name;

  Workspace withAlias(String? value) => Workspace(
    workspaceId: workspaceId,
    name: name,
    rootPath: rootPath,
    cli: cli,
    alias: value,
  );
}

extension ModelCatalogExt on DesktopSettings {
  Iterable<ModelConfig> get availableModels {
    final enabledProviders = providers
        .where((p) => p.enabled)
        .map((p) => p.id)
        .toSet();
    return models.where(
      (m) => m.enabled && enabledProviders.contains(m.providerId),
    );
  }

  ModelConfig? resolveModel(ModelRef? ref) => ref == null
      ? null
      : availableModels.where((m) => m.matchesRef(ref)).firstOrNull;

  CliEngineProfile? resolveCli(String? id) => cliEngines
      .where((profile) => profile.enabled && profile.id == id)
      .firstOrNull;

  String? get plannerName =>
      resolveCli(routing.plannerCli)?.name ??
      resolveModel(routing.planner)?.displayName;

  String? get executorName =>
      resolveCli(routing.executorCli)?.name ??
      resolveModel(routing.executor)?.displayName;

  String displayModel(ModelConfig model) {
    final provider = providers.firstWhere((p) => p.id == model.providerId);
    return '${provider.name} · ${model.displayName}';
  }
}

extension ModelConfigExt on ModelConfig {
  ReasoningEffort get defaultEffort =>
      supportsReasoning == false ? ReasoningEffort.off : ReasoningEffort.medium;

  ModelRef get modelRef => ModelRef(
    providerId: providerId,
    modelId: modelId,
    reasoningEffort: supportsReasoning == false ? null : defaultEffort,
  );

  bool matchesRef(ModelRef? ref) =>
      providerId == ref?.providerId && modelId == ref?.modelId;
}

extension ModelRefExt on ModelRef {
  ModelRef withEffort(ReasoningEffort value) => ModelRef(
    providerId: providerId,
    modelId: modelId,
    reasoningEffort: value,
  );
}

enum FlintGlyph {
  logo,
  keyboard,
  folder,
  branch,
  sidebarLeft,
  sidebarRight,
  plus,
  search,
  settings,
  sun,
  moon,
  arrowUp,
  arrowDown,
  arrowLeft,
  stop,
  chevronDown,
  chevronRight,
  chevronsUpDown,
  check,
  trash,
  link,
  refresh,
  close,
  plan,
  diff,
  shield,
  lock,
  terminal,
  download,
  spark,
  copy,
  pin,
  archive,
  edit,
  more,
  image,
  fileCode,
  quote,
  bolt,
}

class FlintIcon extends StatelessWidget {
  const FlintIcon(
    this.glyph, {
    super.key,
    this.size = 16,
    this.color,
    this.strokeWidth = 1.5,
    this.progress = 1.0,
  });

  final FlintGlyph glyph;
  final double size;
  final Color? color;
  final double strokeWidth;
  final double progress;

  @override
  Widget build(BuildContext context) {
    final resolved =
        color ??
        IconTheme.of(context).color ??
        Theme.of(context).colorScheme.onSurface;
    return CustomPaint(
      size: Size.square(size),
      painter: _FlintIconPainter(
        glyph: glyph,
        color: resolved,
        strokeWidth: strokeWidth,
        progress: progress,
      ),
    );
  }
}

class _FlintIconPainter extends CustomPainter {
  const _FlintIconPainter({
    required this.glyph,
    required this.color,
    required this.strokeWidth,
    required this.progress,
  });

  final FlintGlyph glyph;
  final Color color;
  final double strokeWidth;
  final double progress;

  @override
  void paint(Canvas canvas, Size size) {
    final s = size.width / 16.0;
    double snap(double v) => (v * s).floorToDouble() + 0.5;
    Offset pt(double x, double y) => Offset(x * s, y * s);
    Offset sp(double x, double y) => Offset(snap(x), snap(y));

    final stroke = Paint()
      ..color = color
      ..style = PaintingStyle.stroke
      ..strokeWidth = strokeWidth
      ..strokeCap = StrokeCap.round
      ..strokeJoin = StrokeJoin.round
      ..isAntiAlias = true;

    final fill = Paint()
      ..color = color
      ..style = PaintingStyle.fill
      ..isAntiAlias = true;

    RRect box(double l, double t, double r, double b, double rad) =>
        RRect.fromLTRBR(
          snap(l),
          snap(t),
          snap(r),
          snap(b),
          Radius.circular(rad * s),
        );

    switch (glyph) {
      case FlintGlyph.logo:
        // Matches app_icon.svg (viewBox 128x128, foreground centered in 24..104).
        final k = size.width / 80.0;
        double fx(double x) => (x - 24.0) * k;
        double fy(double y) => (y - 24.0) * k;
        final mark = Path()
          ..moveTo(fx(45.88), fy(45.42))
          ..lineTo(fx(77.27), fy(32.35))
          ..arcToPoint(
            Offset(fx(91.65), fy(46.73)),
            radius: Radius.circular(11.0 * k),
            largeArc: false,
            clockwise: true,
          )
          ..lineTo(fx(83.81), fy(65.58))
          ..arcToPoint(
            Offset(fx(67.46), fy(90.46)),
            radius: Radius.circular(19.0 * k),
            largeArc: false,
            clockwise: false,
          )
          ..arcToPoint(
            Offset(fx(45.88), fy(45.42)),
            radius: Radius.circular(25.0 * k),
            largeArc: true,
            clockwise: true,
          )
          ..close();
        canvas.drawPath(mark, fill);
        canvas.drawCircle(Offset(fx(85.5), fy(84.5)), 12.0 * k, fill);
      case FlintGlyph.keyboard:
        canvas.drawRRect(box(1, 3, 15, 13, 2), stroke);
        for (final y in [6.0, 8.0]) {
          for (final x in [3.5, 6.5, 9.5, 12.5]) {
            canvas.drawCircle(pt(x, y), 0.7 * s, fill);
          }
        }
        canvas.drawLine(sp(5, 10), sp(11, 10), stroke);
      case FlintGlyph.folder:
        canvas.drawPath(
          Path()
            ..moveTo(snap(1), snap(5))
            ..quadraticBezierTo(snap(1), snap(3), snap(3), snap(3))
            ..lineTo(snap(5), snap(3))
            ..cubicTo(snap(7), snap(3), snap(7), snap(5), snap(9), snap(5))
            ..lineTo(snap(12), snap(5))
            ..quadraticBezierTo(snap(14), snap(5), snap(14), snap(7))
            ..lineTo(snap(14), snap(11))
            ..quadraticBezierTo(snap(14), snap(13), snap(12), snap(13))
            ..lineTo(snap(3), snap(13))
            ..quadraticBezierTo(snap(1), snap(13), snap(1), snap(11))
            ..close(),
          stroke,
        );
      case FlintGlyph.branch:
        canvas.drawCircle(sp(4, 3), 1.7 * s, stroke);
        canvas.drawCircle(sp(11, 3), 1.7 * s, stroke);
        canvas.drawCircle(sp(4, 12), 1.7 * s, stroke);
        canvas.drawLine(sp(4, 5), sp(4, 10), stroke);
        canvas.drawPath(
          Path()
            ..moveTo(snap(11), snap(5))
            ..cubicTo(snap(11), snap(9), snap(4), snap(6), snap(4), snap(10)),
          stroke,
        );
      case FlintGlyph.sidebarLeft:
        canvas.drawRRect(box(2, 2, 14, 14, 2.2), stroke);
        canvas.drawLine(sp(6, 2), sp(6, 14), stroke);
      case FlintGlyph.sidebarRight:
        canvas.drawRRect(box(2, 2, 14, 14, 2.2), stroke);
        canvas.drawLine(sp(10, 2), sp(10, 14), stroke);
      case FlintGlyph.plus:
        canvas.drawLine(sp(8, 3), sp(8, 13), stroke);
        canvas.drawLine(sp(3, 8), sp(13, 8), stroke);
      case FlintGlyph.search:
        canvas.drawCircle(pt(7, 7), 4.1 * s, stroke);
        canvas.drawLine(pt(10.1, 10.1), pt(13.5, 13.5), stroke);
      case FlintGlyph.settings:
        // Clean minimalist 6-tooth precision gear with centered hub ring.
        canvas.drawCircle(pt(8, 8), 2.35 * s, stroke);
        final gear = Path();
        const teeth = 6;
        const innerR = 4.65;
        const outerR = 6.25;
        for (var i = 0; i < teeth; i++) {
          final base = (i * 2 * math.pi / teeth) - math.pi / 2;
          final a0 = base - 0.28;
          final a1 = base - 0.16;
          final a2 = base + 0.16;
          final a3 = base + 0.28;
          final p0 = pt(8 + math.cos(a0) * innerR, 8 + math.sin(a0) * innerR);
          final p1 = pt(8 + math.cos(a1) * outerR, 8 + math.sin(a1) * outerR);
          final p2 = pt(8 + math.cos(a2) * outerR, 8 + math.sin(a2) * outerR);
          final p3 = pt(8 + math.cos(a3) * innerR, 8 + math.sin(a3) * innerR);
          if (i == 0) {
            gear.moveTo(p0.dx, p0.dy);
          } else {
            gear.lineTo(p0.dx, p0.dy);
          }
          gear
            ..lineTo(p1.dx, p1.dy)
            ..lineTo(p2.dx, p2.dy)
            ..lineTo(p3.dx, p3.dy);
        }
        gear.close();
        canvas.drawPath(gear, stroke);
      case FlintGlyph.sun:
        canvas.drawCircle(pt(8, 8), 2.5 * s, stroke);
        for (var i = 0; i < 8; i++) {
          final a = i * math.pi / 4;
          final dx = math.cos(a);
          final dy = math.sin(a);
          canvas.drawLine(
            pt(8 + dx * 4.5, 8 + dy * 4.5),
            pt(8 + dx * 6.2, 8 + dy * 6.2),
            stroke,
          );
        }
      case FlintGlyph.moon:
        canvas.drawPath(
          Path()
            ..moveTo(12.8 * s, 9.8 * s)
            ..arcToPoint(
              pt(6.2, 3.2),
              radius: Radius.circular(4.8 * s),
              clockwise: true,
            )
            ..arcToPoint(
              pt(12.8, 9.8),
              radius: Radius.circular(5.4 * s),
              clockwise: false,
              largeArc: true,
            )
            ..close(),
          stroke,
        );
      case FlintGlyph.arrowUp:
        canvas.drawLine(sp(8, 13), sp(8, 3), stroke);
        canvas.drawPath(
          Path()
            ..moveTo(4.4 * s, 6.6 * s)
            ..lineTo(snap(8), snap(3))
            ..lineTo(11.6 * s, 6.6 * s),
          stroke,
        );
      case FlintGlyph.arrowDown:
        canvas.drawLine(sp(8, 3), sp(8, 13), stroke);
        canvas.drawPath(
          Path()
            ..moveTo(4.4 * s, 9.4 * s)
            ..lineTo(snap(8), snap(13))
            ..lineTo(11.6 * s, 9.4 * s),
          stroke,
        );
      case FlintGlyph.arrowLeft:
        canvas.drawLine(sp(13, 8), sp(3, 8), stroke);
        canvas.drawPath(
          Path()
            ..moveTo(6.6 * s, 4.4 * s)
            ..lineTo(snap(3), snap(8))
            ..lineTo(6.6 * s, 11.6 * s),
          stroke,
        );
      case FlintGlyph.stop:
        canvas.drawRRect(
          RRect.fromLTRBR(
            4.5 * s,
            4.5 * s,
            11.5 * s,
            11.5 * s,
            Radius.circular(1.6 * s),
          ),
          fill,
        );
      case FlintGlyph.chevronDown:
        canvas.drawPath(
          Path()
            ..moveTo(4.2 * s, 6.2 * s)
            ..lineTo(8 * s, 10 * s)
            ..lineTo(11.8 * s, 6.2 * s),
          stroke,
        );
      case FlintGlyph.chevronRight:
        canvas.drawPath(
          Path()
            ..moveTo(6.2 * s, 4.2 * s)
            ..lineTo(10 * s, 8 * s)
            ..lineTo(6.2 * s, 11.8 * s),
          stroke,
        );
      case FlintGlyph.chevronsUpDown:
        canvas.drawPath(
          Path()
            ..moveTo(5 * s, 6 * s)
            ..lineTo(8 * s, 3.2 * s)
            ..lineTo(11 * s, 6 * s),
          stroke,
        );
        canvas.drawPath(
          Path()
            ..moveTo(5 * s, 10 * s)
            ..lineTo(8 * s, 12.8 * s)
            ..lineTo(11 * s, 10 * s),
          stroke,
        );
      case FlintGlyph.check:
        final path = Path()
          ..moveTo(3.5 * s, 8.2 * s)
          ..lineTo(6.6 * s, 11.4 * s)
          ..lineTo(12.6 * s, 4.8 * s);
        if (progress >= 1) {
          canvas.drawPath(path, stroke);
        } else if (progress > 0) {
          final metric = path.computeMetrics().first;
          canvas.drawPath(
            metric.extractPath(0, metric.length * progress),
            stroke,
          );
        }
      case FlintGlyph.trash:
        canvas.drawLine(sp(3, 4), sp(13, 4), stroke);
        canvas.drawLine(sp(6, 2), sp(10, 2), stroke);
        canvas.drawLine(sp(6, 4), sp(6, 2), stroke);
        canvas.drawLine(sp(10, 4), sp(10, 2), stroke);
        canvas.drawPath(
          Path()
            ..moveTo(snap(4), snap(4))
            ..lineTo(snap(5), snap(13))
            ..lineTo(snap(11), snap(13))
            ..lineTo(snap(12), snap(4)),
          stroke,
        );
      case FlintGlyph.link:
        canvas.drawPath(
          Path()
            ..moveTo(6.6 * s, 9.4 * s)
            ..lineTo(5.2 * s, 10.8 * s)
            ..arcToPoint(
              pt(5.2, 5.2),
              radius: Radius.circular(2.8 * s),
              clockwise: true,
            )
            ..lineTo(6.6 * s, 6.6 * s),
          stroke,
        );
        canvas.drawPath(
          Path()
            ..moveTo(9.4 * s, 6.6 * s)
            ..lineTo(10.8 * s, 5.2 * s)
            ..arcToPoint(
              pt(10.8, 10.8),
              radius: Radius.circular(2.8 * s),
              clockwise: true,
            )
            ..lineTo(9.4 * s, 9.4 * s),
          stroke,
        );
        canvas.drawLine(sp(6, 8), sp(10, 8), stroke);
      case FlintGlyph.refresh:
        // Clean 300-degree clockwise circular arrow ending cleanly at top-right tip.
        canvas.drawArc(
          Rect.fromCircle(center: pt(8, 8), radius: 4.9 * s),
          0.32,
          5.22,
          false,
          stroke,
        );
        canvas.drawPath(
          Path()
            ..moveTo(12.8 * s, 2.6 * s)
            ..lineTo(12.8 * s, 5.9 * s)
            ..lineTo(9.5 * s, 5.9 * s),
          stroke,
        );
      case FlintGlyph.close:
        canvas.drawLine(pt(4.5, 4.5), pt(11.5, 11.5), stroke);
        canvas.drawLine(pt(11.5, 4.5), pt(4.5, 11.5), stroke);
      case FlintGlyph.plan:
        canvas.drawLine(sp(6, 4), sp(13, 4), stroke);
        canvas.drawLine(sp(6, 8), sp(13, 8), stroke);
        canvas.drawLine(sp(6, 12), sp(13, 12), stroke);
        canvas.drawCircle(Offset(snap(3), snap(4)), 0.9 * s, fill);
        canvas.drawCircle(Offset(snap(3), snap(8)), 0.9 * s, fill);
        canvas.drawCircle(Offset(snap(3), snap(12)), 0.9 * s, fill);
      case FlintGlyph.diff:
        // Clean balanced +/- symbol without a cramped outer frame.
        canvas.drawLine(sp(4, 6), sp(12, 6), stroke);
        canvas.drawLine(sp(8, 2.5), sp(8, 9.5), stroke);
        canvas.drawLine(sp(4, 12.5), sp(12, 12.5), stroke);
      case FlintGlyph.lock:
        canvas.drawRRect(box(3, 7, 13, 14, 1.8), stroke);
        canvas.drawPath(
          Path()
            ..moveTo(snap(5), snap(7))
            ..lineTo(snap(5), snap(5))
            ..cubicTo(snap(5), 1 * s, snap(11), 1 * s, snap(11), snap(5))
            ..lineTo(snap(11), snap(7)),
          stroke,
        );
        canvas.drawLine(sp(8, 10), sp(8, 11), stroke);
      case FlintGlyph.shield:
        canvas.drawPath(
          Path()
            ..moveTo(snap(8), 2.4 * s)
            ..lineTo(12.8 * s, 4.2 * s)
            ..lineTo(12.8 * s, 8 * s)
            ..quadraticBezierTo(12.8 * s, 11.8 * s, snap(8), 13.8 * s)
            ..quadraticBezierTo(3.2 * s, 11.8 * s, 3.2 * s, 8 * s)
            ..lineTo(3.2 * s, 4.2 * s)
            ..close(),
          stroke,
        );
      case FlintGlyph.terminal:
        canvas.drawRRect(box(2, 3, 14, 13, 2.2), stroke);
        canvas.drawPath(
          Path()
            ..moveTo(4.8 * s, 6.2 * s)
            ..lineTo(7 * s, 8 * s)
            ..lineTo(4.8 * s, 9.8 * s),
          stroke,
        );
        canvas.drawLine(sp(8, 10), sp(11, 10), stroke);
      case FlintGlyph.download:
        canvas.drawLine(sp(8, 3), sp(8, 10), stroke);
        canvas.drawPath(
          Path()
            ..moveTo(5 * s, 7.2 * s)
            ..lineTo(snap(8), snap(10))
            ..lineTo(11 * s, 7.2 * s),
          stroke,
        );
        canvas.drawLine(sp(3, 13), sp(13, 13), stroke);
      case FlintGlyph.spark:
        canvas.drawPath(
          Path()
            ..moveTo(snap(8), 2.5 * s)
            ..lineTo(9.4 * s, 6.6 * s)
            ..lineTo(13.5 * s, snap(8))
            ..lineTo(9.4 * s, 9.4 * s)
            ..lineTo(snap(8), 13.5 * s)
            ..lineTo(6.6 * s, 9.4 * s)
            ..lineTo(2.5 * s, snap(8))
            ..lineTo(6.6 * s, 6.6 * s)
            ..close(),
          stroke,
        );
      case FlintGlyph.copy:
        canvas.drawRRect(box(5, 5, 13, 13, 1.8), stroke);
        canvas.drawPath(
          Path()
            ..moveTo(snap(5), snap(11))
            ..lineTo(snap(3), snap(11))
            ..lineTo(snap(3), snap(3))
            ..lineTo(snap(11), snap(3))
            ..lineTo(snap(11), snap(5)),
          stroke,
        );
      case FlintGlyph.pin:
        canvas.drawPath(
          Path()
            ..moveTo(5.6 * s, 3.2 * s)
            ..lineTo(10.4 * s, 3.2 * s)
            ..lineTo(9.8 * s, 7.6 * s)
            ..lineTo(12.2 * s, 9.6 * s)
            ..lineTo(3.8 * s, 9.6 * s)
            ..lineTo(6.2 * s, 7.6 * s)
            ..close(),
          stroke,
        );
        canvas.drawLine(sp(8, 10), sp(8, 13.8), stroke);
      case FlintGlyph.archive:
        // Crisp Lucide-style archive box with lid lip and centered handle bar.
        canvas.drawRRect(box(1.5, 2.5, 14.5, 5.5, 1.3), stroke);
        canvas.drawPath(
          Path()
            ..moveTo(snap(2.5), snap(5.5))
            ..lineTo(snap(2.5), snap(12.2))
            ..quadraticBezierTo(snap(2.5), snap(13.5), snap(3.8), snap(13.5))
            ..lineTo(snap(12.2), snap(13.5))
            ..quadraticBezierTo(snap(13.5), snap(13.5), snap(13.5), snap(12.2))
            ..lineTo(snap(13.5), snap(5.5)),
          stroke,
        );
        canvas.drawLine(sp(6.2, 9.2), sp(9.8, 9.2), stroke);
      case FlintGlyph.edit:
        canvas.drawPath(
          Path()
            ..moveTo(10.8 * s, 3.0 * s)
            ..lineTo(13.0 * s, 5.2 * s)
            ..lineTo(5.6 * s, 12.6 * s)
            ..lineTo(3.0 * s, 13.0 * s)
            ..lineTo(3.4 * s, 10.4 * s)
            ..close(),
          stroke,
        );
      case FlintGlyph.more:
        canvas.drawCircle(Offset(4.0 * s, snap(8)), 1.0 * s, fill);
        canvas.drawCircle(Offset(8.0 * s, snap(8)), 1.0 * s, fill);
        canvas.drawCircle(Offset(12.0 * s, snap(8)), 1.0 * s, fill);
      case FlintGlyph.image:
        canvas.drawRRect(box(2, 3, 14, 13, 2.0), stroke);
        canvas.drawCircle(Offset(5.4 * s, 6.2 * s), 1.1 * s, fill);
        canvas.drawPath(
          Path()
            ..moveTo(3.2 * s, 11.8 * s)
            ..lineTo(6.6 * s, 8.4 * s)
            ..lineTo(9.2 * s, 10.6 * s)
            ..lineTo(11.0 * s, 8.8 * s)
            ..lineTo(13.2 * s, 11.8 * s),
          stroke,
        );
      case FlintGlyph.fileCode:
        // Airy minimalist folded-corner document with two clean content lines.
        canvas.drawPath(
          Path()
            ..moveTo(snap(3.5), snap(2))
            ..lineTo(snap(9.5), snap(2))
            ..lineTo(snap(12.5), snap(5))
            ..lineTo(snap(12.5), snap(14))
            ..lineTo(snap(3.5), snap(14))
            ..close(),
          stroke,
        );
        canvas.drawPath(
          Path()
            ..moveTo(snap(9.5), snap(2))
            ..lineTo(snap(9.5), snap(5))
            ..lineTo(snap(12.5), snap(5)),
          stroke,
        );
        canvas.drawLine(sp(5.8, 8.2), sp(10.2, 8.2), stroke);
        canvas.drawLine(sp(5.8, 11.0), sp(8.8, 11.0), stroke);
      case FlintGlyph.quote:
        canvas.drawPath(
          Path()
            ..moveTo(3.2 * s, 9.0 * s)
            ..lineTo(3.2 * s, 6.5 * s)
            ..quadraticBezierTo(3.2 * s, 4.2 * s, 6.2 * s, 4.2 * s)
            ..moveTo(9.4 * s, 9.0 * s)
            ..lineTo(9.4 * s, 6.5 * s)
            ..quadraticBezierTo(9.4 * s, 4.2 * s, 12.4 * s, 4.2 * s),
          stroke,
        );
        canvas.drawRRect(box(3, 8, 7, 12, 1.0), stroke);
        canvas.drawRRect(box(9, 8, 13, 12, 1.0), stroke);
      case FlintGlyph.bolt:
        canvas.drawPath(
          Path()
            ..moveTo(9.2 * s, 2.0 * s)
            ..lineTo(4.0 * s, 8.8 * s)
            ..lineTo(8.0 * s, 8.8 * s)
            ..lineTo(6.8 * s, 14.0 * s)
            ..lineTo(12.0 * s, 7.2 * s)
            ..lineTo(8.0 * s, 7.2 * s)
            ..close(),
          stroke,
        );
    }
  }

  @override
  bool shouldRepaint(_FlintIconPainter old) =>
      old.glyph != glyph ||
      old.color != color ||
      old.strokeWidth != strokeWidth ||
      old.progress != progress;
}

String runningHint(String action) => '本轮正在执行，停止或等待本轮完成后可$action';

// Flutter's traditional highlight mode includes mouse clicks on desktop.
// Observe navigation before traversal and clear it even on a click elsewhere.
class _NavigationMode extends ValueNotifier<bool> {
  _NavigationMode() : super(false);

  KeyEventResult _key(KeyEvent event) {
    if (event is! KeyUpEvent &&
        !event.synthesized &&
        (const [
              LogicalKeyboardKey.tab,
              LogicalKeyboardKey.arrowUp,
              LogicalKeyboardKey.arrowDown,
              LogicalKeyboardKey.arrowLeft,
              LogicalKeyboardKey.arrowRight,
              LogicalKeyboardKey.contextMenu,
            ].contains(event.logicalKey) ||
            (event.logicalKey == LogicalKeyboardKey.f10 &&
                HardwareKeyboard.instance.isShiftPressed))) {
      value = true;
    }
    return KeyEventResult.ignored;
  }

  void _pointer(PointerEvent event) {
    if (event is PointerDownEvent) value = false;
  }

  @override
  void addListener(VoidCallback listener) {
    if (!hasListeners) {
      FocusManager.instance.addEarlyKeyEventHandler(_key);
      GestureBinding.instance.pointerRouter.addGlobalRoute(_pointer);
    }
    super.addListener(listener);
  }

  @override
  void removeListener(VoidCallback listener) {
    super.removeListener(listener);
    if (!hasListeners) {
      FocusManager.instance.removeEarlyKeyEventHandler(_key);
      GestureBinding.instance.pointerRouter.removeGlobalRoute(_pointer);
      value = false;
    }
  }
}

/// Paint over the control without changing its size or adding a tab stop.
class FlintFocusRing extends StatelessWidget {
  const FlintFocusRing({
    super.key,
    required this.child,
    this.radius = 8,
    this.circular = false,
    this.inverse = false,
    this.focusNode,
  });

  static final _navigation = _NavigationMode();
  final Widget child;
  final double radius;
  final bool circular;
  final bool inverse;
  final FocusNode? focusNode;

  @override
  Widget build(BuildContext context) {
    final ring = ListenableBuilder(
      // Keep this subscription stable even when a lone field rebuilds.
      // Removing the last listener resets the shared input modality.
      listenable: _navigation,
      child: child,
      builder: (context, child) {
        final p = FlintPalette.of(context);
        Widget decorate(bool focused) => DecoratedBox(
          position: DecorationPosition.foreground,
          decoration: BoxDecoration(
            shape: circular ? BoxShape.circle : BoxShape.rectangle,
            borderRadius: circular ? null : BorderRadius.circular(radius),
            border: _navigation.value && focused
                ? Border.all(color: inverse ? p.bg : p.fg)
                : null,
          ),
          child: child,
        );
        final node = focusNode;
        if (node == null) return decorate(Focus.of(context).hasFocus);
        return ListenableBuilder(
          listenable: node,
          builder: (_, _) => decorate(node.hasPrimaryFocus),
        );
      },
    );
    if (focusNode != null) return ring;
    return Focus(canRequestFocus: false, includeSemantics: false, child: ring);
  }
}

/// A group of controls with matching corners, inset field borders and timing.
class FlintControlTheme extends InheritedWidget {
  const FlintControlTheme({
    super.key,
    required this.radius,
    required this.duration,
    required super.child,
  });

  final double radius;
  final Duration duration;

  static FlintControlTheme? maybeOf(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<FlintControlTheme>();

  @override
  bool updateShouldNotify(FlintControlTheme oldWidget) =>
      oldWidget.radius != radius || oldWidget.duration != duration;
}

/// Single-click tactile desktop button with keyboard-only focus feedback.
class FlintButton extends StatefulWidget {
  const FlintButton({
    super.key,
    required this.onPressed,
    this.label,
    this.labelStyle,
    this.outlined = false,
    this.tooltip,
    this.semanticLabel,
    this.disabledTooltip,
    this.showLockBadge = false,
    this.icon,
    this.trailingIcon,
    this.keyHint,
    this.focusNode,
    this.primary = false,
    this.tonal = false,
    this.selected = false,
    this.danger = false,
    this.circular = false,
    FlintButtonSize? size,
    this._height,
    this.padding,
    this._fontSize,
    this._iconSize,
    this.expand = false,
    this.alignment = Alignment.center,
  }) : size =
           size ??
           (label == null ? FlintButtonSize.toolbar : FlintButtonSize.standard),
       assert(label != null || (tooltip != null && tooltip != ''));

  final VoidCallback? onPressed;
  final String? label;
  final TextStyle? labelStyle;
  final bool outlined;
  final String? tooltip;
  final String? semanticLabel;
  final String? disabledTooltip;
  final bool showLockBadge;
  final FlintGlyph? icon;
  final FlintGlyph? trailingIcon;
  final String? keyHint;
  final FocusNode? focusNode;
  final bool primary;
  final bool tonal;
  final bool selected;
  final bool danger;
  final bool circular;
  final FlintButtonSize size;
  final double? _height;
  final double? _fontSize;
  final double? _iconSize;

  // Snap legacy height hints onto the same scale as named sizes.
  FlintButtonSize get _dimensions {
    if (expand) return FlintButtonSize.standard;
    final h = _height;
    if (h == null) return size;
    if (h < FlintButtonSize.toolbar.height) return FlintButtonSize.compact;
    if (h < FlintButtonSize.standard.height) return FlintButtonSize.toolbar;
    return FlintButtonSize.standard;
  }

  double get height => expand && primary
      ? FlintButtonSize.expandedPrimaryHeight
      : _dimensions.height;
  double get fontSize => _fontSize ?? _dimensions.fontSize;
  double get iconSize => _iconSize ?? _dimensions.iconSize;
  final EdgeInsetsGeometry? padding;

  final bool expand;
  final AlignmentGeometry alignment;

  @override
  State<FlintButton> createState() => _FlintButtonState();
}

class _FlintButtonState extends State<FlintButton> {
  final _states = WidgetStatesController();
  bool _pressed = false;
  bool _hovered = false;

  @override
  void initState() {
    super.initState();
    _states.addListener(_onInteraction);
  }

  void _onInteraction() {
    // TextButton also synchronizes its disabled state during build. Only
    // pointer and keyboard interaction should start a new color transition.
    final pressed = _states.value.contains(WidgetState.pressed);
    final hovered = _states.value.contains(WidgetState.hovered);
    if (pressed == _pressed && hovered == _hovered) return;
    _pressed = pressed;
    _hovered = hovered;
    if (widget.onPressed != null) setState(() {});
  }

  @override
  void dispose() {
    _states.removeListener(_onInteraction);
    _states.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final enabled = widget.onPressed != null;
    final reason = enabled ? null : widget.disabledTooltip;
    final locked = !enabled && widget.showLockBadge;
    final iconOnly = widget.label == null && widget.icon != null;
    final controls = FlintControlTheme.maybeOf(context);
    final radius = controls?.radius ?? FlintButtonSize.radius;
    final OutlinedBorder shape = widget.circular
        ? const CircleBorder()
        : RoundedRectangleBorder(borderRadius: BorderRadius.circular(radius));

    Color bg(Set<WidgetState> states) {
      if (widget.danger) {
        if (!enabled) return p.surface;
        if (states.contains(WidgetState.pressed)) {
          return Color.lerp(p.dangerBg, p.dangerFg, 0.12)!;
        }
        if (states.contains(WidgetState.hovered)) {
          return Color.lerp(p.dangerBg, p.dangerFg, 0.06)!;
        }
        return p.dangerBg;
      }
      if (!enabled && (widget.selected || widget.primary)) return p.active;
      if (widget.primary) {
        if (states.contains(WidgetState.pressed)) return p.accentPressed;
        if (states.contains(WidgetState.hovered)) return p.accentHover;
        return p.accent;
      }
      if (enabled && states.contains(WidgetState.pressed)) return p.pressed;
      if (widget.selected) return p.accentSurface;
      if (enabled && states.contains(WidgetState.hovered)) return p.hover;
      if (widget.tonal) return p.elevated;
      return p.hover.withValues(alpha: 0);
    }

    Color fg(Set<WidgetState> states) {
      if (!enabled) {
        return reason == null ? p.muted : p.muted.withValues(alpha: 0.78);
      }
      if (widget.danger) return p.dangerFg;
      if (widget.primary) return p.onAccent;
      if (states.contains(WidgetState.pressed)) return p.fg;
      if (widget.selected) return p.accent;
      if (states.contains(WidgetState.hovered) ||
          states.contains(WidgetState.focused)) {
        return p.fg;
      }
      return iconOnly ? p.muted : p.fg;
    }

    final pad =
        widget.padding ??
        (iconOnly
            ? EdgeInsets.zero
            : EdgeInsets.symmetric(horizontal: widget._dimensions.inset));

    final child = iconOnly
        ? Semantics(
            label: widget.tooltip,
            child: FlintIcon(
              locked ? FlintGlyph.lock : widget.icon!,
              size: widget.iconSize,
            ),
          )
        : Row(
            mainAxisSize: widget.expand ? MainAxisSize.max : MainAxisSize.min,
            mainAxisAlignment: widget.alignment == Alignment.centerLeft
                ? MainAxisAlignment.start
                : MainAxisAlignment.center,
            spacing: 6,
            children: [
              if (widget.icon case final g?)
                FlintIcon(g, size: widget.iconSize),
              if (widget.label case final text?)
                Flexible(
                  child: Text(
                    text,
                    semanticsLabel: widget.semanticLabel,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style:
                        widget.labelStyle ??
                        FlintText.style(
                          size: widget.fontSize,
                          weight: widget.primary
                              ? FontWeight.w600
                              : FontWeight.w500,
                        ),
                  ),
                ),
              if (widget.keyHint case final hint? when enabled)
                DecoratedBox(
                  decoration: BoxDecoration(
                    border: p.hairline,
                    borderRadius: BorderRadius.circular(4),
                  ),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 4,
                      vertical: 1,
                    ),
                    child: Text(
                      hint,
                      style: FlintText.style(
                        size: 10,
                        monospace: true,
                        color: fg(_states.value),
                        height: 1.25,
                      ),
                    ),
                  ),
                ),
              if (locked)
                const FlintIcon(FlintGlyph.lock, size: 13)
              else if (widget.trailingIcon case final g?)
                FlintIcon(g, size: math.max(12, widget.iconSize - 2)),
            ],
          );

    // Animate the fill only. Pointer targets and glyphs stay pixel-aligned,
    // and a fast release interpolates from the current shade.
    Widget button = TweenAnimationBuilder<Color?>(
      duration:
          controls?.duration ??
          FlintMotion.resolve(
            context,
            _states.value.contains(WidgetState.pressed)
                ? FlintMotion.press
                : FlintMotion.hover,
          ),
      curve: Curves.easeOut,
      tween: ColorTween(end: bg(_states.value)),
      child: child,
      builder: (context, color, content) => TextButton(
        focusNode: widget.focusNode,
        statesController: _states,
        onPressed: widget.onPressed,
        style: ButtonStyle(
          alignment: widget.alignment,
          visualDensity: VisualDensity.standard,
          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
          minimumSize: WidgetStatePropertyAll(
            iconOnly
                ? Size.square(widget.height)
                : Size(widget._dimensions.minWidth, widget.height),
          ),
          maximumSize: iconOnly
              ? null
              : WidgetStatePropertyAll(
                  Size.fromWidth(widget._dimensions.maxWidth),
                ),
          fixedSize: iconOnly
              ? WidgetStatePropertyAll(Size.square(widget.height))
              : null,
          padding: WidgetStatePropertyAll(pad),
          shape: WidgetStatePropertyAll(shape),
          elevation: const WidgetStatePropertyAll(0),
          splashFactory: NoSplash.splashFactory,
          surfaceTintColor: const WidgetStatePropertyAll(Colors.transparent),
          shadowColor: const WidgetStatePropertyAll(Colors.transparent),
          overlayColor: const WidgetStatePropertyAll(Colors.transparent),
          side: widget.outlined
              ? WidgetStateProperty.resolveWith((states) {
                  final active =
                      widget.selected ||
                      states.contains(WidgetState.hovered) ||
                      states.contains(WidgetState.pressed) ||
                      states.contains(WidgetState.focused);
                  return BorderSide(
                    color: active && enabled
                        ? p.fg.withValues(alpha: .20)
                        : p.divider,
                  );
                })
              : const WidgetStatePropertyAll(BorderSide.none),
          animationDuration: FlintMotion.instant,
          backgroundColor: WidgetStatePropertyAll(color),
          foregroundColor: WidgetStateProperty.resolveWith(fg),
          iconColor: WidgetStateProperty.resolveWith(fg),
          mouseCursor: WidgetStatePropertyAll(
            enabled ? SystemMouseCursors.click : SystemMouseCursors.basic,
          ),
        ),
        child: content!,
      ),
    );

    button = ClipRRect(
      borderRadius: BorderRadius.circular(
        widget.circular ? widget.height / 2 : FlintButtonSize.radius,
      ),
      child: button,
    );
    final hint = reason ?? widget.tooltip;
    if (hint != null) {
      button = Tooltip(
        message: hint,
        waitDuration: reason == null ? null : Duration.zero,
        child: button,
      );
    }

    button = FlintFocusRing(
      focusNode: widget.focusNode,
      radius: radius,
      circular: widget.circular,
      inverse: widget.primary && !widget.danger,
      child: button,
    );
    if (widget.expand && !iconOnly) {
      // Loosen a stretching Column before applying the action width cap.
      button = Align(
        widthFactor: 1,
        alignment: widget.alignment,
        child: button,
      );
    }
    return button;
  }
}

/// Single-child fade entrance with zero overlapping subtrees.
class FlintFadeIn extends StatelessWidget {
  const FlintFadeIn({
    super.key,
    required this.child,
    this.duration = const Duration(milliseconds: 140),
    this.offsetY = 4.0,
  });

  final Widget child;
  final Duration duration;
  final double offsetY;

  @override
  Widget build(BuildContext context) {
    if (MediaQuery.disableAnimationsOf(context)) return child;
    return TweenAnimationBuilder<double>(
      tween: Tween(begin: 0.0, end: 1.0),
      duration: duration,
      curve: FlintMotion.easeOut,
      child: child,
      builder: (context, t, child) => Opacity(
        opacity: t,
        child: offsetY == 0
            ? child
            : Transform.translate(
                offset: Offset(0, offsetY * (1.0 - t)),
                child: child,
              ),
      ),
    );
  }
}

/// Single-layer directional settle transition (starts at soft 0.4 opacity with
/// a pixel-snapped 6px glide) — zero blank white flash, zero double-text
/// ghosting, zero listener leaks.
class FlintSlideSwitch extends StatelessWidget {
  const FlintSlideSwitch({
    super.key,
    required this.child,
    this.direction = 1.0,
    this.axis = Axis.vertical,
    this.distance = 6.0,
    this.duration = const Duration(milliseconds: 165),
    this.reverseDuration = const Duration(milliseconds: 110),
  });

  final Widget child;
  final double direction;
  final Axis axis;
  final double distance;
  final Duration duration;
  final Duration reverseDuration;

  @override
  Widget build(BuildContext context) {
    if (MediaQuery.disableAnimationsOf(context)) return child;
    return ClipRect(
      child: TweenAnimationBuilder<double>(
        key: child.key,
        tween: Tween(begin: 0.0, end: 1.0),
        duration: duration,
        curve: Curves.easeOutCubic,
        child: RepaintBoundary(child: child),
        builder: (context, t, inner) {
          final delta = snapToPixel(context, (1.0 - t) * distance * direction);
          final offset = axis == Axis.vertical
              ? Offset(0, delta)
              : Offset(delta, 0);
          return Opacity(
            opacity: 0.4 + 0.6 * t,
            child: Transform.translate(offset: offset, child: inner),
          );
        },
      ),
    );
  }
}

/// Smooth, bounded, interruptible presence transition for floating buttons,
/// badges, pills, and optional inline controls.
class FlintPresence extends StatefulWidget {
  const FlintPresence({
    super.key,
    required this.visible,
    required this.child,
    this.slideY = 0.0,
    this.collapseWidth = false,
  });

  final bool visible;
  final Widget child;
  final double slideY;
  final bool collapseWidth;

  @override
  State<FlintPresence> createState() => _FlintPresenceState();
}

class _FlintPresenceState extends State<FlintPresence>
    with SingleTickerProviderStateMixin {
  late final AnimationController _ctrl = AnimationController(
    vsync: this,
    value: widget.visible ? 1.0 : 0.0,
    duration: const Duration(milliseconds: 165),
    reverseDuration: const Duration(milliseconds: 120),
  );

  @override
  void didUpdateWidget(FlintPresence oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.visible == widget.visible) return;
    final target = widget.visible ? 1.0 : 0.0;
    if (MediaQuery.disableAnimationsOf(context)) {
      _ctrl.value = target;
    } else {
      _ctrl.animateTo(
        target,
        duration: widget.visible
            ? const Duration(milliseconds: 165)
            : const Duration(milliseconds: 120),
        curve: widget.visible ? FlintMotion.easeOut : FlintMotion.easeExit,
      );
    }
  }

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => AnimatedBuilder(
    animation: _ctrl,
    child: FadeTransition(opacity: _ctrl, child: widget.child),
    builder: (context, child) {
      final t = _ctrl.value;
      if (!widget.visible && t <= 0.001) {
        return const SizedBox.shrink();
      }
      Widget out = Transform.translate(
        offset: Offset(0, snapToPixel(context, widget.slideY * (1.0 - t))),
        child: Transform.scale(scale: 0.93 + 0.07 * t, child: child),
      );
      if (widget.collapseWidth) {
        out = ClipRect(
          child: Align(
            alignment: Alignment.centerLeft,
            widthFactor: t,
            child: out,
          ),
        );
      }
      return IgnorePointer(ignoring: !widget.visible, child: out);
    },
  );
}

/// True top-anchored layout-animating accordion using crisp bounded curves
/// (zero exponential tail stutter, interruptible at any frame).
class FlintAccordion extends StatefulWidget {
  const FlintAccordion({
    super.key,
    required this.expanded,
    required this.child,
    this.onTick,
  });

  final bool expanded;
  final Widget child;
  final VoidCallback? onTick;

  @override
  State<FlintAccordion> createState() => _FlintAccordionState();
}

/// Clamps an unbounded spring controller to [0.0, 1.0] for compositor-only
/// [FadeTransition] layers without risking debug assertions on high-velocity
/// mid-flight interruptions.
class ClampedAnimation extends Animation<double>
    with AnimationWithParentMixin<double> {
  ClampedAnimation(this.parent);

  @override
  final Animation<double> parent;

  @override
  double get value => parent.value.clamp(0.0, 1.0);
}

class FlintPulseDot extends StatefulWidget {
  const FlintPulseDot({super.key, required this.color});
  final Color color;

  @override
  State<FlintPulseDot> createState() => _FlintPulseDotState();
}

class _FlintPulseDotState extends State<FlintPulseDot>
    with SingleTickerProviderStateMixin {
  late final _ctrl = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 1100),
  );

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (MediaQuery.disableAnimationsOf(context)) {
      _ctrl.stop();
      _ctrl.value = 1;
    } else if (!_ctrl.isAnimating) {
      _ctrl.repeat(reverse: true);
    }
  }

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => FadeTransition(
    opacity: Tween<double>(
      begin: 0.4,
      end: 1,
    ).chain(CurveTween(curve: Curves.easeInOut)).animate(_ctrl),
    child: Container(
      width: 7,
      height: 7,
      decoration: BoxDecoration(color: widget.color, shape: BoxShape.circle),
    ),
  );
}

/// Crisp monochrome rotating progress spinner for active steps and tasks.
class FlintSpinner extends StatefulWidget {
  const FlintSpinner({
    super.key,
    this.size = 14,
    this.strokeWidth = 1.6,
    this.color,
    this.dashed = false,
  });

  final double size;
  final double strokeWidth;
  final Color? color;
  final bool dashed;

  @override
  State<FlintSpinner> createState() => _FlintSpinnerState();
}

class _FlintSpinnerState extends State<FlintSpinner>
    with SingleTickerProviderStateMixin {
  late final AnimationController _ctrl = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 1100),
  );

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (MediaQuery.disableAnimationsOf(context)) {
      _ctrl.stop();
    } else if (!_ctrl.isAnimating) {
      _ctrl.repeat();
    }
  }

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final fg = widget.color ?? p.fg;
    final track = p.divider;
    return RotationTransition(
      turns: _ctrl,
      child: CustomPaint(
        size: Size.square(widget.size),
        painter: _SpinnerPainter(
          fg: fg,
          track: track,
          strokeWidth: widget.strokeWidth,
          dashed: widget.dashed,
        ),
      ),
    );
  }
}

class _SpinnerPainter extends CustomPainter {
  const _SpinnerPainter({
    required this.fg,
    required this.track,
    required this.strokeWidth,
    required this.dashed,
  });

  final Color fg;
  final Color track;
  final double strokeWidth;
  final bool dashed;

  @override
  void paint(Canvas canvas, Size size) {
    final center = Offset(size.width / 2, size.height / 2);
    final radius = (size.shortestSide - strokeWidth) / 2;
    final rect = Rect.fromCircle(center: center, radius: radius);
    if (dashed) {
      const segments = 12;
      final paint = Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = strokeWidth
        ..strokeCap = StrokeCap.round
        ..isAntiAlias = true;
      for (var i = 0; i < segments; i++) {
        final alpha = (i + 1) / segments;
        paint.color = fg.withValues(alpha: 0.16 + 0.84 * alpha);
        final start = (i * 2 * math.pi) / segments;
        canvas.drawArc(rect, start, (math.pi / segments) * 1.15, false, paint);
      }
      return;
    }
    canvas.drawCircle(
      center,
      radius,
      Paint()
        ..color = track
        ..style = PaintingStyle.stroke
        ..strokeWidth = strokeWidth
        ..isAntiAlias = true,
    );
    canvas.drawArc(
      rect,
      -math.pi / 2,
      math.pi * 0.85,
      false,
      Paint()
        ..color = fg
        ..style = PaintingStyle.stroke
        ..strokeWidth = strokeWidth
        ..strokeCap = StrokeCap.round
        ..isAntiAlias = true,
    );
  }

  @override
  bool shouldRepaint(_SpinnerPainter old) =>
      old.fg != fg ||
      old.track != track ||
      old.strokeWidth != strokeWidth ||
      old.dashed != dashed;
}

class _FlintAccordionState extends State<FlintAccordion>
    with SingleTickerProviderStateMixin {
  late final AnimationController _ctrl =
      AnimationController(
        vsync: this,
        value: widget.expanded ? 1.0 : 0.0,
        duration: FlintMotion.accordionOpen,
        reverseDuration: FlintMotion.accordionClose,
      )..addListener(() {
        widget.onTick?.call();
      });

  @override
  void didUpdateWidget(FlintAccordion oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.expanded == widget.expanded) return;
    final target = widget.expanded ? 1.0 : 0.0;
    if (MediaQuery.disableAnimationsOf(context)) {
      _ctrl.value = target;
    } else {
      _ctrl.animateTo(
        target,
        duration: widget.expanded
            ? FlintMotion.accordionOpen
            : FlintMotion.accordionClose,
        curve: widget.expanded ? FlintMotion.easeOut : FlintMotion.easeExit,
      );
    }
  }

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => AnimatedBuilder(
    animation: _ctrl,
    child: FadeTransition(
      opacity: _ctrl,
      child: RepaintBoundary(child: widget.child),
    ),
    builder: (context, child) {
      final t = _ctrl.value;
      if (!widget.expanded && t <= 0.001) {
        return const SizedBox.shrink();
      }
      return IgnorePointer(
        ignoring: !widget.expanded,
        child: ExcludeFocus(
          excluding: !widget.expanded,
          child: ClipRect(
            child: Align(
              alignment: Alignment.topLeft,
              heightFactor: t,
              child: SizedBox(width: double.infinity, child: child),
            ),
          ),
        ),
      );
    },
  );
}

/// Borderless horizontal or vertical segmented tabs with interruptible
/// spring-driven gliding pill.
class FlintPillTabs extends StatefulWidget {
  const FlintPillTabs({
    super.key,
    required this.labels,
    required this.index,
    required this.onChanged,
    this.vertical = false,
    this.outlined = false,
    this.icons,
    this.groupTitles = const {},
    this.itemHeight = 32,
    this.fontSize = 13,
  });

  final List<String> labels;
  final int index;
  final ValueChanged<int> onChanged;
  final bool vertical;
  final bool outlined;
  final List<FlintGlyph>? icons;
  final Map<int, String> groupTitles;
  final double itemHeight;
  final double fontSize;

  @override
  State<FlintPillTabs> createState() => _FlintPillTabsState();
}

class _FlintPillTabsState extends State<FlintPillTabs>
    with SingleTickerProviderStateMixin {
  static const _headingHeight = 30.0;
  static const _verticalGap = 4.0;
  static const _horizontalGap = FlintButtonSize.toolbarGap;
  double get _itemRadius =>
      widget.vertical ? 9 : (widget.outlined ? 7 : FlintButtonSize.radius);

  late final AnimationController _pos = AnimationController.unbounded(
    vsync: this,
    value: widget.index >= 0 ? _offsetFor(widget.index) : 0.0,
  );

  double _offsetFor(int i) {
    if (i < 0) return 0.0;
    if (!widget.vertical) return i.toDouble();
    final headers = widget.groupTitles.keys.where((k) => k <= i).length;
    return i * (widget.itemHeight + _verticalGap) + headers * _headingHeight;
  }

  @override
  void didUpdateWidget(FlintPillTabs oldWidget) {
    super.didUpdateWidget(oldWidget);
    final next = _offsetFor(widget.index);
    // Filtering or changing axes invalidates the old coordinate system.
    if (MediaQuery.disableAnimationsOf(context) ||
        widget.index < 0 ||
        oldWidget.index < 0 ||
        oldWidget.labels.length != widget.labels.length ||
        oldWidget.itemHeight != widget.itemHeight ||
        oldWidget.vertical != widget.vertical ||
        !mapEquals(oldWidget.groupTitles, widget.groupTitles)) {
      _pos.value = next;
    } else if (widget.index != oldWidget.index) {
      _pos.animateWith(
        SpringSimulation(
          FlintMotion.pillSpring,
          _pos.value,
          next,
          _pos.velocity,
          snapToEnd: true,
        ),
      );
    }
  }

  @override
  void dispose() {
    _pos.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final count = widget.labels.length;
    final controls = FlintControlTheme.maybeOf(context);
    final radius = controls?.radius ?? _itemRadius;
    if (count == 0) return const SizedBox.shrink();
    final totalHeight =
        (widget.vertical ? count : 1) * widget.itemHeight +
        (widget.vertical && count > 1 ? (count - 1) * _verticalGap : 0) +
        6 +
        (widget.vertical ? widget.groupTitles.length * _headingHeight : 0);
    // The outline uses one pixel of the existing three-pixel inset.
    final outerRadius = widget.outlined
        ? 10.0
        : (controls?.radius ?? FlintButtonSize.radius) + 3;

    return Container(
      height: totalHeight,
      padding: EdgeInsets.all(widget.outlined ? 2 : 3),
      decoration: BoxDecoration(
        color: widget.vertical ? null : p.surface,
        border: widget.outlined ? p.hairline : null,
        borderRadius: BorderRadius.circular(outerRadius),
      ),
      child: LayoutBuilder(
        builder: (context, bounds) {
          final hGapTotal = !widget.vertical && count > 1
              ? (count - 1) * _horizontalGap
              : 0.0;
          final itemW = widget.vertical
              ? bounds.maxWidth
              : (bounds.maxWidth - hGapTotal) / count;
          final hStep = itemW + _horizontalGap;
          double leftOf(int i) =>
              widget.vertical ? 0.0 : snapToPixel(context, i * hStep);
          double width(int i) {
            if (widget.vertical) return itemW;
            final start = leftOf(i);
            final end = i == count - 1
                ? bounds.maxWidth
                : leftOf(i + 1) - _horizontalGap;
            return math.max(0.0, end - start);
          }

          return Stack(
            children: [
              if (widget.index >= 0 && widget.index < count)
                Positioned(
                  top: 0,
                  left: 0,
                  width: width(widget.index),
                  height: widget.itemHeight,
                  child: AnimatedBuilder(
                    animation: _pos,
                    child: RepaintBoundary(
                      child: DecoratedBox(
                        decoration: BoxDecoration(
                          color: p.accentSurface,
                          borderRadius: BorderRadius.circular(radius),
                        ),
                        child: widget.vertical
                            ? Align(
                                alignment: Alignment.centerLeft,
                                child: Container(
                                  width: 3,
                                  height: 18,
                                  margin: const EdgeInsets.only(left: 5),
                                  decoration: BoxDecoration(
                                    color: p.accent,
                                    borderRadius: BorderRadius.circular(2),
                                  ),
                                ),
                              )
                            : null,
                      ),
                    ),
                    builder: (context, child) {
                      final offset = snapToPixel(
                        context,
                        widget.vertical ? _pos.value : _pos.value * hStep,
                      );
                      return Transform.translate(
                        offset: widget.vertical
                            ? Offset(0, offset)
                            : Offset(offset, 0),
                        child: child,
                      );
                    },
                  ),
                ),
              Flex(
                direction: widget.vertical ? Axis.vertical : Axis.horizontal,
                mainAxisSize: widget.vertical
                    ? MainAxisSize.min
                    : MainAxisSize.max,
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  for (var i = 0; i < count; i++) ...[
                    if (i > 0)
                      SizedBox(
                        width: widget.vertical ? 0 : _horizontalGap,
                        height: widget.vertical ? _verticalGap : 0,
                      ),
                    if (widget.groupTitles[i] case final title?
                        when widget.vertical)
                      Container(
                        height: _headingHeight,
                        alignment: Alignment.centerLeft,
                        padding: const EdgeInsets.only(left: 10, top: 6),
                        child: Text(
                          title,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: FlintText.style(
                            size: 11,
                            weight: FontWeight.w500,
                            color: p.muted,
                          ),
                        ),
                      ),
                    SizedBox(
                      width: width(i),
                      height: widget.itemHeight,
                      child: FlintFocusRing(
                        radius: controls?.radius ?? (widget.vertical ? 9 : 7),
                        child: ValueListenableBuilder(
                          valueListenable: FlintFocusRing._navigation,
                          builder: (_, keyboard, _) => _buildTabItem(
                            p,
                            i,
                            keyboard,
                            radius,
                            controls?.duration,
                          ),
                        ),
                      ),
                    ),
                  ],
                ],
              ),
            ],
          );
        },
      ),
    );
  }

  Widget _buildTabItem(
    FlintPalette p,
    int i,
    bool keyboard,
    double radius,
    Duration? duration,
  ) {
    final selected = i == widget.index;
    Color foreground(Set<WidgetState> states) {
      if (states.contains(WidgetState.pressed)) return p.fg;
      if (selected) return p.accent;
      return states.contains(WidgetState.hovered) ||
              (keyboard && states.contains(WidgetState.focused))
          ? p.fg
          : p.muted;
    }

    return Semantics(
      selected: selected,
      child: TextButton(
        onPressed: () => widget.onChanged(i),
        style: ButtonStyle(
          animationDuration: duration ?? FlintMotion.instant,
          minimumSize: const WidgetStatePropertyAll(Size.zero),
          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
          overlayColor: const WidgetStatePropertyAll(Colors.transparent),
          foregroundColor: WidgetStateProperty.resolveWith(foreground),
          iconColor: WidgetStateProperty.resolveWith(foreground),
          backgroundColor: WidgetStateProperty.resolveWith((states) {
            if (states.contains(WidgetState.pressed)) return p.pressed;
            if (!selected &&
                (states.contains(WidgetState.hovered) ||
                    (keyboard && states.contains(WidgetState.focused)))) {
              return p.hover;
            }
            // Keep the shared moving surface visible through the label.
            return Colors.transparent;
          }),
          shape: WidgetStatePropertyAll(
            RoundedRectangleBorder(borderRadius: BorderRadius.circular(radius)),
          ),
          side: const WidgetStatePropertyAll(BorderSide.none),
          alignment: widget.vertical ? Alignment.centerLeft : Alignment.center,
          padding: WidgetStatePropertyAll(
            widget.vertical
                ? const EdgeInsets.only(left: 16, right: 10)
                : EdgeInsets.zero,
          ),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          spacing: 8,
          children: [
            if (widget.icons != null) FlintIcon(widget.icons![i]),
            Flexible(
              child: Text(
                widget.labels[i],
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: FlintText.style(
                  size: widget.fontSize.roundToDouble(),
                  weight: selected ? FontWeight.w600 : FontWeight.w500,
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// The track responds immediately while the thumb can reverse mid-flight.
class FlintSwitch extends StatefulWidget {
  const FlintSwitch({super.key, required this.value, required this.onChanged});

  final bool value;
  final VoidCallback? onChanged;

  @override
  State<FlintSwitch> createState() => _FlintSwitchState();
}

class _FlintSwitchState extends State<FlintSwitch>
    with SingleTickerProviderStateMixin {
  late final AnimationController _ctrl = AnimationController.unbounded(
    vsync: this,
    value: widget.value ? 1.0 : 0.0,
  );

  @override
  void didUpdateWidget(FlintSwitch oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.value == widget.value) return;
    final target = widget.value ? 1.0 : 0.0;
    if (MediaQuery.disableAnimationsOf(context)) {
      _ctrl.value = target;
    } else if (FlintControlTheme.maybeOf(context) != null) {
      _ctrl.animateTo(
        target,
        duration: FlintMotion.close,
        curve: Curves.easeOut,
      );
    } else {
      _ctrl.animateWith(
        SpringSimulation(
          FlintMotion.switchSpring,
          _ctrl.value,
          target,
          _ctrl.velocity,
          snapToEnd: true,
        ),
      );
    }
  }

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final thumb = widget.onChanged == null
        ? p.muted
        : widget.value
        ? p.onAccent
        : p.bg;
    final toggle = Semantics(
      toggled: widget.value,
      child: SizedBox(
        width: 44,
        height: 28,
        child: TextButton(
          onPressed: widget.onChanged,
          style: ButtonStyle(
            animationDuration:
                FlintControlTheme.maybeOf(context)?.duration ??
                FlintMotion.resolve(context, FlintMotion.hover),
            minimumSize: const WidgetStatePropertyAll(Size.zero),
            tapTargetSize: MaterialTapTargetSize.shrinkWrap,
            alignment: Alignment.centerLeft,
            padding: const WidgetStatePropertyAll(EdgeInsets.all(4)),
            visualDensity: VisualDensity.standard,
            shape: const WidgetStatePropertyAll(StadiumBorder()),
            overlayColor: const WidgetStatePropertyAll(Colors.transparent),
            side: const WidgetStatePropertyAll(BorderSide.none),
            backgroundColor: WidgetStateProperty.resolveWith((states) {
              if (states.contains(WidgetState.disabled)) {
                return widget.value ? p.active : p.elevated;
              }
              final pressed = states.contains(WidgetState.pressed);
              final hovered = states.contains(WidgetState.hovered);
              if (!widget.value) {
                if (pressed) return p.fg;
                return hovered ? Color.lerp(p.muted, p.fg, 0.35)! : p.muted;
              }
              if (pressed) return p.accentPressed;
              return hovered ? p.accentHover : p.accent;
            }),
          ),
          child: AnimatedBuilder(
            animation: _ctrl,
            builder: (context, child) => Transform.translate(
              offset: Offset(
                snapToPixel(context, 16 * _ctrl.value.clamp(0.0, 1.0)),
                0,
              ),
              child: child,
            ),
            child: SizedBox.square(
              dimension: 20,
              child: DecoratedBox(
                decoration: BoxDecoration(color: thumb, shape: BoxShape.circle),
              ),
            ),
          ),
        ),
      ),
    );
    return FlintFocusRing(
      radius: 14,
      inverse: true,
      child: ClipRRect(borderRadius: BorderRadius.circular(14), child: toggle),
    );
  }
}

/// Paint the edge on top of the same clip in every state. This keeps
/// text baselines and hit targets stationary as focus moves between fields.
class FlintFieldFrame extends StatefulWidget {
  const FlintFieldFrame({
    super.key,
    required this.child,
    this.focused = false,
    this.enabled = true,
    this.radius = 12,
    this.color,
    this.outlined = false,
    this.keyboardFocused = false,
  });
  final Widget child;
  final bool focused;
  final bool enabled;
  final double radius;
  final Color? color;
  final bool outlined;
  final bool keyboardFocused;

  @override
  State<FlintFieldFrame> createState() => _FlintFieldFrameState();
}

class _FlintFieldFrameState extends State<FlintFieldFrame> {
  bool _hover = false;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final controls = FlintControlTheme.maybeOf(context);
    final radius = BorderRadius.circular(controls?.radius ?? widget.radius);
    final edge = !widget.enabled
        ? null
        : widget.keyboardFocused
        ? p.fg
        : widget.focused
        ? p.divider.withValues(alpha: controls == null ? .36 : .66)
        : _hover
        ? p.divider.withValues(alpha: .18)
        : null;
    return MouseRegion(
      onEnter: (_) => setState(() => _hover = true),
      onExit: (_) => setState(() => _hover = false),
      child: ClipRRect(
        borderRadius: radius,
        child: AnimatedContainer(
          duration: FlintMotion.resolve(context, FlintMotion.hover),
          curve: FlintMotion.easeOut,
          decoration: BoxDecoration(color: widget.color, borderRadius: radius),
          foregroundDecoration: BoxDecoration(
            borderRadius: radius,
            border: edge != null
                ? Border.all(color: edge)
                : widget.outlined || controls != null
                ? p.hairline
                : null,
          ),
          child: widget.child,
        ),
      ),
    );
  }
}

/// A stable field inset with a focus ring painted outside the text layout.
class FlintField extends StatelessWidget {
  static const minWidth = 96.0;

  const FlintField({
    super.key,
    required this.controller,
    required this.focusNode,
    this.hint,
    this.prefix,
    this.clearable = false,
    this.obscure = false,
    this.enabled = true,
    this.maxLines = 1,
    this.minLines,
    this.fontSize = 14,
    this.toolbar = false,
    this.radius = 12,
    this.onRail = false,
    this.outlined = false,
    this.padding,
  });

  final TextEditingController controller;
  final FocusNode focusNode;
  final String? hint;
  final FlintGlyph? prefix;
  final bool clearable;
  final bool obscure;
  final bool enabled;
  final int maxLines;
  final int? minLines;
  final double fontSize;
  final bool toolbar;
  final double radius;
  final bool onRail;
  final bool outlined;
  final EdgeInsetsGeometry? padding;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final height = toolbar
        ? FlintButtonSize.toolbar.height
        : FlintButtonSize.standard.height;
    final single = maxLines == 1;
    return ListenableBuilder(
      listenable: Listenable.merge([
        focusNode,
        if (clearable) controller,
        FlintFocusRing._navigation,
      ]),
      builder: (context, _) {
        final focused = enabled && focusNode.hasFocus;
        // Use the same line metrics for shortcuts, CJK fallback and hints.
        final style = FlintText.style(
          size: fontSize,
          height: single ? 1.25 : null,
          color: enabled ? p.fg : p.muted,
        );
        final hintStyle = style.copyWith(color: p.muted);
        final editor = TextField(
          controller: controller,
          focusNode: focusNode,
          enabled: enabled,
          selectionControls: desktopTextSelectionHandleControls,
          obscureText: obscure,
          minLines: minLines,
          maxLines: maxLines,
          style: style,
          decoration: single
              ? InputDecoration.collapsed(hintText: hint, hintStyle: hintStyle)
              : InputDecoration(
                  isDense: true,
                  border: InputBorder.none,
                  hintText: hint,
                  hintStyle: hintStyle,
                  contentPadding: const EdgeInsets.symmetric(vertical: 9),
                ),
        );

        // Keep the editor at its natural line height. A tight InputDecorator
        // aligns dense text to the top even with textAlignVertical.center.
        final frame = FlintFieldFrame(
          focused: focused,
          keyboardFocused: focused && FlintFocusRing._navigation.value,
          enabled: enabled,
          outlined: outlined,
          radius: radius,
          color: focused ? p.elevated : (onRail ? p.bg : p.surface),
          child: TextFieldTapRegion(
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: enabled ? focusNode.requestFocus : null,
              child: Padding(
                padding: padding ?? const EdgeInsets.symmetric(horizontal: 12),
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.center,
                  children: [
                    if (prefix != null) ...[
                      FlintIcon(
                        prefix!,
                        size: 14,
                        color: focused ? p.accent : p.muted,
                      ),
                      const SizedBox(width: 6),
                    ],
                    Expanded(child: editor),
                    if (clearable && enabled && controller.text.isNotEmpty)
                      FlintButton(
                        tooltip: '清空搜索',
                        icon: FlintGlyph.close,
                        size: FlintButtonSize.compact,
                        onPressed: () {
                          controller.clear();
                          focusNode.requestFocus();
                        },
                      ),
                  ],
                ),
              ),
            ),
          ),
        );
        return single
            ? SizedBox(height: height, child: frame)
            : ConstrainedBox(
                constraints: BoxConstraints(
                  minWidth: minWidth,
                  minHeight: height,
                ),
                child: frame,
              );
      },
    );
  }
}

/// The composer owns focus after its transient menus close. Standalone
/// pickers (e.g. in settings) keep normal keyboard traversal on the trigger.
class FlintMenuFocus extends InheritedWidget {
  const FlintMenuFocus({
    super.key,
    required this.resolve,
    required this.activeMenus,
    required super.child,
  });

  final Set<Object> activeMenus;

  // Focus can still be on the old control during the first frame, or
  // already back on the editor while a popup is fading out.
  static bool blocksKey(BuildContext context, KeyEvent event) {
    final key = event.logicalKey;
    if (key != LogicalKeyboardKey.enter &&
        key != LogicalKeyboardKey.numpadEnter &&
        key != LogicalKeyboardKey.escape) {
      return false;
    }
    return of(context)?.activeMenus.isNotEmpty == true;
  }

  // Inline editing can start or end without rebuilding the workbench.
  final FocusNode? Function() resolve;

  static FlintMenuFocus? of(BuildContext context) =>
      context.getInheritedWidgetOfExactType<FlintMenuFocus>();

  static void restore(BuildContext context, FocusNode trigger, bool keyboard) {
    if (of(context)?.resolve() case final target?) {
      target.requestFocus();
    } else if (keyboard) {
      trigger.requestFocus();
    } else {
      trigger.unfocus();
    }
  }

  @override
  bool updateShouldNotify(FlintMenuFocus oldWidget) =>
      oldWidget.resolve != resolve || oldWidget.activeMenus != activeMenus;
}

/// Track the entire visible lifetime, including both animation edges.
class FlintMenuPortal {
  final controller = OverlayPortalController();
  Set<Object>? _activeMenus;

  bool get isShowing => controller.isShowing;

  void show(BuildContext context) {
    _activeMenus = FlintMenuFocus.of(context)?.activeMenus;
    _activeMenus?.add(this);
    controller.show();
  }

  void hide() {
    controller.hide();
    dispose();
  }

  void dispose() {
    _activeMenus?.remove(this);
    _activeMenus = null;
  }
}

/// Content-fitted, trigger-anchored popover menu with animated
/// stroke-drawing checkmark and zero sticky mouse focus.
class FlintPopoverMenu extends StatefulWidget {
  const FlintPopoverMenu({
    super.key,
    required this.label,
    required this.options,
    required this.onSelected,
    this.index = -1,
    this.icon,
    this.above = false,
    this.footer,
    this.sectionLabels = const {},
    this.subtitles = const {},
    this.disabledTooltip,
    this.showLockBadge = false,
    this.compact = false,
    this.outlined = false,
    this.expand = false,
    this.maxHeight = 288,
  });

  final String label;
  final List<String> options;
  final int index;
  final ValueChanged<int>? onSelected;
  final FlintGlyph? icon;
  final bool above;
  final ({String label, FlintGlyph icon, VoidCallback action})? footer;

  /// Decorations belong to their option and never consume a keyboard index.
  final Map<int, String> sectionLabels;
  final Map<int, String> subtitles;
  final String? disabledTooltip;
  final bool showLockBadge;
  final bool compact;
  final bool outlined;
  final bool expand;
  final double maxHeight;

  @override
  State<FlintPopoverMenu> createState() => _FlintPopoverMenuState();
}

class _FlintPopoverMenuState extends State<FlintPopoverMenu>
    with SingleTickerProviderStateMixin {
  static const _rowHeight = 38.0;
  static const _inset = 6.0;

  final _overlay = FlintMenuPortal();
  final _trigger = FocusNode();
  final _menu = FocusScopeNode();
  late final AnimationController _motion =
      AnimationController.unbounded(vsync: this, value: 0.0)
        ..addStatusListener((_) {
          if (!_open && !_motion.isAnimating && _motion.value <= 0.002) {
            _motion.value = 0.0;
            _overlay.hide();
          }
        });
  late final Animation<double> _opacity = ClampedAnimation(_motion);

  bool _open = false;
  int _highlighted = -1;
  int? _pendingIndex;
  Offset? _lockedOrigin;
  Size? _lockedTriggerSize;
  double? _cachedWidest;
  int _cachedWidthKey = 0;

  int get _entryCount =>
      widget.options.length + (widget.footer == null ? 0 : 1);

  @override
  void didUpdateWidget(FlintPopoverMenu oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (_open && (widget.onSelected == null || widget.options.isEmpty)) {
      _open = false;
      _menu.unfocus();
      _launchMotion(false);
    }
  }

  void _launchMotion(bool show) {
    final target = show ? 1.0 : 0.0;
    _motion.animateTo(
      target,
      duration: show ? FlintMotion.menuOpen : FlintMotion.menuClose,
      curve: show ? FlintMotion.easeOut : FlintMotion.easeExit,
    );
  }

  @override
  void dispose() {
    _overlay.dispose();
    _trigger.dispose();
    _menu.dispose();
    _motion.dispose();
    super.dispose();
  }

  void _toggle(bool show, {bool restoreFocus = false}) {
    if (_open == show) return;
    final coldOpen = show && !_overlay.isShowing;
    setState(() {
      _open = show;
      if (show) {
        _highlighted = -1;
        _pendingIndex = null;
        _lockedOrigin = null;
        _lockedTriggerSize = null;
      }
    });
    if (show) {
      if (!_overlay.isShowing) _overlay.show(context);
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && _open) _menu.requestFocus();
      });
    } else {
      _menu.unfocus();
      FlintMenuFocus.restore(context, _trigger, restoreFocus);
    }
    final target = show ? 1.0 : 0.0;
    if (MediaQuery.disableAnimationsOf(context)) {
      _motion.value = target;
      if (!show) _overlay.hide();
    } else if (coldOpen) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && _open) _launchMotion(true);
      });
    } else {
      _launchMotion(show);
    }
  }

  void _choose(int i, {bool restoreFocus = false}) {
    if (!_open || i < 0 || i >= _entryCount) return;
    if (i < widget.options.length) {
      setState(() => _pendingIndex = i);
    }
    _toggle(false, restoreFocus: restoreFocus);
    if (i == widget.options.length) {
      widget.footer?.action();
    } else {
      widget.onSelected?.call(i);
    }
  }

  KeyEventResult _onKey(FocusNode _, KeyEvent event) {
    if (!_open || event is KeyUpEvent) return KeyEventResult.ignored;
    final key = event.logicalKey;
    if (key == LogicalKeyboardKey.escape) {
      _toggle(false, restoreFocus: true);
    } else if (key == LogicalKeyboardKey.enter ||
        key == LogicalKeyboardKey.numpadEnter) {
      final target = _highlighted >= 0 ? _highlighted : widget.index;
      if (target >= 0) _choose(target, restoreFocus: true);
    } else if (key == LogicalKeyboardKey.arrowUp ||
        key == LogicalKeyboardKey.arrowDown) {
      final delta = key == LogicalKeyboardKey.arrowUp ? -1 : 1;
      final base = _highlighted >= 0
          ? _highlighted
          : (widget.index >= 0 ? widget.index : (delta > 0 ? -1 : _entryCount));
      setState(() => _highlighted = (base + delta).clamp(0, _entryCount - 1));
    } else {
      return KeyEventResult.ignored;
    }
    return KeyEventResult.handled;
  }

  Widget _popupSurface(FlintPalette p, {required Widget child}) {
    final radius = BorderRadius.circular(
      widget.outlined
          ? 10
          : (FlintControlTheme.maybeOf(context)?.radius ??
                    FlintButtonSize.radius) +
                _inset,
    );
    final surface = DecoratedBox(
      decoration: BoxDecoration(
        color: p.popover,
        border: p.hairline,
        borderRadius: radius,
      ),
      child: child,
    );
    return widget.outlined
        ? ClipRRect(borderRadius: radius, child: surface)
        : surface;
  }

  Widget _popup(BuildContext context, OverlayChildLayoutInfo info) {
    final p = FlintPalette.of(context);
    final size = info.overlaySize;
    // Keep the anchor stable if the trigger label changes during selection.
    final origin = _lockedOrigin ??= MatrixUtils.transformPoint(
      info.childPaintTransform,
      Offset.zero,
    );
    final triggerSize = _lockedTriggerSize ??= info.childSize;
    final bottom = origin.dy + triggerSize.height;
    final footer = widget.footer;
    final footerH = footer == null ? 0.0 : _rowHeight + 6;
    const sectionHeight = 28.0;
    const subtitleHeight = 20.0;
    final contentH =
        widget.options.length * _rowHeight +
        widget.sectionLabels.length * sectionHeight +
        widget.subtitles.length * subtitleHeight;
    final desiredH = math.min(
      widget.maxHeight,
      contentH + _inset * 2 + footerH,
    );
    final aboveRoom = origin.dy - 14.0;
    final belowRoom = size.height - bottom - 14.0;
    final showAbove = widget.above
        ? aboveRoom >= desiredH || aboveRoom >= belowRoom
        : belowRoom < desiredH && aboveRoom > belowRoom;
    final height = math
        .min(
          desiredH,
          math.max(_rowHeight + _inset * 2, showAbove ? aboveRoom : belowRoom),
        )
        .ceilToDouble();

    final scaler = MediaQuery.textScalerOf(context);
    final widthKey = Object.hashAll([
      ...widget.options,
      ...widget.sectionLabels.values,
      ...widget.subtitles.values,
      widget.footer?.label,
      scaler.scale(14),
    ]);
    if (_cachedWidest == null || _cachedWidthKey != widthKey) {
      final style = FlintText.style(size: 14, weight: FontWeight.w500);
      double measure(String text, {bool hasIcon = false}) {
        final tp = TextPainter(
          text: TextSpan(text: text, style: style),
          maxLines: 1,
          textDirection: Directionality.of(context),
          textScaler: scaler,
        )..layout();
        final w = tp.width + 26 + 28 + (hasIcon ? 24 : 0) + _inset * 2;
        tp.dispose();
        return w;
      }

      var widest = widget.sectionLabels.isEmpty ? 108.0 : 272.0;
      for (final opt in [
        ...widget.options,
        ...widget.sectionLabels.values,
        ...widget.subtitles.values,
      ]) {
        widest = math.max(widest, measure(opt));
      }
      if (footer != null) {
        widest = math.max(widest, measure(footer.label, hasIcon: true));
      }
      _cachedWidest = widest;
      _cachedWidthKey = widthKey;
    }
    final widest = _cachedWidest!;
    final width = math
        .min(
          math.max(triggerSize.width, widest.clamp(108.0, 360.0)),
          math.max(0.0, size.width - 16),
        )
        .ceilToDouble();
    final left = origin.dx.clamp(8.0, math.max(8.0, size.width - width - 8));
    final top = showAbove ? origin.dy - height - 6 : bottom + 6;
    final checkedIdx = _pendingIndex ?? widget.index;
    final showFooter = footer != null && height >= footerH + _rowHeight;

    return Stack(
      children: [
        Positioned(
          left: snapToPixel(context, left.toDouble()),
          top: snapToPixel(context, top),
          width: width,
          height: height,
          child: IgnorePointer(
            ignoring: !_open,
            child: TapRegion(
              groupId: _overlay,
              child: AnimatedBuilder(
                animation: _motion,
                builder: (context, child) {
                  final t = _motion.value.clamp(0.0, 1.0);
                  // Pure pixel-snapped glide (no fractional Transform.scale on
                  // 96 DPI Skia text) eliminates end-of-open snap/jitter.
                  final dy = snapToPixel(
                    context,
                    (showAbove ? 6.0 : -6.0) * (1.0 - t),
                  );
                  return Transform.translate(
                    offset: Offset(0, dy),
                    child: child,
                  );
                },
                child: FadeTransition(
                  opacity: _opacity,
                  child: RepaintBoundary(
                    child: _popupSurface(
                      p,
                      child: Padding(
                        padding: const EdgeInsets.all(_inset),
                        child: MouseRegion(
                          onExit: (_) {
                            if (_open && _highlighted != -1) {
                              setState(() => _highlighted = -1);
                            }
                          },
                          child: FocusScope(
                            node: _menu,
                            onKeyEvent: _onKey,
                            child: Column(
                              children: [
                                Expanded(
                                  child: ListView.builder(
                                    padding: EdgeInsets.zero,
                                    primary: false,
                                    itemExtentBuilder: (i, _) =>
                                        _rowHeight +
                                        (widget.sectionLabels.containsKey(i)
                                            ? sectionHeight
                                            : 0) +
                                        (widget.subtitles.containsKey(i)
                                            ? subtitleHeight
                                            : 0),
                                    itemCount: showFooter
                                        ? widget.options.length
                                        : _entryCount,
                                    itemBuilder: (context, i) {
                                      final isFooter =
                                          i == widget.options.length;
                                      final row = _MenuRow(
                                        outlined: widget.outlined,
                                        subtitle: widget.subtitles[i],
                                        label: isFooter
                                            ? footer!.label
                                            : widget.options[i],
                                        icon: isFooter ? footer!.icon : null,
                                        checked: !isFooter && i == checkedIdx,
                                        highlighted: i == _highlighted,
                                        onHover: () {
                                          if (_open && _highlighted != i) {
                                            setState(() => _highlighted = i);
                                          }
                                        },
                                        onTap: () => _choose(i),
                                      );
                                      final heading = widget.sectionLabels[i];
                                      if (heading == null) return row;
                                      return Column(
                                        crossAxisAlignment:
                                            CrossAxisAlignment.stretch,
                                        children: [
                                          Container(
                                            height: sectionHeight,
                                            alignment: Alignment.centerLeft,
                                            padding: const EdgeInsets.symmetric(
                                              horizontal: 10,
                                            ),
                                            child: Text(
                                              heading,
                                              style: FlintText.style(
                                                size: 12,
                                                color: p.muted,
                                                weight: FontWeight.w600,
                                              ),
                                            ),
                                          ),
                                          Expanded(child: row),
                                        ],
                                      );
                                    },
                                  ),
                                ),
                                if (showFooter) ...[
                                  Container(
                                    height: 1,
                                    margin: const EdgeInsets.symmetric(
                                      horizontal: 6,
                                      vertical: 2,
                                    ),
                                    color: p.divider,
                                  ),
                                  SizedBox(
                                    height: _rowHeight,
                                    child: _MenuRow(
                                      outlined: widget.outlined,
                                      label: footer.label,
                                      icon: footer.icon,
                                      checked: false,
                                      highlighted:
                                          _highlighted == widget.options.length,
                                      onHover: () {
                                        if (_open &&
                                            _highlighted !=
                                                widget.options.length) {
                                          setState(
                                            () => _highlighted =
                                                widget.options.length,
                                          );
                                        }
                                      },
                                      onTap: () =>
                                          _choose(widget.options.length),
                                    ),
                                  ),
                                ],
                              ],
                            ),
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) => TapRegion(
    groupId: _overlay,
    onTapOutside: _open ? (_) => _toggle(false, restoreFocus: false) : null,
    child: OverlayPortal.overlayChildLayoutBuilder(
      controller: _overlay.controller,
      overlayChildBuilder: _popup,
      child: FlintButton(
        focusNode: _trigger,
        outlined: widget.outlined,
        label: widget.label,
        disabledTooltip: widget.disabledTooltip,
        showLockBadge: widget.showLockBadge,
        icon: widget.icon,
        trailingIcon: widget.above
            ? FlintGlyph.chevronsUpDown
            : FlintGlyph.chevronDown,
        selected: _open,
        tonal: !widget.compact && !widget.above,
        size: widget.compact
            ? FlintButtonSize.toolbar
            : FlintButtonSize.standard,
        tooltip: _open ? '' : widget.label,
        expand: widget.expand,
        alignment: widget.expand ? Alignment.centerLeft : Alignment.center,
        onPressed: widget.options.isEmpty || widget.onSelected == null
            ? null
            : () => _toggle(!_open, restoreFocus: false),
      ),
    ),
  );
}

class _MenuRow extends StatefulWidget {
  const _MenuRow({
    required this.label,
    required this.outlined,
    this.subtitle,
    required this.checked,
    required this.highlighted,
    required this.onHover,
    required this.onTap,
    this.icon,
  });

  final String label;
  final bool outlined;
  final String? subtitle;
  final FlintGlyph? icon;
  final bool checked;
  final bool highlighted;
  final VoidCallback onHover;
  final VoidCallback onTap;

  @override
  State<_MenuRow> createState() => _MenuRowState();
}

class _MenuRowState extends State<_MenuRow>
    with SingleTickerProviderStateMixin {
  bool _pressed = false;
  late final _check = AnimationController(
    vsync: this,
    value: 0.0,
    duration: FlintMotion.checkDraw,
    reverseDuration: const Duration(milliseconds: 110),
  );

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _syncCheck();
  }

  @override
  void didUpdateWidget(_MenuRow oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.checked != widget.checked) _syncCheck();
  }

  void _syncCheck() {
    if (MediaQuery.disableAnimationsOf(context)) {
      _check.value = widget.checked ? 1.0 : 0.0;
    } else if (widget.checked && !_check.isCompleted) {
      _check.forward();
    } else if (!widget.checked && !_check.isDismissed) {
      _check.reverse();
    }
  }

  @override
  void dispose() {
    _check.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final controls = FlintControlTheme.maybeOf(context);
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      onHover: (_) => widget.onHover(),
      onExit: (_) {
        if (_pressed) setState(() => _pressed = false);
      },
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTapDown: (_) => setState(() => _pressed = true),
        onTapUp: (_) => setState(() => _pressed = false),
        onTapCancel: () => setState(() => _pressed = false),
        onTap: widget.onTap,
        child: AnimatedContainer(
          duration: controls?.duration ?? Duration.zero,
          margin: const EdgeInsets.symmetric(vertical: 2),
          padding: const EdgeInsets.symmetric(horizontal: 10),
          clipBehavior: widget.outlined ? Clip.antiAlias : Clip.none,
          foregroundDecoration:
              widget.outlined && (widget.highlighted || widget.checked)
              ? BoxDecoration(
                  borderRadius: BorderRadius.circular(8),
                  border: p.hairline,
                )
              : null,
          decoration: BoxDecoration(
            // Strictly single highlight pill: only the hovered/focused row
            // paints a fill, while the checked item stays stable with w600 + ✓.
            color: _pressed
                ? p.popoverActive
                : widget.highlighted
                ? p.popoverHover
                : controls == null
                ? null
                : Colors.transparent,
            borderRadius: BorderRadius.circular(controls?.radius ?? 8),
          ),
          child: Row(
            spacing: 8,
            children: [
              if (widget.icon case final g?)
                FlintIcon(g, size: 14, color: p.muted),
              Expanded(
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      widget.label,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: FlintText.style(
                        size: 14,
                        weight: widget.checked
                            ? FontWeight.w600
                            : FontWeight.w500,
                        color: widget.checked ? p.accent : p.fg,
                      ),
                    ),
                    if (widget.subtitle case final detail?)
                      Tooltip(
                        message: detail,
                        child: Text(
                          detail,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: FlintText.style(size: 12, color: p.muted),
                        ),
                      ),
                  ],
                ),
              ),
              SizedBox(
                width: 18,
                height: 16,
                child: AnimatedBuilder(
                  animation: _check,
                  builder: (context, _) {
                    final prog = const Interval(
                      0.1,
                      1.0,
                      curve: FlintMotion.easeOut,
                    ).transform(_check.value);
                    return Center(
                      child: FlintIcon(
                        FlintGlyph.check,
                        size: 14,
                        color: p.accent,
                        progress: prog,
                      ),
                    );
                  },
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Concrete reasoning effort picker — never displays an ambiguous "默认" option.
class EffortPicker extends StatelessWidget {
  const EffortPicker({
    super.key,
    required this.model,
    required this.onChanged,
    this.disabledTooltip,
    this.above = false,
  });

  final ModelRef model;
  final ValueChanged<ModelRef>? onChanged;
  final String? disabledTooltip;
  final bool above;

  static const _labels = ['关闭', '低', '中', '高', '极高'];

  @override
  Widget build(BuildContext context) {
    final effort = model.reasoningEffort ?? ReasoningEffort.medium;
    return FlintPopoverMenu(
      label: _labels[effort.index],
      options: _labels,
      disabledTooltip: disabledTooltip,
      index: effort.index,
      above: above,
      compact: above,
      onSelected: onChanged == null
          ? null
          : (i) => onChanged!(model.withEffort(ReasoningEffort.values[i])),
    );
  }
}

/// Centered desktop confirmation modal (Esc cancels,
/// pixel-snapped fade/glide with zero fractional scaling jitter).
Future<bool> showFlintConfirmDialog({
  required BuildContext context,
  required String title,
  required String message,
  required String confirmLabel,
  String cancelLabel = '取消',
  bool danger = true,
}) async {
  final dark = Theme.of(context).brightness == Brightness.dark;
  final result = await showGeneralDialog<bool>(
    context: context,
    barrierDismissible: true,
    barrierLabel: cancelLabel,
    barrierColor: Colors.black.withValues(alpha: dark ? 0.52 : 0.26),
    transitionDuration: MediaQuery.disableAnimationsOf(context)
        ? Duration.zero
        : const Duration(milliseconds: 150),
    pageBuilder: (dialogContext, _, _) {
      final p = FlintPalette.of(dialogContext);
      return Center(
        child: Focus(
          autofocus: true,
          onKeyEvent: (_, event) {
            if (event is KeyDownEvent &&
                event.logicalKey == LogicalKeyboardKey.escape) {
              Navigator.of(dialogContext).pop(false);
              return KeyEventResult.handled;
            }
            return KeyEventResult.ignored;
          },
          child: Material(
            color: p.popover,
            shape: p.popoverShape(16),
            clipBehavior: Clip.antiAlias,
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 380, minWidth: 320),
              child: Padding(
                padding: const EdgeInsets.fromLTRB(22, 20, 22, 18),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Text(
                      title,
                      style: FlintText.style(
                        size: 16,
                        weight: FontWeight.w600,
                        color: p.fg,
                      ),
                    ),
                    const SizedBox(height: 8),
                    Flexible(
                      child: SingleChildScrollView(
                        child: Text(
                          message,
                          style: FlintText.style(
                            size: 13.5,
                            height: 1.55,
                            color: p.muted,
                          ),
                        ),
                      ),
                    ),
                    const SizedBox(height: 20),
                    Wrap(
                      alignment: WrapAlignment.end,
                      runSpacing: FlintButtonSize.actionGap,
                      spacing: 8,
                      children: [
                        FlintButton(
                          label: cancelLabel,
                          tonal: true,
                          onPressed: () =>
                              Navigator.of(dialogContext).pop(false),
                        ),
                        FlintButton(
                          label: confirmLabel,
                          danger: danger,
                          primary: !danger,
                          onPressed: () =>
                              Navigator.of(dialogContext).pop(true),
                        ),
                      ],
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      );
    },
    transitionBuilder: (ctx, animation, _, child) {
      if (MediaQuery.disableAnimationsOf(ctx)) return child;
      final t = FlintMotion.easeOut.transform(animation.value);
      final dy = snapToPixel(ctx, 6.0 * (1.0 - t));
      return FadeTransition(
        opacity: animation,
        child: Transform.translate(offset: Offset(0, dy), child: child),
      );
    },
  );
  return result == true;
}

/// A bounded, keyboard-dismissible desktop panel. The body owns its scroll view.
Future<T?> showFlintPanel<T>(
  BuildContext context, {
  required String title,
  required Widget body,
  SingleActivator? toggle,
}) => showGeneralDialog<T>(
  context: context,
  barrierLabel: '关闭$title',
  barrierDismissible: true,
  barrierColor: Colors.black.withValues(alpha: 0.32),
  transitionDuration: FlintMotion.resolve(context, FlintMotion.fast),
  pageBuilder: (context, _, _) {
    final p = FlintPalette.of(context);
    void close() => Navigator.of(context).pop();
    return Focus(
      autofocus: true,
      onKeyEvent: (_, event) {
        if (event is! KeyDownEvent || event.synthesized) {
          return KeyEventResult.ignored;
        }
        if (editorIsComposing) return KeyEventResult.skipRemainingHandlers;
        final hw = HardwareKeyboard.instance;
        if (const SingleActivator(LogicalKeyboardKey.escape)
                .accepts(event, hw) ||
            toggle?.accepts(event, hw) == true) {
          close();
          return KeyEventResult.handled;
        }
        return KeyEventResult.ignored;
      },
      child: Center(
        child: Padding(
          padding: const EdgeInsets.all(24),
          child: Material(
            color: p.popover,
            shape: RoundedRectangleBorder(
              borderRadius: BorderRadius.circular(16),
              side: BorderSide(color: p.divider),
            ),
            child: SizedBox(
              width: 560,
              child: Padding(
                padding: const EdgeInsets.all(20),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  spacing: 16,
                  children: [
                    Row(
                      children: [
                        Expanded(
                          child: Semantics(
                            header: true,
                            child: Text(
                              title,
                              style: FlintText.style(
                                size: 17,
                                color: p.fg,
                                weight: FontWeight.w600,
                              ),
                            ),
                          ),
                        ),
                        FlintButton(
                          size: FlintButtonSize.toolbar,
                          icon: FlintGlyph.close,
                          tooltip: '关闭$title',
                          onPressed: close,
                        ),
                      ],
                    ),
                    Flexible(child: body),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
  },
);
