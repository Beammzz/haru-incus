import 'package:material_ui/material_ui.dart';

/// Colours for states: running green, stopped grey, error red, offline amber.
@immutable
class StatusColors extends ThemeExtension<StatusColors> {
  const StatusColors({
    required this.running,
    required this.stopped,
    required this.error,
    required this.offline,
  });

  final Color running;
  final Color stopped;
  final Color error;
  final Color offline;

  static const light = StatusColors(
    running: Color(0xFF2E7D32),
    stopped: Color(0xFF757575),
    error: Color(0xFFC62828),
    offline: Color(0xFFB26A00),
  );

  static const dark = StatusColors(
    running: Color(0xFF81C784),
    stopped: Color(0xFF9E9E9E),
    error: Color(0xFFEF9A9A),
    offline: Color(0xFFFFCA28),
  );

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

/// A calm slate blue; everything else comes from Material 3's scheme.
const _seed = Color(0xFF4A6382);

ThemeData buildTheme(Brightness brightness) {
  final scheme = ColorScheme.fromSeed(seedColor: _seed, brightness: brightness);
  return ThemeData(
    colorScheme: scheme,
    visualDensity: VisualDensity.standard,
    scaffoldBackgroundColor: scheme.surface,
    cardTheme: CardThemeData(
      elevation: 0,
      margin: EdgeInsets.zero,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(12),
        side: BorderSide(color: scheme.outlineVariant),
      ),
    ),
    dataTableTheme: DataTableThemeData(
      headingTextStyle: TextStyle(
        fontWeight: FontWeight.w600,
        color: scheme.onSurfaceVariant,
      ),
      dividerThickness: 0.5,
      headingRowHeight: 44,
      dataRowMinHeight: 52,
      dataRowMaxHeight: 64,
    ),
    navigationRailTheme: NavigationRailThemeData(
      backgroundColor: scheme.surfaceContainerLow,
    ),
    inputDecorationTheme: const InputDecorationTheme(
      border: OutlineInputBorder(),
      isDense: true,
    ),
    extensions: [
      brightness == Brightness.dark ? StatusColors.dark : StatusColors.light,
    ],
  );
}
