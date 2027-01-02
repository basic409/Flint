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
    fontSize: 15,
    fontWeight: FontWeight.w400,
    fontVariations: _variationsFor(FontWeight.w400),
    height: 1.6,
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
  standard(height: 36, minWidth: 72, maxWidth: 320, inset: 14, fontSize: 14),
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
  static const radius = 8.0;
  static const toolbarGap = 6.0;
  static const actionGap = 8.0;
}

/// Shared motion vocabulary — zero artificial bounce, distinct timing per role.
abstract final class FlintMotion {
  static Duration resolve(BuildContext context, Duration duration) =>
      MediaQuery.disableAnimationsOf(context) ? Duration.zero : duration;

  static const Duration instant = Duration.zero;
  static const Duration hover = Duration(milliseconds: 140);
  static const Duration press = Duration(milliseconds: 120);
  static const Duration fast = Duration(milliseconds: 120);
  static const Duration normal = Duration(milliseconds: 190);
  static const Duration close = Duration(milliseconds: 160);
  static const Duration accordionOpen = Duration(milliseconds: 220);
  static const Duration accordionClose = Duration(milliseconds: 170);
  static const Duration checkDraw = Duration(milliseconds: 220);
  static const Duration menuOpen = Duration(milliseconds: 170);
  static const Duration menuClose = Duration(milliseconds: 145);
  static const Duration overlayOpen = Duration(milliseconds: 190);
  static const Duration overlayClose = Duration(milliseconds: 160);

  static const Curve easeOut = Curves.easeOutCubic;
  static const Curve easeSnap = Curves.easeOutCubic;
  static const Curve easeExit = Curves.easeOutQuad;
  static const Curve easeDrawer = Curves.easeOutCubic;

  static final drawerSpring = SpringDescription.withDampingRatio(
    mass: 1,
    stiffness: 320,
    ratio: 1,
  );
  static const SpringDescription accordionOpenSpring = SpringDescription(
    mass: 1,
    stiffness: 360,
    damping: 38,
  );
  static const SpringDescription accordionCloseSpring = SpringDescription(
    mass: 1,
    stiffness: 480,
    damping: 44,
  );
  static const SpringDescription popoverOpenSpring = SpringDescription(
    mass: 1,
    stiffness: 440,
    damping: 42,
  );
  static const SpringDescription popoverCloseSpring = SpringDescription(
    mass: 1,
    stiffness: 580,
    damping: 48,
  );
  static const SpringDescription pillSpring = SpringDescription(
    mass: 0.5,
    stiffness: 500,
    damping: 32,
  );
  static const SpringDescription switchSpring = SpringDescription(
    mass: 1,
    stiffness: 520,
    damping: 45,
  );
  static const SpringDescription overlayOpenSpring = SpringDescription(
    mass: 1,
    stiffness: 380,
    damping: 39,
  );
  static const SpringDescription overlayCloseSpring = SpringDescription(
    mass: 1,
    stiffness: 520,
    damping: 46,
  );
  static const Tolerance springTolerance = Tolerance(
    distance: 0.001,
    velocity: 0.005,
  );
}

/// Snap coordinates to physical pixels for sharp 96 DPI and fractional scaling.
double snapToPixel(BuildContext context, double value) {
  final dpr = MediaQuery.devicePixelRatioOf(context);
  return (value * dpr).roundToDouble() / dpr;
}

/// The prompt, assistant and input share one reading column, even with both
/// side panes open.
abstract final class FlintColumn {
  static const double inset = 20;
  static const double width = 780;
  static const constraints = BoxConstraints(maxWidth: width + inset * 2);
}

/// Cool neutrals for chrome, with separate review and risk colors.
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
    required this.hover,
    required this.active,
    required this.pressed,
    required this.fg,
    required this.muted,
    required this.divider,
    Color? accent,
    Color? onAccent,
    required this.accentSurface,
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
  final Color hover;
  final Color active;
  final Color pressed;
  final Color fg;
  final Color muted;
  final Color divider;

  Border get hairline => Border.all(color: divider);

  RoundedRectangleBorder popoverShape(double radius) => RoundedRectangleBorder(
    borderRadius: BorderRadius.circular(radius),
    side: BorderSide(color: divider),
  );
  final Color accent;
  final Color onAccent;
  final Color accentSurface;

  // The primary fill is the text tone, so mix toward its contrasting label.
  Color get accentHover => Color.lerp(accent, onAccent, 0.08)!;
  Color get accentPressed => Color.lerp(accent, onAccent, 0.15)!;

  final Color diffAddBg;
  final Color diffAddFg;
  final Color diffDelBg;
  final Color diffDelFg;
  final Color diffHunkBg;
  final Color dangerBg;
  final Color dangerFg;

  static const light = FlintPalette(
    bg: Color(0xFFFFFFFF),
    sidebar: Color(0xFFF7F7F8),
    surface: Color(0xFFF3F3F5),
    elevated: Color(0xFFEBEBEF),
    popover: Color(0xFFFFFFFF),
    popoverHover: Color(0xFFF1F1F4),
    popoverActive: Color(0xFFE5E5EB),
    hover: Color(0xFFEAEAEE),
    active: Color(0xFFE6E6EB),
    pressed: Color(0xFFE0E0E6),
    fg: Color(0xFF141416),
    muted: Color(0xFF63636B),
    accentSurface: Color(0xFFE2E2E9),
    diffAddBg: Color(0xFFECFDF3),
    diffAddFg: Color(0xFF067447),
    diffDelBg: Color(0xFFFEF3F2),
    diffDelFg: Color(0xFFB42318),
    diffHunkBg: Color(0xFFF3F3F5),
    dangerBg: Color(0xFFFEF2F2),
    dangerFg: Color(0xFFB42318),
    divider: Color.fromRGBO(0, 0, 0, 0.08),
  );

  static const dark = FlintPalette(
    bg: Color(0xFF101012),
    sidebar: Color(0xFF161618),
    surface: Color(0xFF1C1C1F),
    elevated: Color(0xFF242428),
    popover: Color(0xFF1E1E22),
    popoverHover: Color(0xFF2A2A30),
    popoverActive: Color(0xFF323238),
    hover: Color(0xFF28282D),
    active: Color(0xFF2D2D33),
    pressed: Color(0xFF323238),
    fg: Color(0xFFF2F2F5),
    muted: Color(0xFF9A9AA3),
    accentSurface: Color(0xFF303037),
    diffAddBg: Color(0xFF12281E),
    diffAddFg: Color(0xFF6EE7B7),
    diffDelBg: Color(0xFF2C161A),
    diffDelFg: Color(0xFFFCA5A5),
    diffHunkBg: Color(0xFF1C1C1F),
    dangerBg: Color(0xFF2B1519),
    dangerFg: Color(0xFFF87171),
    divider: Color.fromRGBO(255, 255, 255, 0.09),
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

ThemeData buildFlintTheme(Brightness brightness, {FlintPalette? palette}) {
  final p =
      palette ??
      (brightness == Brightness.dark ? FlintPalette.dark : FlintPalette.light);
  final scheme =
      ColorScheme.fromSeed(
        seedColor: p.fg,
        brightness: brightness,
        dynamicSchemeVariant: DynamicSchemeVariant.monochrome,
      ).copyWith(
        surface: p.surface,
        shadow: Colors.transparent,
        surfaceTint: Colors.transparent,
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
  const clear = WidgetStatePropertyAll(Colors.transparent);
  const flatButton = ButtonStyle(
    animationDuration: FlintMotion.hover,
    overlayColor: clear,
    surfaceTintColor: clear,
    shadowColor: clear,
    elevation: WidgetStatePropertyAll(0),
  );
  const input = InputDecorationThemeData(
    filled: false,
    hoverColor: Colors.transparent,
    fillColor: Colors.transparent,
    focusColor: Colors.transparent,
    border: InputBorder.none,
    focusedBorder: InputBorder.none,
    enabledBorder: InputBorder.none,
    disabledBorder: InputBorder.none,
  );
  const menu = MenuStyle(
    elevation: WidgetStatePropertyAll(0),
    surfaceTintColor: clear,
    shadowColor: clear,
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
    splashColor: Colors.transparent,
    inputDecorationTheme: input,
    iconButtonTheme: const IconButtonThemeData(style: flatButton),
    textButtonTheme: const TextButtonThemeData(style: flatButton),
    elevatedButtonTheme: const ElevatedButtonThemeData(style: flatButton),
    outlinedButtonTheme: const OutlinedButtonThemeData(style: flatButton),
    filledButtonTheme: const FilledButtonThemeData(style: flatButton),
    switchTheme: const SwitchThemeData(overlayColor: clear),
    popupMenuTheme: PopupMenuThemeData(
      elevation: 0,
      color: p.popover,
      shape: p.popoverShape(10),
      surfaceTintColor: Colors.transparent,
      shadowColor: Colors.transparent,
    ),
    dialogTheme: DialogThemeData(
      elevation: 0,
      backgroundColor: p.popover,
      shape: p.popoverShape(12),
      surfaceTintColor: Colors.transparent,
      shadowColor: Colors.transparent,
    ),
    menuTheme: const MenuThemeData(style: menu),
    menuButtonTheme: const MenuButtonThemeData(style: flatButton),
    dropdownMenuTheme: const DropdownMenuThemeData(
      inputDecorationTheme: input,
      menuStyle: menu,
    ),
    tooltipTheme: TooltipThemeData(
      waitDuration: const Duration(milliseconds: 480),
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
      decoration: BoxDecoration(
        color: p.popover,
        border: p.hairline,
        borderRadius: BorderRadius.circular(8),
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
