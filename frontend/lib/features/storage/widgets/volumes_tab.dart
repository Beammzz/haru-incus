import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/app_messenger.dart';
import '../../../core/confirm_name_dialog.dart';
import '../../../core/format.dart';
import '../../../core/section.dart';
import '../../../core/tokens.dart';
import '../../../core/usage_bar.dart';
import '../../instances/data/instance_view.dart';
import '../../projects/providers/projects_provider.dart';
import '../../shell_layout/widgets/host_list_page.dart';
import '../data/storage_view.dart';
import '../providers/iso_jobs.dart';
import '../providers/volume_actions.dart';
import 'attach_dialog.dart';
import 'edit_volume_dialogs.dart';
import 'isos_tab.dart' show ejectIso;

/// Shown once one is outside of `default`.
const projectColumn = ListedColumn('Project');

List<ListedColumn> volumeColumns({required bool projects}) => [
  const ListedColumn('Name', mono: true),
  const ListedColumn('Host'),
  if (projects) projectColumn,
  const ListedColumn('Pool', mono: true),
  const ListedColumn('Kind'),
  const ListedColumn('Size limit'),
  const ListedColumn('Used by', mono: true),
];

/// The filesystem and block volumes, in the order of their rows.
List<(HostSummary, Volume)> volumesOf(List<(HostSummary, HostStorage)> said) =>
    [
      for (final (host, storage) in said)
        for (final v in storage.volumes)
          if (v.kind != StoredKind.iso) (host, v),
    ];

List<ListedRow> volumeRows(
  List<(HostSummary, Volume)> volumes, {
  required bool projects,
}) => [
  for (final (host, v) in volumes)
    (
      id: 'volume:${host.id}/${v.key}',
      cells: [
        v.name,
        host.name,
        if (projects) v.inProject,
        v.pool,
        storedKindLabel(v.kind),
        formatLimit(v.size),
        v.usedByText,
      ],
    ),
];

/// Each pool with how full it is.
class Pools extends StatelessWidget {
  const Pools(this.said, {super.key});

  final List<(HostSummary, HostStorage)> said;

  @override
  Widget build(BuildContext context) => Section(
    title: 'Pools',
    children: [
      for (final (host, storage) in said)
        for (final pool in storage.pools)
          Column(
            key: ValueKey('pool:${host.id}/${pool.name}'),
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: Space.xs,
            children: [
              Text('${host.name} · ${pool.name}', style: codeStyle),
              _fill(pool, '${host.name} · ${pool.name}'),
            ],
          ),
    ],
  );

  static Widget _fill(Pool pool, String of) {
    final used = pool.used;
    final total = pool.total;
    final known = used != null && total != null && total > 0;
    return UsageRow(
      label: pool.driver,
      value: known ? '${formatBytes(used)} of ${formatBytes(total)}' : '—',
      part: known ? used / total : null,
      barLabel: of,
    );
  }
}

/// What can be done with one volume or ISO. What can't work is off, and says why.
class VolumeMenu extends ConsumerWidget {
  const VolumeMenu({
    super.key,
    required this.host,
    required this.volume,
    required this.instances,
  });

  final HostSummary host;
  final Volume volume;

  /// All of every host; null until they are read.
  final List<InstanceSummary>? instances;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final here = [
      for (final i in instances ?? const <InstanceSummary>[])
        if (i.hostId == host.id && !i.stale) i,
    ];
    // Those of a separate project have only its volumes, all others those of
    // `default`. Asked only where there is such an instance.
    final known = here.any((i) => i.inProject != defaultProject)
        ? ref.watch(projectsProvider(host.id)).value
        : null;
    bool canUse(InstanceSummary i) =>
        i.inProject == volume.inProject ||
        volume.inProject == defaultProject &&
            (known ?? const []).any(
              (p) => p.name == i.inProject && !p.separate,
            );
    final near = here.where(canUse).toList();
    bool has(InstanceSummary i) => volume.usedIn.any(
      (user) => user.project == i.inProject && user.name == i.name,
    );
    final used = volume.usedIn.isNotEmpty || volume.profiles.isNotEmpty;
    final block = volume.kind == StoredKind.block;
    final iso = volume.kind == StoredKind.iso;
    final ejecting = ref.watch(ejectingIsosProvider);
    // Only a VM takes a disk or an ISO, and an ISO once.
    final takers = [
      for (final i in near)
        if (volume.kind == StoredKind.filesystem || i.kind == Kind.vm)
          if (!iso || !has(i)) i,
    ];
    final noAttach = instances == null
        ? "The instances aren't loaded"
        : block && used
        ? 'A block volume goes to one VM at a time'
        : takers.isNotEmpty
        ? null
        : volume.kind == StoredKind.filesystem
        ? 'No instance on this host'
        : iso && near.any((i) => i.kind == Kind.vm)
        ? 'No other VM on this host'
        : 'No VM on this host';
    // Incus refuses to rename what a running one has.
    final running = [
      for (final i in here)
        if (!i.isStopped && has(i)) nameInProject(i.inProject, i.name),
    ];
    PopupMenuItem<VoidCallback> item(
      String name,
      String label,
      VoidCallback run, {
      String? off,
      String? of,
    }) => rowAction(
      context,
      of == null ? '$name-volume' : '$name-volume:$of',
      label,
      run,
      off: off,
    );
    PopupMenuItem<VoidCallback> eject(InstanceUser user) {
      final name = nameInProject(user.project, user.name);
      return item(
        'eject',
        'Eject from $name',
        () => ejectIso(context, ref, host, volume, user),
        of: name,
        off:
            ejecting.contains((
              instance: (
                hostId: host.id,
                project: user.project,
                name: user.name,
              ),
              pool: volume.pool,
              iso: volume.name,
            ))
            ? 'Ejecting…'
            : null,
      );
    }

    void show(Widget dialog) =>
        showDialog<void>(context: context, builder: (_) => dialog);
    return PopupMenuButton<VoidCallback>(
      key: ValueKey('more-volume:${host.id}/${volume.key}'),
      tooltip: 'Actions for ${volume.name}',
      // Over the sidebar too: a press there closes it.
      useRootNavigator: true,
      onSelected: (run) => run(),
      itemBuilder: (_) => [
        item(
          'attach',
          'Attach',
          () => show(
            AttachDialog(hostId: host.id, volume: volume, instances: takers),
          ),
          off: noAttach,
        ),
        if (iso)
          for (final user in volume.usedIn) eject(user)
        else
          item(
            'resize',
            'Change size',
            () => show(ResizeVolumeDialog(hostId: host.id, volume: volume)),
          ),
        item(
          'rename',
          'Rename',
          () => show(RenameVolumeDialog(hostId: host.id, volume: volume)),
          off: running.isEmpty
              ? null
              : '${running.join(', ')} ${running.length == 1 ? 'is' : 'are'} '
                    'running',
        ),
        item(
          'delete',
          'Delete',
          () => _delete(context, ref),
          off: used ? 'Used by ${volume.usedByText}' : null,
        ),
      ],
    );
  }

  Future<void> _delete(BuildContext context, WidgetRef ref) async {
    // The row may be gone before the job ends.
    final actions = ref.read(volumeActionsProvider);
    final say = failureSayer(context);
    final (hostId, pool, name) = (host.id, volume.pool, volume.name);
    final project = volume.queryProject;
    final of = project == null ? '' : ', in the project $project';
    final sure = await showDialog<bool>(
      context: context,
      builder: (_) => ConfirmNameDialog(
        name: name,
        action: 'Delete',
        text: [
          if (volume.kind == StoredKind.iso)
            'This deletes the ISO $name of the pool $pool on ${host.name}$of. '
                "It can't be undone."
          else
            'This deletes the volume $name of the pool $pool on ${host.name}$of, '
                "and all that is in it. It can't be undone.",
        ],
      ),
    );
    if (sure != true) return;
    try {
      await actions.run(
        hostId,
        (storage) => storage.deleteVolume(
          host: hostId,
          pool: pool,
          name: name,
          project: project,
        ),
      );
    } on Object catch (error) {
      say("Couldn't delete $name: ${errorMessage(error)}");
    }
  }
}
