import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/tokens.dart';
import 'package:material_ui/material_ui.dart';
import 'package:yaml/yaml.dart';

/// `DESIGN.md` is the source of the tokens; `tokens.dart` has to say the same.
void main() {
  final text = File('../DESIGN.md').readAsStringSync();
  final design = loadYaml(text.split(RegExp(r'^---$', multiLine: true))[1]);

  /// The value at a path such as `colors.dark.surface`.
  Object? at(String path) {
    Object? value = design;
    for (final key in path.split('.')) {
      value = (value! as YamlMap)[key];
    }
    return value;
  }

  String hex(Color color) =>
      '#${(color.toARGB32() & 0xFFFFFF).toRadixString(16).padLeft(6, '0')}'
          .toUpperCase();

  void same(Map<String, Object> tokens, String Function(Object) written) {
    for (final MapEntry(key: path, :value) in tokens.entries) {
      test(path, () => expect(at(path), written(value)));
    }
  }

  Map<String, Object> theme(String name, Palette p, Color main, Color onMain) =>
      {
        'colors.$name.primary': main,
        'colors.$name.on-primary': onMain,
        'colors.$name.surface': p.surface,
        'colors.$name.surface-container': p.surfaceContainer,
        'colors.$name.surface-container-highest': p.surfaceContainerHighest,
        'colors.$name.on-surface': p.onSurface,
        'colors.$name.on-surface-variant': p.onSurfaceVariant,
        'colors.$name.outline': p.outline,
        'colors.$name.outline-variant': p.outlineVariant,
        'colors.$name.error': p.error,
        'colors.$name.on-error': p.onError,
        'colors.$name.running': p.running,
        'colors.$name.offline': p.offline,
      };

  same({
    ...theme('dark', Palette.dark, accent.dark, accent.onDark),
    ...theme('light', Palette.light, accent.light, accent.onLight),
    'colors.console': Console.background,
    'colors.on-console': Console.text,
  }, (color) => hex(color as Color));

  same({
    'rounded.sm': Corner.sm,
    'rounded.md': Corner.md,
    'rounded.lg': Corner.lg,
    'spacing.xs': Space.xs,
    'spacing.sm': Space.sm,
    'spacing.md': Space.md,
    'spacing.lg': Space.lg,
    'spacing.xl': Space.xl,
    'spacing.icon': Sizes.icon,
    'spacing.icon-small': Sizes.iconSmall,
    'spacing.bar': Sizes.bar,
    'spacing.phone.margin': Space.lg,
    'spacing.phone.control': Sizes.control,
    'spacing.phone.row': Sizes.row,
    'spacing.desktop.margin': Space.xl,
    'spacing.desktop.control': Sizes.controlDense,
    'spacing.desktop.row': Sizes.rowDense,
    'spacing.width.wide': Widths.wide,
    'spacing.width.dialog': Widths.dialog,
    'spacing.width.dialog-wide': Widths.dialogWide,
    'spacing.width.page': Widths.page,
    'spacing.width.page-wide': Widths.pageWide,
    'typography.small.fontSize': FontSizes.small,
    'typography.code.fontSize': FontSizes.bodyDense,
    'typography.phone.title.fontSize': FontSizes.title,
    'typography.phone.body.fontSize': FontSizes.body,
    'typography.phone.input.fontSize': FontSizes.input,
    'typography.desktop.title.fontSize': FontSizes.titleDense,
    'typography.desktop.body.fontSize': FontSizes.bodyDense,
  }, (size) => '${(size as double).round()}px');
}
