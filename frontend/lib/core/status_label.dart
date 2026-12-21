import 'package:material_ui/material_ui.dart';

import 'theme.dart';

/// The colour a status label uses.
enum StatusTone { running, stopped, error, offline }

extension StatusToneColor on StatusTone {
  Color color(BuildContext context) {
    final colors =
        Theme.of(context).extension<StatusColors>() ?? StatusColors.light;
    return switch (this) {
      StatusTone.running => colors.running,
      StatusTone.stopped => colors.stopped,
      StatusTone.error => colors.error,
      StatusTone.offline => colors.offline,
    };
  }
}

/// A coloured dot, the status text and an optional smaller line below.
class StatusLabel extends StatelessWidget {
  const StatusLabel({
    super.key,
    required this.tone,
    required this.text,
    this.detail,
  });

  final StatusTone tone;
  final String text;
  final String? detail;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        Container(
          width: 8,
          height: 8,
          decoration: BoxDecoration(
            color: tone.color(context),
            shape: BoxShape.circle,
          ),
        ),
        const SizedBox(width: 8),
        Flexible(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(text),
              if (detail != null)
                Text(
                  detail!,
                  style: theme.textTheme.bodySmall?.copyWith(
                    color: theme.colorScheme.onSurfaceVariant,
                  ),
                ),
            ],
          ),
        ),
      ],
    );
  }
}
