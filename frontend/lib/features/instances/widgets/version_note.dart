import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' show InstanceSummary;
import '../data/instance_view.dart';
import '../providers/instance_actions.dart';

/// Under the name of an instance that is another version of a container: one an
/// update or rollback kept, or an update's unfinished new one.
class VersionNote extends ConsumerWidget {
  const VersionNote(this.instance, {super.key});

  final InstanceSummary instance;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final swapping = ref.watch(
      instanceActionsProvider.select(
        (ops) => ops[instance.key]?.isSwap ?? false,
      ),
    );
    final InstanceSummary(:name, :previousOf, :newFor) = instance;
    final String note;
    // A swap under way marks the container itself as a version for a while.
    if (previousOf != null && !(previousOf == name && swapping)) {
      note = 'Previous version of $previousOf';
    } else if (newFor != null && newFor != name) {
      note = 'Unfinished new version of $newFor';
    } else {
      return const SizedBox.shrink();
    }
    final theme = Theme.of(context);
    return Text(
      note,
      style: theme.textTheme.bodySmall?.copyWith(
        color: theme.colorScheme.onSurfaceVariant,
      ),
    );
  }
}
