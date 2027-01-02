import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart' show Kind, InstanceSummary;
import '../../../../core/section.dart';
import '../../data/instance_op.dart';
import '../../data/instance_view.dart';
import '../../data/version_question.dart';
import '../../providers/instances_provider.dart';
import 'swap.dart';

/// The way back after a rebuild: roll back, or restore if this is the kept
/// system. An OCI container has its `ImageCard`.
class PreviousCard extends ConsumerWidget {
  const PreviousCard({super.key, required this.instance, required this.state});

  final InstanceSummary instance;
  final SwapState state;

  /// Whether there is a way back to show, or a swap under way.
  static bool isNeeded(InstanceSummary instance, SwapState state) =>
      instance.kind != Kind.oci &&
      (state.kept ||
          state.swap != null ||
          instance.previousOf != null ||
          instance.newFor == instance.name);

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final InstanceSummary(:name, :previousOf, :newFor) = instance;
    final (kept: _, :swap, :busy, :blocked) = state;
    // Marked for itself: a rebuild is under way, or was cut short.
    final unfinished = newFor == name;
    Widget button(String key, String label, Question Function() question) =>
        Align(
          alignment: AlignmentDirectional.centerStart,
          child: OutlinedButton(
            key: ValueKey(key),
            onPressed: blocked == null && !busy
                ? () => askToSwap(context, ref, InstanceOp.rollback, question())
                : null,
            child: Text(label),
          ),
        );
    return Section(
      title: 'Previous system',
      children: [
        // The marks change under way, so they say nothing until the end.
        if (swap != null)
          Text(swapText(swap))
        else ...[
          if (previousOf != null) ...[
            Text('This is $previousOf from before its last rebuild.'),
            button(
              'restore',
              'Restore as $previousOf',
              () =>
                  restoreQuestion(ref.read(instancesProvider).value!, instance),
            ),
          ] else if (unfinished) ...[
            const Text('A rebuild is running, or was cut short.'),
            button(
              'rollback',
              'Roll back',
              () => finishQuestion(instance.ref, 'rebuild'),
            ),
          ] else ...[
            Text(
              '$name-old has the files and snapshots from before the last '
              'rebuild. Delete it when you need the space.',
            ),
            button(
              'rollback',
              'Roll back',
              () => rollBackQuestion(instance.ref),
            ),
          ],
          if (blocked != null)
            Text(
              blocked,
              style: TextStyle(
                color: Theme.of(context).colorScheme.onSurfaceVariant,
              ),
            ),
        ],
      ],
    );
  }
}
