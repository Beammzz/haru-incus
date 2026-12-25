import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/format.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../shell_layout/widgets/host_list_page.dart';
import '../providers/networks_provider.dart';

/// The networks of every host: `/networks?host=`.
class NetworksPage extends ConsumerWidget {
  const NetworksPage({super.key, this.hostId});

  /// The `host` of the URL.
  final String? hostId;

  static const _columns = [
    (title: 'Name', mono: true),
    (title: 'Host', mono: false),
    (title: 'Type', mono: false),
    (title: 'IPv4', mono: true),
    (title: 'IPv6', mono: true),
    (title: 'Managed', mono: false),
    (title: 'Used by', mono: true),
  ];

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final hosts = ref.watch(hostsProvider);
    final picked = pickHosts(hosts.value ?? const [], hostId);
    final reads = [
      for (final host in picked.online)
        (host: host, state: ref.watch(networksProvider(host.id))),
    ];
    final rows = [
      for (final (:host, :state) in reads)
        for (final n in state.value ?? const <Network>[])
          (
            id: 'network:${host.id}/${n.name}',
            cells: [
              n.name,
              host.name,
              n.kind,
              // Incus doesn't say how one that it doesn't manage is set up.
              (n.managed ? n.ipv4.address : null) ?? '—',
              (n.managed ? n.ipv6.address : null) ?? '—',
              n.managed ? 'Yes' : 'No',
              usedBy(n.instances, n.profiles),
            ],
          ),
    ];
    return HostListPage<List<Network>>(
      title: 'Networks',
      hosts: hosts,
      wanted: hostId,
      reads: reads,
      onHost: (host) => context.go(networksPath(host: host)),
      onRetry: (host) => ref.invalidate(networksProvider(host)),
      onRetryHosts: () => ref.invalidate(hostsProvider),
      list: rows.isEmpty ? null : ListedRows(columns: _columns, rows: rows),
      empty: 'No networks yet.',
    );
  }
}
