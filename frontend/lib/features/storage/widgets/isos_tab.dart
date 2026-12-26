import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/app_messenger.dart';
import '../../../core/confirm.dart';
import '../../../core/format.dart';
import '../../../core/section.dart';
import '../../../core/tokens.dart';
import '../../instances/data/instance_view.dart';
import '../../instances/widgets/detail/volumes_card.dart' show volumeDevices;
import '../../shell_layout/widgets/host_list_page.dart';
import '../../tasks/providers/tasks_provider.dart';
import '../data/storage_view.dart';
import '../providers/iso_jobs.dart';
import '../providers/volume_actions.dart';
import 'volumes_tab.dart' show projectColumn;

List<ListedColumn> isoColumns({required bool projects}) => [
  const ListedColumn('Name', mono: true),
  const ListedColumn('Host'),
  if (projects) projectColumn,
  const ListedColumn('Pool', mono: true),
  const ListedColumn('Size'),
  const ListedColumn('Used by', mono: true),
];

/// The ISOs, in the order of their rows.
List<(HostSummary, Volume)> isosOf(List<(HostSummary, HostStorage)> said) => [
  for (final (host, storage) in said)
    for (final v in storage.volumes)
      if (v.kind == StoredKind.iso) (host, v),
];

List<ListedRow> isoRows(
  List<(HostSummary, Volume)> isos, {
  required bool projects,
}) => [
  for (final (host, v) in isos)
    (
      id: 'volume:${host.id}/${v.key}',
      cells: [
        v.name,
        host.name,
        if (projects) v.inProject,
        v.pool,
        // Not a limit: an ISO is as large as its file, if Incus says.
        v.size == null ? '—' : formatBytes(v.size!),
        v.usedByText,
      ],
    ),
];

/// Takes [iso] out of [user], by the names its devices have there. Asks
/// first.
Future<void> ejectIso(
  BuildContext context,
  WidgetRef ref,
  HostSummary host,
  Volume iso,
  InstanceUser user,
) async {
  // The row may be gone before the job ends.
  final actions = ref.read(volumeActionsProvider);
  final api = ref.read(apiProvider);
  final ejecting = ref.read(ejectingIsosProvider.notifier);
  final at = (hostId: host.id, project: user.project, name: user.name);
  final instance = nameInProject(user.project, user.name);
  final IsoIn it = (instance: at, pool: iso.pool, iso: iso.name);
  final messenger = ScaffoldMessenger.of(context);
  final sayFailed = failureSayer(context);
  void say(String text) =>
      messenger.showSnackBar(SnackBar(content: Text(text)));
  final sure = await confirm(
    context,
    title: 'Eject ${iso.name}?',
    text: 'Eject ${iso.name} from $instance? The ISO stays on the host.',
    action: 'Eject',
  );
  if (!sure) return;
  var running = false;
  ejecting.started(it);
  try {
    final detail = await api.instances.getInstance(
      host: host.id,
      name: at.name,
      project: at.queryProject,
    );
    final devices = [
      for (final d in volumeDevices(detail))
        if (d.pool == iso.pool && d.source == iso.name) d,
    ];
    running = detail.summary.isRunning;
    final profile = devices.map((d) => d.profile).nonNulls.firstOrNull;
    final own = [
      for (final d in devices)
        if (d.profile == null) d,
    ];
    if (own.isEmpty) {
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
          name: at.name,
          project: at.queryProject,
          device: device.device,
        ),
      );
    }
    if (profile != null) {
      say('$instance still has ${iso.name} from profile $profile.');
    }
  } on Object catch (error) {
    final why = ejectError(error, instance: instance, running: running);
    sayFailed("Couldn't eject ${iso.name}: $why");
  } finally {
    ejecting.ended(it);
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
  @override
  Widget build(BuildContext context) {
    // Those seen running here: an older failure is only in Tasks.
    final seen = ref.watch(seenIsoJobsProvider);
    final shown = <Task>[];
    for (final task
        in ref.watch(tasksProvider).value?.tasks ?? const <Task>[]) {
      if (task.kind != 'iso.download' && task.kind != 'iso.import') continue;
      if (task.state == TaskState.running) seen.add(task.id);
      if (task.state == TaskState.success) seen.remove(task.id);
      if (widget.hostId != null && task.hostId != widget.hostId) continue;
      if (seen.contains(task.id)) shown.add(task);
    }
    if (shown.isEmpty) return const SizedBox.shrink();
    return Section(
      title: 'Being added',
      rows: true,
      children: [for (final task in shown) _row(seen, task)],
    );
  }

  Widget _row(Set<String> seen, Task task) {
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
              onPressed: () => setState(() => seen.remove(task.id)),
            ),
        ],
      ),
    );
  }
}
