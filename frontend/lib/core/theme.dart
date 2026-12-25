import 'package:flutter/foundation.dart';
import 'package:material_ui/material_ui.dart';

import 'tokens.dart';

/// Colours for states: running green, stopped grey, error red, offline amber.
@immutable
class StatusColors extends ThemeExtension<StatusColors> {
  const StatusColors({
    required this.running,
    required this.stopped,
    required this.error,
    required this.offline,
  });

  StatusColors._of(Palette p)
    : running = p.running,
      stopped = p.onSurfaceVariant,
      error = p.error,
      offline = p.offline;

  final Color running;
  final Color stopped;
  final Color error;

  /// Also for an update, a needed reboot, and use of 85% or more.
  final Color offline;

  static final light = StatusColors._of(Palette.light);
  static final dark = StatusColors._of(Palette.dark);

  @override
  StatusColors copyWith({
    Color? running,
    Color? stopped,
    Color? error,
    Color? offline,
  }) => StatusColors(
    running: running ?? this.running,
    stopped: stopped ?? this.stopped,
    error: error ?? this.error,
    offline: offline ?? this.offline,
  );

  @override
  StatusColors lerp(StatusColors? other, double t) {
    if (other == null) return this;
    return StatusColors(
      running: Color.lerp(running, other.running, t)!,
      stopped: Color.lerp(stopped, other.stopped, t)!,
      error: Color.lerp(error, other.error, t)!,
      offline: Color.lerp(offline, other.offline, t)!,
    );
  }
}

/// Whether controls are small: a wide screen with a mouse. A phone on its side
/// can be as wide, but is still used with a finger.
bool isDense(BuildContext context) =>
    MediaQuery.sizeOf(context).width >= Widths.wide &&
    defaultTargetPlatform != TargetPlatform.android &&
    defaultTargetPlatform != TargetPlatform.iOS;

/// The page's edge.
double pageEdge(BuildContext context) =>
    MediaQuery.sizeOf(context).width >= Widths.wide ? Space.xl : Space.lg;

final _themes = <(Brightness, bool, bool), ThemeData>{};

/// [dense]: see [isDense]. [sheets]: dialogs lie at the bottom, as on a phone.
ThemeData buildTheme(
  Brightness brightness, {
  bool dense = false,
  bool sheets = false,
}) =>
    _themes[(brightness, dense, sheets)] ??= _build(brightness, dense, sheets);

/// Every role the app or a widget's default uses is set: one left out would
/// silently be another one's colour.
ColorScheme _scheme(Brightness brightness) {
  final dark = brightness == Brightness.dark;
  final p = dark ? Palette.dark : Palette.light;
  final primary = dark ? accent.dark : accent.light;
  final onPrimary = dark ? accent.onDark : accent.onLight;
  return ColorScheme(
    brightness: brightness,
    primary: primary,
    onPrimary: onPrimary,
    secondary: primary,
    onSecondary: onPrimary,
    secondaryContainer: p.surfaceContainerHighest,
    onSecondaryContainer: p.onSurface,
    error: p.error,
    onError: p.onError,
    errorContainer: p.surfaceContainer,
    onErrorContainer: p.error,
    surface: p.surface,
    onSurface: p.onSurface,
    onSurfaceVariant: p.onSurfaceVariant,
    surfaceContainerLowest: p.surfaceContainer,
    surfaceContainerLow: p.surfaceContainer,
    surfaceContainer: p.surfaceContainer,
    surfaceContainerHigh: p.surfaceContainer,
    surfaceContainerHighest: p.surfaceContainerHighest,
    outline: p.outline,
    outlineVariant: p.outlineVariant,
    inverseSurface: p.onSurface,
    onInverseSurface: p.surface,
    inversePrimary: dark ? accent.light : accent.dark,
  );
}

TextTheme _text(bool dense) {
  final body = dense ? FontSizes.bodyDense : FontSizes.body;
  TextStyle style(
    double size, {
    FontWeight weight = FontWeight.w400,
    double leading = Leading.body,
  }) => TextStyle(
    fontSize: size,
    fontWeight: weight,
    height: leading,
    letterSpacing: 0,
  );
  final title = style(
    dense ? FontSizes.titleDense : FontSizes.title,
    weight: Weights.heading,
    leading: Leading.title,
  );
  final heading = style(body, weight: Weights.heading);
  final small = style(FontSizes.small);
  return TextTheme(
    headlineSmall: title,
    titleLarge: title,
    titleMedium: heading,
    titleSmall: heading,
    bodyLarge: style(dense ? FontSizes.bodyDense : FontSizes.input),
    bodyMedium: style(body),
    bodySmall: small,
    labelLarge: style(body, weight: Weights.strong),
    labelMedium: small,
    labelSmall: small,
  );
}

ThemeData _build(Brightness brightness, bool dense, bool sheets) {
  final c = _scheme(brightness);
  final box = RoundedRectangleBorder(
    borderRadius: BorderRadius.circular(Corner.md),
  );
  final dialog = RoundedRectangleBorder(
    borderRadius: sheets
        ? const BorderRadius.vertical(top: Radius.circular(Corner.lg))
        : BorderRadius.circular(Corner.lg),
    side: BorderSide(color: c.outline),
  );
  final height = dense ? Sizes.controlDense : Sizes.control;
  final row = dense ? Sizes.rowDense : Sizes.row;
  const sides = EdgeInsets.symmetric(horizontal: Space.md);
  return ThemeData(
    colorScheme: c,
    fontFamily: uiFont,
    textTheme: _text(dense),
    visualDensity: VisualDensity.standard,
    materialTapTargetSize: dense
        ? MaterialTapTargetSize.shrinkWrap
        : MaterialTapTargetSize.padded,
    scaffoldBackgroundColor: c.surface,
    cardTheme: CardThemeData(
      elevation: 0,
      margin: EdgeInsets.zero,
      color: c.surfaceContainerLow,
      shape: box.copyWith(side: BorderSide(color: c.outlineVariant)),
    ),
    dividerTheme: DividerThemeData(
      color: c.outlineVariant,
      thickness: 1,
      space: 1,
    ),
    dialogTheme: DialogThemeData(
      elevation: 0,
      shape: dialog,
      alignment: sheets ? Alignment.bottomCenter : null,
      insetPadding: sheets ? const EdgeInsets.only(top: Space.xl) : null,
      // At most the screen's width.
      constraints: sheets
          ? const BoxConstraints.tightFor(width: Widths.dialogWide)
          : null,
    ),
    dataTableTheme: DataTableThemeData(
      headingTextStyle: TextStyle(
        fontWeight: Weights.strong,
        color: c.onSurfaceVariant,
      ),
      headingRowHeight: row,
      dataRowMinHeight: row,
      // As high as what is in it: a finite one would be the height of all.
      dataRowMaxHeight: double.infinity,
      horizontalMargin: Space.lg,
      columnSpacing: Space.xl,
      dividerThickness: 1,
    ),
    filledButtonTheme: FilledButtonThemeData(
      style: FilledButton.styleFrom(
        minimumSize: Size(0, height),
        padding: sides,
        shape: box,
      ),
    ),
    outlinedButtonTheme: OutlinedButtonThemeData(
      style: OutlinedButton.styleFrom(
        minimumSize: Size(0, height),
        padding: sides,
        shape: box,
        foregroundColor: c.onSurface,
        side: BorderSide(color: c.outline),
      ),
    ),
    textButtonTheme: TextButtonThemeData(
      style: TextButton.styleFrom(
        minimumSize: Size(0, height),
        padding: sides,
        shape: box,
        foregroundColor: c.onSurface,
      ),
    ),
    iconButtonTheme: IconButtonThemeData(
      style: IconButton.styleFrom(
        minimumSize: Size.square(height),
        padding: const EdgeInsets.all(Space.xs),
        iconSize: Sizes.icon,
        shape: box,
      ),
    ),
    segmentedButtonTheme: SegmentedButtonThemeData(
      style: ButtonStyle(
        // Its height can only be set this way: 40, and 4 more or less a step.
        visualDensity: VisualDensity(vertical: (height - 40) / 4),
        shape: WidgetStatePropertyAll(box),
        side: WidgetStatePropertyAll(BorderSide(color: c.outline)),
      ),
    ),
    inputDecorationTheme: InputDecorationTheme(
      isDense: true,
      filled: true,
      fillColor: c.surfaceContainerLow,
      prefixIconConstraints: BoxConstraints.tightFor(
        width: height,
        height: height,
      ),
      contentPadding: EdgeInsets.symmetric(
        horizontal: Space.md,
        vertical: dense ? Space.sm : Space.md,
      ),
      border: OutlineInputBorder(
        borderRadius: BorderRadius.circular(Corner.md),
        borderSide: BorderSide(color: c.outline),
      ),
      enabledBorder: OutlineInputBorder(
        borderRadius: BorderRadius.circular(Corner.md),
        borderSide: BorderSide(color: c.outline),
      ),
    ),
    badgeTheme: BadgeThemeData(
      backgroundColor: c.primary,
      textColor: c.onPrimary,
    ),
    navigationBarTheme: NavigationBarThemeData(
      backgroundColor: c.surface,
      elevation: 0,
      indicatorColor: c.surfaceContainerHighest,
      indicatorShape: box,
    ),
    progressIndicatorTheme: ProgressIndicatorThemeData(
      linearTrackColor: c.surfaceContainerHighest,
      linearMinHeight: Sizes.bar,
      borderRadius: BorderRadius.circular(Corner.sm),
    ),
    extensions: [
      brightness == Brightness.dark ? StatusColors.dark : StatusColors.light,
    ],
  );
}
