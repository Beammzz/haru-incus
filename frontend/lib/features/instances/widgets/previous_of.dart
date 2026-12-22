import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' show InstanceSummary;

/// Under the name of a version an update or rollback kept.
class PreviousOf extends StatelessWidget {
  const PreviousOf(this.instance, {super.key});

  final InstanceSummary instance;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Text(
      'Previous version of ${instance.previousOf}',
      style: theme.textTheme.bodySmall?.copyWith(
        color: theme.colorScheme.onSurfaceVariant,
      ),
    );
  }
}
