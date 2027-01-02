import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' show Kind, InstanceSummary;
import '../../../core/api.dart';
import '../../../core/confirm.dart';
import '../../../core/jobs.dart';
import '../../../core/tokens.dart';
import '../../rdp/widgets/rdp_dialog.dart';
import '../../shell_layout/widgets/shell_layout.dart' show isWide;
import '../../transfers/widgets/instance_menu.dart';
import '../data/instance_op.dart';
import '../data/instance_view.dart';
import '../providers/instance_actions.dart';
import '../providers/pins_provider.dart';
import 'rebuild_dialog.dart';

/// While something runs on the instance [instanceKey].
class BusyMark extends StatelessWidget {
  const BusyMark(this.instanceKey, {super.key});

  final String instanceKey;

  @override
  Widget build(BuildContext context) => SizedBox.square(
    key: ValueKey('busy:$instanceKey'),
    dimension: Sizes.iconSmall,
    child: const CircularProgressIndicator(
      strokeWidth: 2,
      semanticsLabel: 'Something is running on it',
    ),
  );
}

/// Those that are a single press.
List<InstanceOp> _mainOps(InstanceSummary instance) => instance.isRunning
    ? const [InstanceOp.stop, InstanceOp.restart]
    : instance.isPaused
    ? const [InstanceOp.resume, InstanceOp.stop]
    : const [InstanceOp.start];

IconData opIcon(InstanceOp op) => switch (op) {
  InstanceOp.start || InstanceOp.resume => Icons.play_arrow,
  InstanceOp.pause => Icons.pause,
  InstanceOp.restart => Icons.restart_alt,
  InstanceOp.forceStop => Icons.bolt,
  InstanceOp.delete => Icons.delete_outline,
  InstanceOp.rebuild => Icons.cached,
  _ => Icons.stop,
};

Future<void> _run(
  BuildContext context,
  WidgetRef ref,
  InstanceSummary instance,
  InstanceOp op,
) async {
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

Future<void> _rebuild(
  BuildContext context,
  WidgetRef ref,
  InstanceSummary instance,
) async {
  final from = await showDialog<RebuildFrom>(
    context: context,
    builder: (_) => RebuildDialog(instance),
  );
  if (from == null || !context.mounted) return;
  final ops = ref.read(instanceActionsProvider.notifier);
  await runOp(
    context,
    InstanceOp.rebuild,
    instance.name,
    () => ops.rebuild(instance.ref, alias: from.alias, local: from.local),
  );
}

/// In a table: stop and restart when running, resume and stop when paused, else
/// start. While an action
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
        padding: const EdgeInsets.all(Space.sm),
        child: BusyMark(key),
      );
    }
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        for (final op in _mainOps(instance))
          IconButton(
            key: ValueKey('${op.name}:$key'),
            tooltip: op.label,
            icon: Icon(opIcon(op)),
            onPressed: enabled ? () => _run(context, ref, instance, op) : null,
          ),
      ],
    );
  }
}

/// On the instance's own page: the same with their names, and a menu with the
/// rest. On a narrow screen only the first is a button.
class InstancePageActions extends ConsumerWidget {
  const InstancePageActions({
    super.key,
    required this.instance,
    required this.enabled,
    required this.onDelete,
    required this.onPublish,
  });

  final InstanceSummary instance;

  /// False when the host is not online.
  final bool enabled;

  /// Null while it can't be deleted yet.
  final VoidCallback? onDelete;
  final VoidCallback onPublish;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final wide = isWide(context);
    final key = instance.key;
    final busy = ref.watch(
      instanceActionsProvider.select((running) => running.containsKey(key)),
    );
    final main = _mainOps(instance);
    final buttons = wide ? main : main.take(1);
    final pinned = wide && ref.watch(pinsProvider).contains(instance.ref);
    PopupMenuItem<VoidCallback> item(
      String name,
      IconData icon,
      String label,
      VoidCallback? run, [
      String? why,
    ]) => PopupMenuItem(
      key: ValueKey('$name:$key'),
      value: run,
      enabled: run != null,
      child: Row(
        spacing: Space.md,
        children: [
          Icon(icon, size: Sizes.icon),
          Flexible(
            child: why == null
                ? Text(label)
                : Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(label),
                      Text(why, style: Theme.of(context).textTheme.bodySmall),
                    ],
                  ),
          ),
        ],
      ),
    );
    VoidCallback? start(InstanceOp op) =>
        enabled && !busy ? () => _run(context, ref, instance, op) : null;
    // An OCI container has Update.
    final rebuildable =
        instance.kind != Kind.oci &&
        instance.previousOf == null &&
        instance.newFor == null;
    // Here, not in the menu's builder: it watches what the entries need.
    final transfers = transferEntries(
      context,
      ref,
      instance,
      online: enabled,
      busy: busy,
    );
    return Row(
      mainAxisSize: MainAxisSize.min,
      spacing: Space.sm,
      children: [
        if (busy)
          Padding(padding: const EdgeInsets.all(Space.sm), child: BusyMark(key))
        else
          for (final op in buttons)
            if (!wide)
              IconButton.outlined(
                key: ValueKey('${op.name}:$key'),
                tooltip: op.label,
                icon: Icon(opIcon(op)),
                onPressed: start(op),
              )
            else if (op == InstanceOp.start || op == InstanceOp.resume)
              FilledButton.icon(
                key: ValueKey('${op.name}:$key'),
                icon: Icon(opIcon(op)),
                label: Text(op.label),
                onPressed: start(op),
              )
            else
              OutlinedButton.icon(
                key: ValueKey('${op.name}:$key'),
                icon: Icon(opIcon(op)),
                label: Text(op.label),
                onPressed: start(op),
              ),
        if (wide && instance.isRunning)
          OutlinedButton.icon(
            key: ValueKey('rdp:$key'),
            icon: const Icon(Icons.desktop_windows_outlined),
            label: const Text('RDP'),
            onPressed: () =>
                showRdpDialog(context, instance: instance, hostOnline: enabled),
          ),
        PopupMenuButton<VoidCallback>(
          key: ValueKey('more:$key'),
          tooltip: 'More actions',
          // Over the sidebar too: a press there closes it.
          useRootNavigator: true,
          onSelected: (run) => run(),
          itemBuilder: (_) => [
            if (!(wide && instance.isRunning))
              item(
                'rdp',
                Icons.desktop_windows_outlined,
                'RDP',
                () => showRdpDialog(
                  context,
                  instance: instance,
                  hostOnline: enabled,
                ),
              ),
            if (wide)
              item(
                'pin',
                pinned ? Icons.push_pin : Icons.push_pin_outlined,
                pinned ? 'Unpin from sidebar' : 'Pin to sidebar',
                () => ref.read(pinsProvider.notifier).toggle(instance.ref),
              ),
            for (final op in main.skip(buttons.length))
              item(op.name, opIcon(op), op.label, start(op)),
            if (instance.isRunning)
              item(
                InstanceOp.pause.name,
                opIcon(InstanceOp.pause),
                InstanceOp.pause.label,
                start(InstanceOp.pause),
              ),
            if (!instance.isStopped)
              item(
                InstanceOp.forceStop.name,
                opIcon(InstanceOp.forceStop),
                InstanceOp.forceStop.label,
                start(InstanceOp.forceStop),
              ),
            item(
              'publish',
              Icons.album_outlined,
              'Publish as image',
              enabled && !busy ? onPublish : null,
            ),
            if (rebuildable)
              item(
                InstanceOp.rebuild.name,
                opIcon(InstanceOp.rebuild),
                InstanceOp.rebuild.label,
                enabled && !busy && !instance.isPaused
                    ? () => _rebuild(context, ref, instance)
                    : null,
                instance.isPaused ? 'Resume it first' : null,
              ),
            for (final entry in transfers)
              item(entry.name, entry.icon, entry.label, entry.run, entry.why),
            item(
              InstanceOp.delete.name,
              Icons.delete_outline,
              InstanceOp.delete.label,
              enabled && !busy ? onDelete : null,
            ),
          ],
        ),
      ],
    );
  }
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
  final why = await whyNot(body);
  if (why == null) return true;
  messenger.showSnackBar(SnackBar(content: Text('${op.label} $name: $why')));
  return false;
}

/// Runs [body]; null if it was done, else the reason.
Future<String?> whyNot(Future<bool> Function() body) async {
  try {
    if (await body()) return null;
    return 'something else is running on it; try again';
  } on Object catch (error) {
    return switch (error) {
      ActionFailed() || ActionOutcomeUnknown() => error.toString(),
      _ => errorMessage(error),
    };
  }
}
