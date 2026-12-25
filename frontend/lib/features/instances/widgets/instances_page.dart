import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/api.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../../shell_layout/widgets/shell_layout.dart';
import '../data/instance_view.dart';
import '../providers/instances_provider.dart';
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
    return CustomScrollView(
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
  }

  static Widget _middle(Widget child) => SliverFillRemaining(
    hasScrollBody: false,
    child: Center(
      child: Padding(padding: const EdgeInsets.all(Space.lg), child: child),
    ),
  );
}
