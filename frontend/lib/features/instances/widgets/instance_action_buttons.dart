import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' as api;
import '../../../core/api.dart';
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

  final api.InstanceSummary instance;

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
    final actions = instance.isRunning
        ? const [api.Action.stop, api.Action.restart]
        : const [api.Action.start];
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        for (final action in actions)
          IconButton(
            key: ValueKey('${action.value}:$key'),
            tooltip: _label(action),
            icon: Icon(_icon(action)),
            onPressed: enabled ? () => _run(context, ref, action) : null,
          ),
      ],
    );
  }

  Future<void> _run(
    BuildContext context,
    WidgetRef ref,
    api.Action action,
  ) async {
    final messenger = ScaffoldMessenger.of(context);
    try {
      await ref.read(instanceActionsProvider.notifier).run(instance, action);
    } on Object catch (error) {
      final why = switch (error) {
        ActionFailed(:final message) => message,
        ActionOutcomeUnknown() => error.toString(),
        _ => errorMessage(error),
      };
      messenger.showSnackBar(
        SnackBar(content: Text('${_label(action)} ${instance.name}: $why')),
      );
    }
  }

  static String _label(api.Action action) => switch (action) {
    api.Action.start => 'Start',
    api.Action.stop => 'Stop',
    api.Action.restart => 'Restart',
  };

  static IconData _icon(api.Action action) => switch (action) {
    api.Action.start => Icons.play_arrow,
    api.Action.stop => Icons.stop,
    api.Action.restart => Icons.restart_alt,
  };
}
