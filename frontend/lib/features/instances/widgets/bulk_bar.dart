import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' show InstanceSummary;
import '../../../core/confirm.dart';
import '../../../core/confirm_name_dialog.dart';
import '../../../core/tokens.dart';
import '../data/bulk.dart';
import '../data/instance_op.dart';
import '../data/instance_view.dart';
import '../providers/instance_actions.dart';
import '../providers/selection_provider.dart';
import '../../shell_layout/widgets/shell_layout.dart' show isWide;
import 'instance_action_buttons.dart';

/// Over the list while something is selected: what can be done to it, each with
/// how many of the selected ones it is for.
class BulkBar extends ConsumerWidget {
  const BulkBar({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final scheme = Theme.of(context).colorScheme;
    final selected = ref.watch(selectedProvider);
    final count = Text('${selected.length} selected');
    final clear = TextButton(
      key: const ValueKey('bulk-clear'),
      onPressed: ref.read(selectionProvider.notifier).clear,
      child: const Text('Clear'),
    );
    final wide = isWide(context);
    final buttons = [
      for (final op in bulkOps)
        _button(context, ref, op, [
          for (final i in selected)
            if (fits(op, i)) i,
        ], stacked: !wide),
    ];
    if (!wide) {
      return Material(
        key: const ValueKey('bulk-bar'),
        color: scheme.surfaceContainerHighest,
        child: Padding(
          padding: const EdgeInsets.symmetric(vertical: Space.xs),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: Space.lg),
                child: Row(
                  mainAxisAlignment: MainAxisAlignment.spaceBetween,
                  children: [count, clear],
                ),
              ),
              Row(children: [for (final b in buttons) Expanded(child: b)]),
            ],
          ),
        ),
      );
    }
    return Card(
      key: const ValueKey('bulk-bar'),
      color: scheme.surfaceContainerHighest,
      child: Padding(
        padding: const EdgeInsets.symmetric(
          horizontal: Space.md,
          vertical: Space.xs,
        ),
        child: Wrap(
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: Space.xs,
          children: [
            Padding(
              padding: const EdgeInsets.only(right: Space.sm),
              child: count,
            ),
            ...buttons,
            clear,
          ],
        ),
      ),
    );
  }

  Widget _button(
    BuildContext context,
    WidgetRef ref,
    InstanceOp op,
    List<InstanceSummary> on, {
    required bool stacked,
  }) {
    final red = op == InstanceOp.delete
        ? Theme.of(context).colorScheme.error
        : null;
    final run = on.isEmpty ? null : () => _run(context, ref, op, on);
    final key = ValueKey('bulk:${op.name}');
    final icon = Icon(opIcon(op), size: Sizes.icon);
    final label = '${op.label} ${on.length}';
    if (!stacked) {
      return TextButton.icon(
        key: key,
        style: TextButton.styleFrom(foregroundColor: red),
        onPressed: run,
        icon: icon,
        label: Text(label),
      );
    }
    return TextButton(
      key: key,
      style: TextButton.styleFrom(
        foregroundColor: red,
        padding: const EdgeInsets.symmetric(vertical: Space.sm),
      ),
      onPressed: run,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          icon,
          // All six fit, also with large text.
          FittedBox(
            child: Text(
              label,
              style: const TextStyle(fontSize: FontSizes.small),
            ),
          ),
        ],
      ),
    );
  }
}

/// Asks where it should, sends all of them at once, and says how it went.
Future<void> _run(
  BuildContext context,
  WidgetRef ref,
  InstanceOp op,
  List<InstanceSummary> asked,
) async {
  final labels = bulkLabels(asked);
  final names = labels.values.join(', ');
  final bool sure;
  if (op == InstanceOp.stop || op == InstanceOp.restart) {
    sure = await confirm(
      context,
      title:
          '${op.label} ${asked.length} '
          '${asked.length == 1 ? 'instance' : 'instances'}?',
      text: names,
      action: op.label,
    );
  } else if (op == InstanceOp.delete) {
    sure = await _sureToDelete(context, asked, labels);
  } else {
    sure = true;
  }
  if (!sure || !context.mounted) return;
  // Only those that are still in sight, as they are now.
  final ops = ref.read(instanceActionsProvider.notifier);
  final now = [
    for (final i in ref.read(selectedProvider))
      if (labels.containsKey(i.ref) && fits(op, i)) i,
  ];
  final ran = {
    for (final i in asked)
      if (i.mustStopToDelete) i.ref,
  };
  final messenger = ScaffoldMessenger.of(context);
  ref.read(selectionProvider.notifier).clear();
  if (now.isEmpty) return;
  final results = await Future.wait([
    for (final i in now)
      whyNot(
        () => op == InstanceOp.delete
            // One that started while it was asked is not force-stopped.
            ? ops.delete(
                i.ref,
                running: i.mustStopToDelete && ran.contains(i.ref),
              )
            : ops.run(i.ref, op),
      ),
  ]);
  messenger.showSnackBar(
    SnackBar(
      content: Text(
        bulkSummary(op, {
          for (final (n, i) in now.indexed) labels[i.ref]!: results[n],
        }),
      ),
    ),
  );
}

Future<bool> _sureToDelete(
  BuildContext context,
  List<InstanceSummary> asked,
  Map<InstanceRef, String> labels,
) async {
  final running = [
    for (final i in asked)
      if (i.mustStopToDelete) labels[i.ref],
  ];
  return await showDialog<bool>(
        context: context,
        builder: (_) => ConfirmNameDialog(
          name: '${asked.length}',
          action: 'Delete',
          text: [
            'This deletes ${labels.values.join(', ')} and their snapshots. '
                "It can't be undone.",
            if (running.isNotEmpty)
              'Force-stopped first, as they run: ${running.join(', ')}.',
          ],
        ),
      ) ??
      false;
}
