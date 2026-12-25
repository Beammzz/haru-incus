import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/confirm_name_dialog.dart';
import '../../../core/format.dart';
import '../../../core/section.dart';
import '../../../core/tokens.dart';
import '../../../core/usage_bar.dart';
import '../../instances/data/instance_view.dart';
import '../../shell_layout/widgets/host_list_page.dart';
import '../data/storage_view.dart';
import '../providers/iso_jobs.dart';
import '../providers/volume_actions.dart';
import 'attach_dialog.dart';
import 'edit_volume_dialogs.dart';
import 'isos_tab.dart' show ejectIso;

const volumeColumns = [
  (title: 'Name', mono: true),
  (title: 'Host', mono: false),
  (title: 'Pool', mono: true),
  (title: 'Kind', mono: false),
  (title: 'Size limit', mono: false),
  (title: 'Used by', mono: true),
];

/// The filesystem and block volumes, in the order of their rows.
List<(HostSummary, Volume)> volumesOf(List<(HostSummary, HostStorage)> said) =>
    [
      for (final (host, storage) in said)
        for (final v in storage.volumes)
          if (v.kind != StoredKind.iso) (host, v),
    ];

List<ListedRow> volumeRows(List<(HostSummary, Volume)> volumes) => [
  for (final (host, v) in volumes)
    (
      id: 'volume:${host.id}/${v.pool}/${v.name}',
      cells: [
        v.name,
        host.name,
        v.pool,
        storedKindLabel(v.kind),
        formatLimit(v.size),
        usedBy(v.instances, v.profiles),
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
    final used = [...volume.instances, ...volume.profiles].isNotEmpty;
    final block = volume.kind == StoredKind.block;
    final iso = volume.kind == StoredKind.iso;
    final ejecting = ref.watch(ejectingIsosProvider);
    // Only a VM takes a disk or an ISO, and an ISO once.
    final takers = [
      for (final i in here)
        if (volume.kind == StoredKind.filesystem || i.kind == Kind.vm)
          if (!iso || !volume.instances.contains(i.name)) i,
    ];
    final noAttach = instances == null
        ? "The instances aren't loaded"
        : block && used
        ? 'A block volume goes to one VM at a time'
        : takers.isNotEmpty
        ? null
        : volume.kind == StoredKind.filesystem
        ? 'No instance on this host'
        : iso && here.any((i) => i.kind == Kind.vm)
        ? 'No other VM on this host'
        : 'No VM on this host';
    // Incus refuses to rename what a running one has.
    final running = [
      for (final i in here)
        if (!i.isStopped && volume.instances.contains(i.name)) i.name,
    ];
    PopupMenuItem<VoidCallback> item(
      String name,
      String label,
      VoidCallback run, {
      String? off,
      String? of,
    }) => PopupMenuItem(
      key: ValueKey(of == null ? '$name-volume' : '$name-volume:$of'),
      value: run,
      enabled: off == null,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(label),
          if (off != null)
            Text(off, style: Theme.of(context).textTheme.bodySmall),
        ],
      ),
    );
    void show(Widget dialog) =>
        showDialog<void>(context: context, builder: (_) => dialog);
    return PopupMenuButton<VoidCallback>(
      key: ValueKey('more-volume:${host.id}/${volume.pool}/${volume.name}'),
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
          for (final name in volume.instances)
            item(
              'eject',
              'Eject from $name',
              () => ejectIso(context, ref, host, volume, name),
              of: name,
              off:
                  ejecting.contains((
                    hostId: host.id,
                    instance: name,
                    pool: volume.pool,
                    iso: volume.name,
                  ))
                  ? 'Ejecting…'
                  : null,
            )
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
          off: used
              ? 'Used by ${usedBy(volume.instances, volume.profiles)}'
              : null,
        ),
      ],
    );
  }

  Future<void> _delete(BuildContext context, WidgetRef ref) async {
    // The row may be gone before the job ends.
    final actions = ref.read(volumeActionsProvider);
    final messenger = ScaffoldMessenger.of(context);
    final (hostId, pool, name) = (host.id, volume.pool, volume.name);
    final sure = await showDialog<bool>(
      context: context,
      builder: (_) => ConfirmNameDialog(
        name: name,
        action: 'Delete',
        text: [
          if (volume.kind == StoredKind.iso)
            'This deletes the ISO $name of the pool $pool on ${host.name}. '
                "It can't be undone."
          else
            'This deletes the volume $name of the pool $pool on ${host.name}, '
                "and all that is in it. It can't be undone.",
        ],
      ),
    );
    if (sure != true) return;
    try {
      await actions.run(
        hostId,
        (storage) => storage.deleteVolume(host: hostId, pool: pool, name: name),
      );
    } on Object catch (error) {
      messenger.showSnackBar(
        SnackBar(
          content: Text("Couldn't delete $name: ${errorMessage(error)}"),
        ),
      );
    }
  }
}
