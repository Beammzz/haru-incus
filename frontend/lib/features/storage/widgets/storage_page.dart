import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/format.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../instances/providers/instances_provider.dart';
import '../../shell_layout/widgets/host_list_page.dart';
import '../../shell_layout/widgets/route_tabs.dart';
import '../data/storage_view.dart';
import '../providers/storage_provider.dart';
import 'new_volume_dialog.dart';
import 'volumes_tab.dart';

/// Volumes, ISOs and buckets of every host: `/storage?tab=&host=`.
class StoragePage extends ConsumerWidget {
  const StoragePage({super.key, this.tab, this.hostId});

  /// The `tab` of the URL; anything unknown is Volumes.
  final String? tab;

  /// The `host` of the URL.
  final String? hostId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final tab = pageTab(StorageTab.values, this.tab);
    final hosts = ref.watch(hostsProvider);
    final picked = pickHosts(hosts.value ?? const [], hostId);
    final reads = [
      for (final host in picked.online)
        (host: host, state: ref.watch(storageProvider(host.id))),
    ];
    final said = [
      for (final (:host, :state) in reads)
        if (state.value case final storage?) (host, storage),
    ];
    final volumes = volumesOf(said);
    // Where one can be made: asked, answered, and with a pool.
    final withPools = [
      for (final (host, storage) in said)
        if (storage.pools.isNotEmpty) (host, storage),
    ];
    // Who could get one; only the Volumes tab asks.
    final instances = tab == StorageTab.volumes
        ? ref.watch(instancesProvider).value
        : null;
    final (columns, rows) = switch (tab) {
      StorageTab.volumes => (volumeColumns, volumeRows(volumes)),
      StorageTab.isos => (_isoColumns, _isos(said)),
      StorageTab.buckets => (_bucketColumns, _buckets(said)),
    };
    return HostListPage<HostStorage>(
      title: 'Storage',
      actions: [
        if (tab == StorageTab.volumes && withPools.isNotEmpty)
          FilledButton(
            key: const ValueKey('create-volume'),
            onPressed: () => showDialog<void>(
              context: context,
              builder: (_) => NewVolumeDialog(withPools),
            ),
            child: const Text('Create volume'),
          ),
      ],
      hosts: hosts,
      wanted: hostId,
      reads: reads,
      onHost: (host) => context.go(storagePath(tab: tab, host: host)),
      onRetry: (host) => ref.invalidate(storageProvider(host)),
      onRetryHosts: () => ref.invalidate(hostsProvider),
      tabs: RouteTabs(
        labels: [for (final tab in StorageTab.values) tab.label],
        selected: tab.index,
        onSelect: (index) => context.go(
          storagePath(tab: StorageTab.values[index], host: picked.chosen),
        ),
      ),
      above: tab == StorageTab.volumes && withPools.isNotEmpty
          ? Pools(withPools)
          : null,
      list: rows.isEmpty
          ? null
          : ListedRows(
              columns: columns,
              rows: rows,
              menu: tab != StorageTab.volumes
                  ? null
                  : (i) => VolumeMenu(
                      host: volumes[i].$1,
                      volume: volumes[i].$2,
                      instances: instances,
                    ),
            ),
      empty: 'No ${tab == StorageTab.isos ? 'ISOs' : tab.name} yet.',
    );
  }
}

typedef _Said = List<(HostSummary, HostStorage)>;

const _name = (title: 'Name', mono: true);
const _host = (title: 'Host', mono: false);
const _pool = (title: 'Pool', mono: true);
const _limit = (title: 'Size limit', mono: false);
const _used = (title: 'Used by', mono: true);

const _isoColumns = [_name, _host, _pool, (title: 'Size', mono: false), _used];
const _bucketColumns = [
  _name,
  _host,
  _pool,
  _limit,
  (title: 'Keys', mono: false),
  (title: 'Address', mono: true),
];

List<ListedRow> _isos(_Said said) => [
  for (final (host, storage) in said)
    for (final v in storage.volumes)
      if (v.kind == StoredKind.iso)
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

List<ListedRow> _buckets(_Said said) => [
  for (final (host, storage) in said)
    for (final b in storage.buckets)
      (
        id: 'bucket:${host.id}/${b.pool}/${b.name}',
        cells: [
          b.name,
          host.name,
          b.pool,
          formatLimit(b.size),
          '${b.keys}',
          b.url ?? '—',
        ],
      ),
];
