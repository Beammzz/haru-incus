import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../shell_layout/widgets/host_list_page.dart';
import '../providers/networks_provider.dart';
import 'network_dialog.dart';
import 'network_page_parts.dart';

/// The networks of every host: `/networks?host=`.
class NetworksPage extends ConsumerWidget {
  const NetworksPage({super.key, this.hostId});

  /// The `host` of the URL.
  final String? hostId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final hosts = ref.watch(hostsProvider);
    final picked = pickHosts(hosts.value ?? const [], hostId);
    final reads = [
      for (final host in picked.online)
        (host: host, state: ref.watch(networksProvider(host.id))),
    ];
    final networks = [
      for (final (:host, :state) in reads)
        for (final n in state.value ?? const <Network>[]) (host, n),
    ];
    // Where one can be made: asked, and answered.
    final answered = [
      for (final (:host, :state) in reads)
        if (state.hasValue) host,
    ];
    return HostListPage<List<Network>>(
      title: 'Networks',
      actions: [
        if (answered.isNotEmpty)
          FilledButton(
            key: const ValueKey('create-network'),
            onPressed: () => showDialog<void>(
              context: context,
              builder: (_) => NetworkDialog.create(answered),
            ),
            child: const Text('Create network'),
          ),
      ],
      hosts: hosts,
      wanted: hostId,
      reads: reads,
      onHost: (host) => context.go(networksPath(host: host)),
      onRetry: (host) => ref.invalidate(networksProvider(host)),
      onRetryHosts: () => ref.invalidate(hostsProvider),
      list: networks.isEmpty
          ? null
          : ListedRows(
              columns: networkColumns,
              rows: networkRows(networks),
              menu: (i) =>
                  NetworkMenu(host: networks[i].$1, network: networks[i].$2),
            ),
      empty: 'No networks yet.',
    );
  }
}
