import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' show HostSummary;
import '../../../core/api.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../hosts/data/host_view.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../../shell_layout/widgets/shell_layout.dart';
import '../data/instance_view.dart';
import '../../transfers/widgets/import_dialog.dart';
import '../providers/instances_provider.dart';
import '../providers/selection_provider.dart';
import 'bulk_bar.dart';
import 'instance_filters_bar.dart';
import 'instance_row.dart';
import 'instance_table.dart';

/// All instances on all hosts: filters, then a table (wide) or rows (narrow).
class InstancesPage extends ConsumerWidget {
  const InstancesPage({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final instances = ref.watch(instancesProvider);
    final filter = ref.watch(instanceFilterProvider);
    final order = ref.watch(instanceOrderProvider);
    final wide = isWide(context);
    final all = instances.value ?? const [];
    final shown = sortInstances(
      all.where(filter.matches),
      wide ? order.by : InstanceSort.name,
      descending: wide && order.descending,
    );
    final edge = pageEdge(context);
    final page = EdgeInsets.fromLTRB(edge, 0, edge, edge);
    final online = [
      for (final host
          in ref.watch(hostsProvider).value ?? const <HostSummary>[])
        if (host.isOnline) host,
    ];
    final import = online.isEmpty
        ? null
        : () => showDialog<void>(
            context: context,
            builder: (_) => ImportDialog(online),
          );
    final selecting = ref.watch(selectionProvider).isNotEmpty;
    final list = CustomScrollView(
      slivers: [
        SliverToBoxAdapter(
          child: PageHeader(
            title: 'Instances',
            note: !instances.hasValue
                ? null
                : shown.length == all.length
                ? '${all.length}'
                : '${shown.length} of ${all.length}',
            actions: [
              // Without its word on a phone, where the title would not fit.
              if (wide)
                OutlinedButton.icon(
                  key: const ValueKey('import'),
                  onPressed: import,
                  icon: const Icon(Icons.upload_outlined),
                  label: const Text('Import'),
                )
              else
                IconButton.outlined(
                  key: const ValueKey('import'),
                  tooltip: 'Import',
                  onPressed: import,
                  icon: const Icon(Icons.upload_outlined),
                ),
              FilledButton.icon(
                key: const ValueKey('create'),
                onPressed: () => context.go('/create'),
                icon: const Icon(Icons.add),
                label: const Text('Create'),
              ),
            ],
          ),
        ),
        SliverPadding(
          padding: EdgeInsets.fromLTRB(edge, 0, edge, Space.md),
          sliver: SliverToBoxAdapter(
            child: InstanceFiltersBar(
              statuses: {for (final i in all) i.status}.toList(),
            ),
          ),
        ),
        if (selecting && wide)
          // Stays in sight while the list scrolls below it.
          PinnedHeaderSliver(
            child: ColoredBox(
              color: Theme.of(context).colorScheme.surface,
              child: Padding(
                padding: EdgeInsets.fromLTRB(edge, 0, edge, Space.md),
                child: const BulkBar(),
              ),
            ),
          ),
        switch (instances) {
          AsyncValue(hasValue: true) when shown.isEmpty => _middle(
            Column(
              mainAxisSize: MainAxisSize.min,
              spacing: Space.md,
              children: [
                Text(all.isEmpty ? 'No instances yet.' : 'Nothing matches.'),
                if (!filter.isEmpty)
                  OutlinedButton(
                    key: const ValueKey('clear-filters'),
                    onPressed: () => ref
                        .read(instanceFilterProvider.notifier)
                        .set(const InstanceFilter()),
                    child: const Text('Clear filters'),
                  ),
              ],
            ),
          ),
          AsyncValue(hasValue: true) => SliverPadding(
            padding: page,
            sliver: wide
                ? SliverToBoxAdapter(
                    child: InstanceTable(instances: shown, query: filter.query),
                  )
                : InstanceRows(instances: shown, query: filter.query),
          ),
          AsyncValue(:final error?) => _middle(
            Text("Couldn't load instances: ${errorMessage(error)}"),
          ),
          _ => _middle(const CircularProgressIndicator()),
        },
      ],
    );
    return PopScope(
      canPop: !selecting,
      onPopInvokedWithResult: (popped, _) {
        if (!popped) ref.read(selectionProvider.notifier).clear();
      },
      // Below the list on a phone, so that the rows stay where they are.
      child: Column(
        children: [
          Expanded(child: list),
          if (selecting && !wide) const BulkBar(),
        ],
      ),
    );
  }

  static Widget _middle(Widget child) => SliverFillRemaining(
    hasScrollBody: false,
    child: Center(
      child: Padding(padding: const EdgeInsets.all(Space.lg), child: child),
    ),
  );
}
