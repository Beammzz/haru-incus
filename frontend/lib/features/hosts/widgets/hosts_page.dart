import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/status_label.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../../core/usage_bar.dart';
import '../../instances/providers/instances_provider.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../../shell_layout/widgets/shell_layout.dart';
import '../data/host_usage.dart';
import '../data/host_view.dart';
import '../providers/hosts_provider.dart';
import 'add_host_dialog.dart';
import 'host_status.dart';

/// Every host with its status, use, versions and number of instances.
class HostsPage extends ConsumerWidget {
  const HostsPage({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final hosts = ref.watch(hostsProvider);
    final all = hosts.value;
    return CustomScrollView(
      slivers: [
        SliverToBoxAdapter(
          child: PageHeader(
            title: 'Hosts',
            note: all == null ? null : '${all.length}',
            actions: [
              FilledButton.icon(
                onPressed: () => showDialog<void>(
                  context: context,
                  // It shows a command that can't be shown again.
                  barrierDismissible: false,
                  builder: (_) => const AddHostDialog(),
                ),
                icon: const Icon(Icons.add),
                label: const Text('Add host'),
              ),
            ],
          ),
        ),
        switch (hosts) {
          AsyncValue(:final value?) when value.isNotEmpty => SliverPadding(
            padding: EdgeInsets.fromLTRB(
              pageEdge(context),
              0,
              pageEdge(context),
              pageEdge(context),
            ),
            sliver: isWide(context)
                ? SliverToBoxAdapter(child: _HostTable(value))
                : SliverList.separated(
                    itemCount: value.length,
                    separatorBuilder: (_, _) =>
                        const SizedBox(height: Space.md),
                    itemBuilder: (_, i) => _HostCard(value[i]),
                  ),
          ),
          AsyncValue(hasValue: true) => _middle(
            const Text('No hosts yet. Add one.'),
          ),
          AsyncValue(:final error?) => _middle(
            Text("Couldn't load hosts: ${errorMessage(error)}"),
          ),
          _ => _middle(const CircularProgressIndicator()),
        },
      ],
    );
  }

  static Widget _middle(Widget child) =>
      SliverFillRemaining(hasScrollBody: false, child: Center(child: child));
}

/// How many instances [host] has; null while that isn't known.
int? _instances(WidgetRef ref, HostSummary host) => ref.watch(
  instancesProvider.select(
    (list) => list.value?.where((i) => i.hostId == host.id).length,
  ),
);

class _HostTable extends ConsumerWidget {
  const _HostTable(this.hosts);

  final List<HostSummary> hosts;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final all = MediaQuery.sizeOf(context).width >= Widths.allColumns;
    return Card(
      clipBehavior: Clip.antiAlias,
      child: LayoutBuilder(
        builder: (context, box) => SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          child: ConstrainedBox(
            constraints: BoxConstraints(minWidth: box.maxWidth),
            child: DataTable(
              columns: [
                const DataColumn(label: Text('Name')),
                const DataColumn(label: Text('Status')),
                const DataColumn(label: Text('CPU')),
                const DataColumn(label: Text('Memory')),
                const DataColumn(label: Text('Disk')),
                const DataColumn(label: Text('Instances'), numeric: true),
                if (all) ...const [
                  DataColumn(label: Text('Incus')),
                  DataColumn(label: Text('Agent')),
                  DataColumn(label: Text('Arch')),
                ],
              ],
              rows: [
                for (final host in hosts)
                  DataRow(
                    key: ValueKey('host:${host.id}'),
                    cells: [
                      DataCell(
                        ConstrainedBox(
                          constraints: const BoxConstraints(maxWidth: 220),
                          child: Text(
                            host.name,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: codeStyle.copyWith(
                              fontWeight: Weights.strong,
                            ),
                          ),
                        ),
                        onTap: () => context.go(hostPath(host.id)),
                      ),
                      DataCell(
                        Padding(
                          padding: const EdgeInsets.symmetric(
                            vertical: Space.xs,
                          ),
                          child: HostStatusLabel(host),
                        ),
                      ),
                      DataCell(_Cell(host.cpu)),
                      DataCell(_Cell(host.memory)),
                      DataCell(_Cell(host.disk)),
                      DataCell(Text('${_instances(ref, host) ?? '—'}')),
                      if (all) ...[
                        DataCell(Text(host.incusVersion ?? '—')),
                        DataCell(Text(host.agentVersion ?? '—')),
                        DataCell(Text(host.arch ?? '—')),
                      ],
                    ],
                  ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

/// A bar with its percentage; the bytes as a tooltip.
class _Cell extends StatelessWidget {
  const _Cell(this.amount);

  final Amount? amount;

  static const _bar = 64.0;

  @override
  Widget build(BuildContext context) {
    final amount = this.amount;
    if (amount == null) return const Text('—');
    final bar = Row(
      mainAxisSize: MainAxisSize.min,
      spacing: Space.sm,
      children: [
        SizedBox(
          width: _bar,
          child: UsageBar(amount.part, label: amount.label),
        ),
        Text(amount.percent),
      ],
    );
    final of = amount.of;
    return of == null ? bar : Tooltip(message: of, child: bar);
  }
}

class _HostCard extends ConsumerWidget {
  const _HostCard(this.host);

  final HostSummary host;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final count = _instances(ref, host);
    return Card(
      clipBehavior: Clip.antiAlias,
      child: InkWell(
        key: ValueKey('host:${host.id}'),
        onTap: () => context.go(hostPath(host.id)),
        child: Padding(
          padding: const EdgeInsets.all(Space.lg),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: Space.md,
            children: [
              Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: Space.md,
                children: [
                  Expanded(
                    child: Text(
                      host.name,
                      style: codeStyle.copyWith(
                        fontSize: FontSizes.body,
                        fontWeight: Weights.strong,
                      ),
                    ),
                  ),
                  EndOfRow(HostStatusLabel(host)),
                ],
              ),
              for (final amount in host.usage)
                UsageRow(
                  label: amount.label,
                  value: amount.text,
                  part: amount.part,
                ),
              Text(
                [
                  if (count != null)
                    count == 1 ? '1 instance' : '$count instances',
                  'Incus ${host.incusVersion ?? '—'}',
                  'Agent ${host.agentVersion ?? '—'}',
                ].join(' · '),
                style: TextStyle(
                  color: Theme.of(context).colorScheme.onSurfaceVariant,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
