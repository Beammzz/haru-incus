import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' show InstanceSummary;
import '../../../core/api.dart';
import '../../../core/confirm.dart';
import '../../../core/jobs.dart';
import '../data/instance_op.dart';
import '../data/instance_view.dart';
import '../providers/instance_actions.dart';

/// Stop and restart when running, else start. The instance's own page adds
/// delete, and force stop unless it is stopped. While an action runs, a
/// spinner takes their place until its job ends.
class InstanceActionButtons extends ConsumerWidget {
  const InstanceActionButtons({
    super.key,
    required this.instance,
    required this.enabled,
    this.full = false,
    this.onDelete,
  });

  final InstanceSummary instance;

  /// False when the host is not online.
  final bool enabled;

  /// On the instance's own page: force stop and delete too.
  final bool full;

  /// Null while it can't be deleted yet. Only used with [full].
  final VoidCallback? onDelete;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final key = instance.key;
    final busy = ref.watch(
      instanceActionsProvider.select((running) => running.containsKey(key)),
    );
    if (busy) {
      return Padding(
        padding: const EdgeInsets.all(12),
        child: SizedBox.square(
          key: ValueKey('busy:$key'),
          dimension: 20,
          child: const CircularProgressIndicator(strokeWidth: 2),
        ),
      );
    }
    final ops = instance.isRunning
        ? [InstanceOp.stop, InstanceOp.restart, if (full) InstanceOp.forceStop]
        : [
            InstanceOp.start,
            if (full && !instance.isStopped) InstanceOp.forceStop,
          ];
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        for (final op in ops)
          IconButton(
            key: ValueKey('${op.name}:$key'),
            tooltip: op.label,
            icon: Icon(_icon(op)),
            onPressed: enabled ? () => _run(context, ref, op) : null,
          ),
        if (full)
          IconButton(
            key: ValueKey('delete:$key'),
            tooltip: InstanceOp.delete.label,
            icon: const Icon(Icons.delete_outline),
            onPressed: enabled ? onDelete : null,
          ),
      ],
    );
  }

  Future<void> _run(BuildContext context, WidgetRef ref, InstanceOp op) async {
    if (op == InstanceOp.forceStop) {
      final sure = await confirm(
        context,
        title: 'Force stop ${instance.name}?',
        text: "It's like pulling the plug: unsaved data can be lost.",
        action: op.label,
      );
      if (!sure || !context.mounted) return;
    }
    final ops = ref.read(instanceActionsProvider.notifier);
    await runOp(context, op, instance.name, () => ops.run(instance.ref, op));
  }

  static IconData _icon(InstanceOp op) => switch (op) {
    InstanceOp.start => Icons.play_arrow,
    InstanceOp.restart => Icons.restart_alt,
    InstanceOp.forceStop => Icons.power_off_outlined,
    _ => Icons.stop,
  };
}

/// Runs [body], says why in a snack bar if it fails or the instance is busy,
/// and returns whether it was done.
Future<bool> runOp(
  BuildContext context,
  InstanceOp op,
  String name,
  Future<bool> Function() body,
) async {
  final messenger = ScaffoldMessenger.of(context);
  String why;
  try {
    if (await body()) return true;
    why = 'something else is running on it; try again';
  } on Object catch (error) {
    why = switch (error) {
      ActionFailed() || ActionOutcomeUnknown() => error.toString(),
      _ => errorMessage(error),
    };
  }
  messenger.showSnackBar(SnackBar(content: Text('${op.label} $name: $why')));
  return false;
}
