import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/confirm.dart';
import '../../../core/format.dart';
import '../../../core/section.dart';
import '../../../core/tokens.dart';
import '../../instances/widgets/detail/volumes_card.dart' show volumeDevices;
import '../../shell_layout/widgets/host_list_page.dart';
import '../../tasks/providers/tasks_provider.dart';
import '../providers/volume_actions.dart';

const isoColumns = [
  (title: 'Name', mono: true),
  (title: 'Host', mono: false),
  (title: 'Pool', mono: true),
  (title: 'Size', mono: false),
  (title: 'Used by', mono: true),
];

/// The ISOs, in the order of their rows.
List<(HostSummary, Volume)> isosOf(List<(HostSummary, HostStorage)> said) => [
  for (final (host, storage) in said)
    for (final v in storage.volumes)
      if (v.kind == StoredKind.iso) (host, v),
];

List<ListedRow> isoRows(List<(HostSummary, Volume)> isos) => [
  for (final (host, v) in isos)
    (
      id: 'volume:${host.id}/${v.pool}/${v.name}',
      cells: [
        v.name,
        host.name,
        v.pool,
        // Not a limit: an ISO is as large as its file, if Incus says.
        v.size == null ? '—' : formatBytes(v.size!),
        usedBy(v.instances, v.profiles),
      ],
    ),
];

/// Takes [iso] out of [instance], by the names its devices have there. Asks
/// first.
Future<void> ejectIso(
  BuildContext context,
  WidgetRef ref,
  HostSummary host,
  Volume iso,
  String instance,
) async {
  // The row may be gone before the job ends.
  final actions = ref.read(volumeActionsProvider);
  final api = ref.read(apiProvider);
  final messenger = ScaffoldMessenger.of(context);
  void say(String text) =>
      messenger.showSnackBar(SnackBar(content: Text(text)));
  final sure = await confirm(
    context,
    title: 'Eject ${iso.name}?',
    text: 'Eject ${iso.name} from $instance? The ISO stays on the host.',
    action: 'Eject',
  );
  if (!sure) return;
  try {
    final detail = await api.instances.getInstance(
      host: host.id,
      name: instance,
    );
    final devices = [
      for (final d in volumeDevices(detail))
        if (d.pool == iso.pool && d.source == iso.name) d,
    ];
    final own = [
      for (final d in devices)
        if (d.profile == null) d,
    ];
    if (own.isEmpty) {
      final profile = devices.firstOrNull?.profile;
      return say(
        profile == null
            ? '$instance no longer has ${iso.name}.'
            : '$instance has ${iso.name} from profile $profile, so it '
                  "can't be ejected there.",
      );
    }
    for (final device in own) {
      await actions.run(
        host.id,
        (storage) => storage.detachVolume(
          host: host.id,
          name: instance,
          device: device.device,
        ),
      );
    }
  } on Object catch (error) {
    say("Couldn't eject ${iso.name}: ${errorMessage(error)}");
  }
}

/// The ISOs that hosts are getting just now, from the tasks, so also after a
/// reload. One that ends well goes; one that fails says why until dismissed.
class AddingIsos extends ConsumerStatefulWidget {
  const AddingIsos({super.key, this.hostId});

  /// Only those of this host.
  final String? hostId;

  @override
  ConsumerState<AddingIsos> createState() => _AddingIsosState();
}

class _AddingIsosState extends ConsumerState<AddingIsos> {
  /// Those seen running here: an older failure is only in Tasks.
  final _seen = <String>{};

  @override
  Widget build(BuildContext context) {
    final tasks = ref.watch(tasksProvider).value?.tasks ?? const <Task>[];
    final shown = <Task>[];
    for (final task in tasks) {
      if (task.kind != 'iso.download' && task.kind != 'iso.import') continue;
      if (task.state == TaskState.running) _seen.add(task.id);
      if (task.state == TaskState.success) _seen.remove(task.id);
      if (widget.hostId != null && task.hostId != widget.hostId) continue;
      if (_seen.contains(task.id)) shown.add(task);
    }
    if (shown.isEmpty) return const SizedBox.shrink();
    return Section(
      title: 'Being added',
      rows: true,
      children: [for (final task in shown) _row(task)],
    );
  }

  Widget _row(Task task) {
    final theme = Theme.of(context);
    final running = task.state == TaskState.running;
    // Of a running one: how far it is, once the host has said.
    final message = task.message;
    final state = switch (task.state) {
      TaskState.running when task.kind == 'iso.import' =>
        'Moving into the pool',
      TaskState.running =>
        message == null ? 'Downloading…' : 'Downloading · $message',
      TaskState.failure => 'Failed: ${message ?? 'no reason given'}',
      _ => 'How it ended is unknown',
    };
    return Padding(
      key: ValueKey('adding:${task.id}'),
      padding: const EdgeInsets.fromLTRB(
        Space.lg,
        Space.sm,
        Space.xs,
        Space.sm,
      ),
      child: Row(
        spacing: Space.sm,
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text('${task.target} · ${task.hostName}', style: codeStyle),
                Semantics(
                  liveRegion: !running,
                  child: Text(
                    state,
                    style: TextStyle(
                      color: running
                          ? theme.colorScheme.onSurfaceVariant
                          : theme.colorScheme.error,
                    ),
                  ),
                ),
              ],
            ),
          ),
          if (!running)
            IconButton(
              key: ValueKey('dismiss:${task.id}'),
              tooltip: 'Dismiss',
              icon: const Icon(Icons.close),
              onPressed: () => setState(() => _seen.remove(task.id)),
            ),
        ],
      ),
    );
  }
}
