import 'dart:io' show Platform;

import 'package:material_ui/material_ui.dart';

/// Platform-aware typography with balanced Regular (w400) weight across
/// Windows, macOS, and Linux.
abstract final class FlintText {
  static final String ui = Platform.isMacOS
      ? '.AppleSystemUIFont'
      : Platform.isLinux
      ? 'Inter'
      : 'Segoe UI';

  static final List<String> fallback = Platform.isMacOS
      ? const ['PingFang SC', 'Hiragino Sans GB', 'Arial']
      : Platform.isLinux
      ? const ['Noto Sans CJK SC', 'Ubuntu', 'DejaVu Sans', 'Arial']
      : const [
          'Noto Sans SC',
          'Microsoft YaHei UI',
          'Microsoft YaHei',
          'Arial',
        ];

  static final String mono = Platform.isMacOS
      ? 'SF Mono'
      : Platform.isLinux
      ? 'JetBrains Mono'
      : 'Cascadia Mono';

  static final List<String> monoFallback = Platform.isMacOS
      ? const ['Menlo', 'PingFang SC', 'Courier New']
      : Platform.isLinux
      ? const ['DejaVu Sans Mono', 'Noto Sans CJK SC', 'Courier New']
      : const ['Consolas', 'Noto Sans SC', 'Microsoft YaHei UI', 'Courier New'];

  // Limit variable-font weight axes to just 2 cached instances (450 and 580)
  // so Windows Skia never stalls rasterizing new CJK glyph outlines mid-motion.
  static List<FontVariation> _variationsFor(FontWeight weight) =>
      weight.value >= FontWeight.w500.value
      ? const [FontVariation.weight(580)]
      : const [FontVariation.weight(450)];

  static final TextStyle body = TextStyle(
    fontFamily: ui,
    fontFamilyFallback: fallback,
    fontSize: 14,
    fontWeight: FontWeight.w400,
    fontVariations: _variationsFor(FontWeight.w400),
    height: 1.58,
    fontFeatures: const [FontFeature.tabularFigures()],
  );

  static final TextStyle code = TextStyle(
    fontFamily: mono,
    fontFamilyFallback: monoFallback,
    fontSize: 13,
    fontWeight: FontWeight.w400,
    fontVariations: const [FontVariation.weight(450)],
    height: 1.55,
    fontFeatures: const [FontFeature.tabularFigures()],
  );

  static TextStyle style({
    double size = 14,
    FontWeight weight = FontWeight.w400,
    double? height,
    Color? color,
    bool monospace = false,
  }) => TextStyle(
    fontFamily: monospace ? mono : ui,
    fontFamilyFallback: monospace ? monoFallback : fallback,
    fontSize: size,
    fontWeight: weight,
    fontVariations: _variationsFor(weight),
    height: height,
    color: color,
    fontFeatures: const [FontFeature.tabularFigures()],
  );
}

/// Logical pixels, independent of Material's platform density adjustment.
enum FlintButtonSize {
  standard(height: 36, minWidth: 72, maxWidth: 320, inset: 14, fontSize: 13),
  toolbar(height: 32, maxWidth: 256, fontSize: 13),
  compact(height: 28, maxWidth: 224, fontSize: 12.5, iconSize: 14);

  const FlintButtonSize({
    required this.height,
    this.minWidth = 48,
    required this.maxWidth,
    this.inset = 10,
    required this.fontSize,
    this.iconSize = 16,
  });

  final double height;
  final double minWidth;
  final double maxWidth;
  final double inset;
  final double fontSize;
  final double iconSize;

  static const expandedPrimaryHeight = 38.0;
  static const radius = 6.0;
  static const toolbarGap = 6.0;
  static const actionGap = 8.0;
}

/// Each inset is measured from the outer edge to a 6px control. The hairline
/// paints over the surface and never consumes any of this space.
abstract final class FlintCorners {
  static const tightInset = 4.0;
  static const menuInset = 6.0;
  static const cardInset = 8.0;
  static const toolbarInset = 10.0;
  static const dialogInset = 12.0;
  static const tight = FlintButtonSize.radius + tightInset;
  static const menu = FlintButtonSize.radius + menuInset;
  static const card = FlintButtonSize.radius + cardInset;
  static const composer = FlintButtonSize.radius + toolbarInset;
  static const dialog = FlintButtonSize.radius + dialogInset;
}

/// The conversation, decision prompt and editor share one reading column.
abstract final class FlintColumn {
  static const width = 800.0;
  static const gutter = 16.0;
  static const frame = BoxConstraints(maxWidth: width + 2 * gutter);
}

/// Shared motion vocabulary — zero artificial bounce, distinct timing per role.
abstract final class FlintMotion {
  static Duration resolve(BuildContext context, Duration duration) =>
      MediaQuery.disableAnimationsOf(context) ? Duration.zero : duration;

  static const Duration instant = Duration.zero;
  static const Duration fast = Duration(milliseconds: 40);
  static const Duration normal = Duration(milliseconds: 55);
  static const Duration close = Duration(milliseconds: 32);
  static const Duration accordionOpen = Duration(milliseconds: 220);
  static const Duration accordionClose = Duration(milliseconds: 170);
  static const Duration checkDraw = fast;
  static const Duration menuOpen = fast;
  static const Duration menuClose = close;
  static const Duration overlayOpen = normal;
  static const Duration overlayClose = close;

  static const Curve easeOut = Curves.easeOutCubic;
  static const Curve easeSnap = Curves.easeOutCubic;
  static const Curve easeExit = Curves.easeOutQuad;
  static const Curve easeDrawer = Curves.easeOutCubic;

  static const SpringDescription drawerSpring = SpringDescription(
    mass: 1,
    stiffness: 324,
    damping: 36,
  );
  // The sidebar drives its selection with SpringSimulation. A critically
  // damped 440 rad/s settles a full window's travel within the tab timing.
  static const SpringDescription pillSpring = SpringDescription(
    mass: 1,
    stiffness: 440 * 440,
    damping: 2 * 440,
  );
}

/// Snap coordinates to physical pixels for sharp 96 DPI and fractional scaling.
double snapToPixel(BuildContext context, double value) {
  final dpr = MediaQuery.devicePixelRatioOf(context);
  return (value * dpr).roundToDouble() / dpr;
}

/// Monochrome surfaces. Diff signs and contrasting tones distinguish changes.
@immutable
class FlintPalette extends ThemeExtension<FlintPalette> {
  const FlintPalette({
    required this.bg,
    required this.sidebar,
    required this.surface,
    required this.elevated,
    required this.popover,
    required this.popoverHover,
    required this.popoverActive,
    required this.hairline,
    required this.hairlineFocused,
    required this.hover,
    required this.active,
    required this.pressed,
    required this.fg,
    required this.muted,
    required this.divider,
    Color? accent,
    Color? onAccent,
    this.accentSurface = const Color(0xFFD2D2D2),
    required this.diffAddBg,
    required this.diffAddFg,
    required this.diffDelBg,
    required this.diffDelFg,
    required this.diffHunkBg,
    required this.dangerBg,
    required this.dangerFg,
  }) : accent = accent ?? fg,
       onAccent = onAccent ?? bg;

  final Color bg;
  final Color sidebar;
  final Color surface;
  final Color elevated;
  final Color popover;
  final Color popoverHover;
  final Color popoverActive;
  final Color hairline;
  final Color hairlineFocused;
  final Color hover;
  final Color active;
  final Color pressed;
  final Color fg;
  final Color muted;
  final Color divider;
  final Color accent;
  final Color onAccent;
  final Color accentSurface;

  RoundedRectangleBorder get dialogShape => RoundedRectangleBorder(
    borderRadius: BorderRadius.circular(FlintCorners.dialog),
    side: BorderSide(color: hairline),
  );

  // The primary fill is the text tone, so mix toward its contrasting label.
  Color get accentHover => Color.lerp(accent, onAccent, 0.12)!;
  Color get accentPressed => Color.lerp(accent, onAccent, 0.24)!;

  final Color diffAddBg;
  final Color diffAddFg;
  final Color diffDelBg;
  final Color diffDelFg;
  final Color diffHunkBg;
  final Color dangerBg;
  final Color dangerFg;

  // Four workbench planes, spaced by 12 grey levels in either direction.
  // Popovers sit outside the canvas range, even over an elevated control.
  static const light = FlintPalette(
    bg: Color(0xFFF2F2F2),
    sidebar: Color(0xFFE6E6E6),
    surface: Color(0xFFDADADA),
    elevated: Color(0xFFCECECE),
    popover: Color(0xFFFFFFFF),
    popoverHover: Color(0xFFEBEBEB),
    popoverActive: Color(0xFFD6D6D6),
    hairline: Color.fromRGBO(0, 0, 0, 0.07),
    hairlineFocused: Color.fromRGBO(0, 0, 0, 0.14),
    hover: Color(0xFFC2C2C2),
    active: Color(0xFFB5B5B5),
    pressed: Color(0xFFA8A8A8),
    fg: Color(0xFF141414),
    muted: Color(0xFF3C3C3C),
    divider: Color(0xFFD4D4D4),
    accentSurface: Color(0xFFB0B0B0),
    diffAddBg: Color(0xFFEBEBEB),
    diffAddFg: Color(0xFF373737),
    diffDelBg: Color(0xFFDADADA),
    diffDelFg: Color(0xFF101010),
    diffHunkBg: Color(0xFFF0F0F0),
    dangerBg: Color(0xFFBABABA),
    dangerFg: Color(0xFF080808),
  );

  static const dark = FlintPalette(
    bg: Color(0xFF0E0E0E),
    sidebar: Color(0xFF1A1A1A),
    surface: Color(0xFF262626),
    elevated: Color(0xFF323232),
    popover: Color(0xFF484848),
    popoverHover: Color(0xFF525252),
    popoverActive: Color(0xFF5B5B5B),
    hairline: Color.fromRGBO(255, 255, 255, 0.08),
    hairlineFocused: Color.fromRGBO(255, 255, 255, 0.16),
    hover: Color(0xFF3E3E3E),
    active: Color(0xFF4B4B4B),
    pressed: Color(0xFF585858),
    fg: Color(0xFFF4F4F4),
    muted: Color(0xFFD4D4D4),
    divider: Color(0xFF303030),
    accentSurface: Color(0xFF505050),
    diffAddBg: Color(0xFF292929),
    diffAddFg: Color(0xFFCCCCCC),
    diffDelBg: Color(0xFF3B3B3B),
    diffDelFg: Color(0xFFFFFFFF),
    diffHunkBg: Color(0xFF232323),
    dangerBg: Color(0xFF494949),
    dangerFg: Color(0xFFFAFAFA),
  );

  static FlintPalette of(BuildContext context) {
    final ext = Theme.of(context).extension<FlintPalette>();
    if (ext != null) return ext;
    return Theme.of(context).brightness == Brightness.dark ? dark : light;
  }

  @override
  FlintPalette copyWith({
    Color? bg,
    Color? sidebar,
    Color? surface,
    Color? elevated,
    Color? popover,
    Color? popoverHover,
    Color? popoverActive,
    Color? hairline,
    Color? hairlineFocused,
    Color? hover,
    Color? active,
    Color? pressed,
    Color? fg,
    Color? muted,
    Color? divider,
    Color? accent,
    Color? onAccent,
    Color? accentSurface,
    Color? diffAddBg,
    Color? diffAddFg,
    Color? diffDelBg,
    Color? diffDelFg,
    Color? diffHunkBg,
    Color? dangerBg,
    Color? dangerFg,
  }) => FlintPalette(
    bg: bg ?? this.bg,
    sidebar: sidebar ?? this.sidebar,
    surface: surface ?? this.surface,
    elevated: elevated ?? this.elevated,
    popover: popover ?? this.popover,
    popoverHover: popoverHover ?? this.popoverHover,
    popoverActive: popoverActive ?? this.popoverActive,
    hairline: hairline ?? this.hairline,
    hairlineFocused: hairlineFocused ?? this.hairlineFocused,
    hover: hover ?? this.hover,
    active: active ?? this.active,
    pressed: pressed ?? this.pressed,
    fg: fg ?? this.fg,
    muted: muted ?? this.muted,
    divider: divider ?? this.divider,
    accent: accent ?? this.accent,
    onAccent: onAccent ?? this.onAccent,
    accentSurface: accentSurface ?? this.accentSurface,
    diffAddBg: diffAddBg ?? this.diffAddBg,
    diffAddFg: diffAddFg ?? this.diffAddFg,
    diffDelBg: diffDelBg ?? this.diffDelBg,
    diffDelFg: diffDelFg ?? this.diffDelFg,
    diffHunkBg: diffHunkBg ?? this.diffHunkBg,
    dangerBg: dangerBg ?? this.dangerBg,
    dangerFg: dangerFg ?? this.dangerFg,
  );

  @override
  FlintPalette lerp(FlintPalette? other, double t) =>
      t < 0.5 ? this : (other ?? this);
}

ThemeData buildFlintTheme(Brightness brightness) {
  final isDark = brightness == Brightness.dark;
  final p = isDark ? FlintPalette.dark : FlintPalette.light;
  final scheme =
      ColorScheme.fromSeed(
        seedColor: p.fg,
        brightness: brightness,
        dynamicSchemeVariant: DynamicSchemeVariant.monochrome,
      ).copyWith(
        surface: p.surface,
        surfaceContainer: p.sidebar,
        onSurface: p.fg,
        onSurfaceVariant: p.muted,
        primary: p.accent,
        onPrimary: p.onAccent,
        primaryContainer: p.accentSurface,
        onPrimaryContainer: p.accent,
        outlineVariant: p.divider,
        error: p.dangerFg,
        onError: p.dangerBg,
        errorContainer: p.dangerBg,
        onErrorContainer: p.dangerFg,
      );
  final base = ThemeData(
    colorScheme: scheme,
    scaffoldBackgroundColor: p.bg,
    fontFamily: FlintText.ui,
    fontFamilyFallback: FlintText.fallback,
    splashFactory: NoSplash.splashFactory,
    hoverColor: Colors.transparent,
    highlightColor: Colors.transparent,
    focusColor: Colors.transparent,
    shadowColor: Colors.transparent,
    visualDensity: VisualDensity.standard,
    materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
    tooltipTheme: TooltipThemeData(
      waitDuration: const Duration(milliseconds: 480),
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
      decoration: BoxDecoration(
        color: p.popover,
        borderRadius: BorderRadius.circular(FlintButtonSize.radius),
      ),
      textStyle: FlintText.style(size: 12, color: p.fg),
    ),
    extensions: [p],
  );
  return base.copyWith(
    textTheme: base.textTheme.apply(bodyColor: p.fg, displayColor: p.fg),
    textSelectionTheme: TextSelectionThemeData(
      cursorColor: p.accent,
      selectionColor: p.accentSurface,
      selectionHandleColor: p.accent,
    ),
  );
}
