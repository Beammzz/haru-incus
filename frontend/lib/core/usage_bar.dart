import 'package:material_ui/material_ui.dart';

import 'section.dart';
import 'status_label.dart';
import 'tokens.dart';

/// Whether so much of something (0 to 1) is used that it stands out.
bool isHigh(double part) => part >= .85;

/// How much of something is used, 0 to 1.
class UsageBar extends StatelessWidget {
  const UsageBar(
    this.part, {
    super.key,
    required this.label,
    this.height = Sizes.bar,
  });

  final double part;

  /// What it is, for screen readers.
  final String label;
  final double height;

  @override
  Widget build(BuildContext context) => LinearProgressIndicator(
    value: part.clamp(0, 1).toDouble(),
    minHeight: height,
    color: isHigh(part)
        ? StatusTone.offline.color(context)
        : Theme.of(context).colorScheme.primary,
    semanticsLabel: label,
  );
}

/// A label with its value, and a bar when the limit is known.
class UsageRow extends StatelessWidget {
  const UsageRow({
    super.key,
    required this.label,
    required this.value,
    this.part,
    this.barLabel,
  });

  final String label;
  final String value;

  /// 0 to 1.
  final double? part;

  /// What the bar is of, for screen readers, if [label] doesn't say.
  final String? barLabel;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    spacing: Space.xs,
    children: [
      Fact(label, value),
      if (part case final part?) UsageBar(part, label: barLabel ?? label),
    ],
  );
}
