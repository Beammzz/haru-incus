import 'package:material_ui/material_ui.dart';

import '../../../../core/theme.dart';
import '../../../../core/tokens.dart';

/// Above data that could not be read again: why, and a way to retry.
class OutOfDate extends StatelessWidget {
  const OutOfDate(this.why, {super.key, this.onRetry});

  final String why;

  /// Null when trying again can't help yet.
  final VoidCallback? onRetry;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    return Container(
      color: colors.surfaceContainerHighest,
      padding: EdgeInsets.symmetric(
        horizontal: pageEdge(context),
        vertical: Space.sm,
      ),
      child: Row(
        children: [
          Expanded(
            child: Text(
              'Out of date: $why',
              style: TextStyle(color: colors.onSurfaceVariant),
            ),
          ),
          if (onRetry != null)
            TextButton(onPressed: onRetry, child: const Text('Try again')),
        ],
      ),
    );
  }
}
