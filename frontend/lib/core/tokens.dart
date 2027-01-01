/// The app's design tokens, value for value those of `DESIGN.md` at the root of
/// the repository: change them there first (`test/core/design_md_test.dart`).
/// Only this file and `theme.dart` hold raw colours, sizes and fonts
/// (`test/core/raw_values_test.dart`).
library;

import 'package:material_ui/material_ui.dart';

/// The app's accent. Change this one word to try another, then restart the app.
const accent = Accent.lavender;

/// The font of everything but code. Null is Flutter's own, as in v1. To use
/// another, add its files under `fonts:` in `pubspec.yaml` and name it here.
const String? uiFont = null;

/// For code, logs, names, addresses and images. The web build has no
/// `monospace`, so always use this one.
const monoFont = 'JetBrainsMono';

enum Accent {
  lavender(
    dark: Color(0xFFB4BEFE),
    onDark: Color(0xFF1A1C30),
    light: Color(0xFF4F57B8),
    onLight: Color(0xFFFFFFFF),
  ),
  blue(
    dark: Color(0xFF8FBCFF),
    onDark: Color(0xFF0C1D36),
    light: Color(0xFF1D5CB0),
    onLight: Color(0xFFFFFFFF),
  ),
  mono(
    dark: Color(0xFFE6E7EC),
    onDark: Color(0xFF17181C),
    light: Color(0xFF24262E),
    onLight: Color(0xFFFFFFFF),
  );

  const Accent({
    required this.dark,
    required this.onDark,
    required this.light,
    required this.onLight,
  });

  /// The accent in the dark theme, and the text on it.
  final Color dark;
  final Color onDark;

  /// The accent in the light theme, and the text on it.
  final Color light;
  final Color onLight;
}

/// The colours of one theme, named as in `DESIGN.md`. Screens take them from
/// `ColorScheme` and `StatusColors`; `theme.dart` puts them there.
class Palette {
  const Palette._({
    required this.surface,
    required this.surfaceContainer,
    required this.surfaceContainerHighest,
    required this.outlineVariant,
    required this.outline,
    required this.onSurface,
    required this.onSurfaceVariant,
    required this.running,
    required this.offline,
    required this.error,
    required this.onError,
  });

  /// Behind everything.
  final Color surface;

  /// Cards, tables, dialogs and fields.
  final Color surfaceContainer;

  /// Hovered and selected rows, and the empty part of a bar.
  final Color surfaceContainerHighest;

  /// Between things, and around cards.
  final Color outlineVariant;

  /// Around buttons and fields.
  final Color outline;

  final Color onSurface;
  final Color onSurfaceVariant;

  /// Running and done.
  final Color running;

  /// Offline, an update, a needed reboot, and use of 85% or more.
  final Color offline;

  /// Failed, and what deletes something.
  final Color error;
  final Color onError;

  static const dark = Palette._(
    surface: Color(0xFF101114),
    surfaceContainer: Color(0xFF17181C),
    surfaceContainerHighest: Color(0xFF212329),
    outlineVariant: Color(0xFF2D2F37),
    outline: Color(0xFF6A6E7B),
    onSurface: Color(0xFFE6E7EC),
    onSurfaceVariant: Color(0xFFA3A6B2),
    running: Color(0xFF6FC48D),
    offline: Color(0xFFE3B45A),
    error: Color(0xFFF28B87),
    onError: Color(0xFF2A0F0E),
  );

  static const light = Palette._(
    surface: Color(0xFFF7F7F9),
    surfaceContainer: Color(0xFFFFFFFF),
    surfaceContainerHighest: Color(0xFFEEEFF3),
    outlineVariant: Color(0xFFDEDFE6),
    outline: Color(0xFF858896),
    onSurface: Color(0xFF1A1B21),
    onSurfaceVariant: Color(0xFF5B5E6A),
    running: Color(0xFF1D7543),
    offline: Color(0xFF875800),
    error: Color(0xFFB3302E),
    onError: Color(0xFFFFFFFF),
  );
}

/// Program output: dark in both themes, like the terminal. The same values as
/// `TerminalThemes.defaultTheme`.
abstract final class Console {
  static const background = Color(0xFF1E1E1E);
  static const text = Color(0xFFCCCCCC);
}

/// Every gap and padding.
abstract final class Space {
  /// Between an icon and its text, or two lines of one thing.
  static const xs = 4.0;

  /// Between buttons, or a field and its help.
  static const sm = 8.0;

  /// Between rows, and inside small boxes.
  static const md = 12.0;

  /// Inside cards, between cards, and the page's edge on a phone.
  static const lg = 16.0;

  /// The page's edge on a wide screen, and between sections.
  static const xl = 24.0;
}

abstract final class Corner {
  /// Tags, bars and focus rings.
  static const sm = 4.0;

  /// Cards, buttons, fields and boxes.
  static const md = 6.0;

  /// Dialogs and sheets.
  static const lg = 12.0;
}

/// Heights and icons. "Dense" is a wide screen with a mouse: see `isDense`.
abstract final class Sizes {
  static const control = 44.0;
  static const controlDense = 32.0;
  static const row = 48.0;
  static const rowDense = 36.0;
  static const icon = 20.0;
  static const iconSmall = 16.0;

  /// The app's icon on the sign-in page.
  static const logo = 40.0;

  /// A usage bar.
  static const bar = 6.0;
}

abstract final class Widths {
  /// From here on: sidebar and tables instead of bottom bar and cards.
  static const wide = 840.0;

  /// From here on a table shows all its columns.
  static const allColumns = 950.0;

  static const dialog = 400.0;
  static const dialogWide = 560.0;

  /// A page of fields or settings, and one with two columns.
  static const page = 720.0;
  static const pageWide = 1080.0;
}

/// Text sizes. Screens take a style from `textTheme`.
abstract final class FontSizes {
  static const small = 12.0;
  static const bodyDense = 13.0;
  static const body = 14.0;

  /// What is typed into a field on a phone: less makes iOS zoom in.
  static const input = 16.0;
  static const titleDense = 18.0;
  static const title = 20.0;
}

/// Line heights, as a multiple of the text size.
abstract final class Leading {
  static const title = 1.25;
  static const body = 1.45;
}

abstract final class Weights {
  static const strong = FontWeight.w500;
  static const heading = FontWeight.w600;
}

/// What an offline host's rows fade to.
const offlineOpacity = 0.55;

const codeStyle = TextStyle(
  fontFamily: monoFont,
  fontSize: FontSizes.bodyDense,
  // No ligatures: `::` stays two letters.
  fontFeatures: [FontFeature.disable('calt')],
);
