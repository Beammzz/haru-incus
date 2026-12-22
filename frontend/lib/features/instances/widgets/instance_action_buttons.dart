import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' show InstanceSummary;
import '../../../core/api.dart';
import '../../../core/jobs.dart';
import '../data/instance_op.dart';
import '../data/instance_view.dart';
import '../providers/instance_actions.dart';

/// Start (when stopped) or stop and restart (when running). While an action
/// runs, a spinner takes their place until its job ends.
class InstanceActionButtons extends ConsumerWidget {
  const InstanceActionButtons({
    super.key,
    required this.instance,
    required this.enabled,
  });

  final InstanceSummary instance;

  /// False when the host is not online.
  final bool enabled;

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
        ? const [InstanceOp.stop, InstanceOp.restart]
        : const [InstanceOp.start];
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        for (final op in ops)
          IconButton(
            key: ValueKey('${op.name}:$key'),
            tooltip: op.label,
            icon: Icon(_icon(op)),
            onPressed: enabled
                ? () => runOp(
                    context,
                    op,
                    instance.name,
                    () => ref
                        .read(instanceActionsProvider.notifier)
                        .run(instance.ref, op),
                  )
                : null,
          ),
      ],
    );
  }

  static IconData _icon(InstanceOp op) => switch (op) {
    InstanceOp.start => Icons.play_arrow,
    InstanceOp.restart => Icons.restart_alt,
    _ => Icons.stop,
  };
}

/// Runs [body], says why in a snack bar if it fails, and returns whether it
/// was done.
Future<bool> runOp(
  BuildContext context,
  InstanceOp op,
  String name,
  Future<bool> Function() body,
) async {
  final messenger = ScaffoldMessenger.of(context);
  try {
    return await body();
  } on Object catch (error) {
    final why = switch (error) {
      ActionFailed() || ActionOutcomeUnknown() => error.toString(),
      _ => errorMessage(error),
    };
    messenger.showSnackBar(SnackBar(content: Text('${op.label} $name: $why')));
    return false;
  }
}
