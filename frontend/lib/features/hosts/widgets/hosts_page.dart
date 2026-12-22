import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/format.dart';
import '../../../core/status_label.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../../shell_layout/widgets/shell_layout.dart';
import '../data/host_view.dart';
import '../providers/hosts_provider.dart';
import 'add_host_dialog.dart';

/// Every host with its status, arch, Incus and agent version, and last
/// contact.
class HostsPage extends ConsumerWidget {
  const HostsPage({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final hosts = ref.watch(hostsProvider);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        PageHeader(
          title: 'Hosts',
          actions: [
            FilledButton.icon(
              onPressed: () => showDialog<void>(
                context: context,
                builder: (_) => const AddHostDialog(),
              ),
              icon: const Icon(Icons.add),
              label: const Text('Add host'),
            ),
          ],
        ),
        Expanded(
          child: switch (hosts) {
            AsyncValue(:final value?) =>
              value.isEmpty
                  ? const Center(child: Text('No hosts yet. Add one.'))
                  : isWide(context)
                  ? _HostTable(hosts: value)
                  : _HostCards(hosts: value),
            AsyncValue(:final error?) => Center(
              child: Text("Couldn't load hosts: ${errorMessage(error)}"),
            ),
            _ => const Center(child: CircularProgressIndicator()),
          },
        ),
      ],
    );
  }
}

String _lastSeen(HostSummary host) {
  if (host.isOnline) return 'now';
  final seen = host.lastContact;
  return seen == null ? '—' : ago(seen);
}

StatusLabel _status(HostSummary host) => StatusLabel(
  tone: host.statusTone,
  text: host.statusText,
  detail: host.statusMessage,
);

class _HostTable extends StatelessWidget {
  const _HostTable({required this.hosts});

  final List<HostSummary> hosts;

  @override
  Widget build(BuildContext context) {
    return SingleChildScrollView(
      padding: const EdgeInsets.fromLTRB(24, 0, 24, 24),
      child: Card(
        clipBehavior: Clip.antiAlias,
        child: SizedBox(
          width: double.infinity,
          child: DataTable(
            // Fits the narrowest wide layout.
            columnSpacing: 32,
            columns: const [
              DataColumn(label: Text('Name')),
              DataColumn(label: Text('Status')),
              DataColumn(label: Text('Arch')),
              DataColumn(label: Text('Incus')),
              DataColumn(label: Text('Agent')),
              DataColumn(label: Text('Last seen')),
            ],
            rows: [
              for (final host in hosts)
                DataRow(
                  cells: [
                    DataCell(Text(host.name)),
                    DataCell(_status(host)),
                    DataCell(Text(host.arch ?? '—')),
                    DataCell(Text(host.incusVersion ?? '—')),
                    DataCell(Text(host.agentVersion ?? '—')),
                    DataCell(Text(_lastSeen(host))),
                  ],
                ),
            ],
          ),
        ),
      ),
    );
  }
}

class _HostCards extends StatelessWidget {
  const _HostCards({required this.hosts});

  final List<HostSummary> hosts;

  @override
  Widget build(BuildContext context) {
    final muted = Theme.of(context).colorScheme.onSurfaceVariant;
    return ListView.separated(
      padding: const EdgeInsets.fromLTRB(16, 0, 16, 16),
      itemCount: hosts.length,
      separatorBuilder: (_, _) => const SizedBox(height: 8),
      itemBuilder: (context, i) {
        final host = hosts[i];
        return Card(
          child: Padding(
            padding: const EdgeInsets.all(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        host.name,
                        style: Theme.of(context).textTheme.titleMedium,
                      ),
                    ),
                    _status(host),
                  ],
                ),
                const SizedBox(height: 8),
                Text(
                  [
                    host.arch ?? '—',
                    'Incus ${host.incusVersion ?? '—'}',
                    'Agent ${host.agentVersion ?? '—'}',
                    'last seen ${_lastSeen(host)}',
                  ].join(' · '),
                  style: TextStyle(color: muted),
                ),
              ],
            ),
          ),
        );
      },
    );
  }
}
