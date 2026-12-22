import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/api.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../../shell_layout/widgets/shell_layout.dart';
import '../providers/instances_provider.dart';
import 'instance_card.dart';
import 'instance_filters_bar.dart';
import 'instance_table.dart';

/// All instances on all hosts: filters, then a table (wide) or cards (narrow).
class InstancesPage extends ConsumerWidget {
  const InstancesPage({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final instances = ref.watch(instancesProvider);
    final filter = ref.watch(instanceFilterProvider);
    final wide = isWide(context);
    final all = instances.value ?? const [];
    final shown = all.where(filter.matches).toList();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        PageHeader(
          title: 'Instances',
          actions: [
            FilledButton.icon(
              key: const ValueKey('create'),
              onPressed: () => context.go('/create'),
              icon: const Icon(Icons.add),
              label: const Text('Create'),
            ),
          ],
        ),
        Padding(
          padding: EdgeInsets.fromLTRB(wide ? 24 : 16, 0, wide ? 24 : 16, 16),
          child: InstanceFiltersBar(
            statuses: {for (final i in all) i.status}.toList(),
          ),
        ),
        Expanded(
          child: switch (instances) {
            AsyncValue(hasValue: true) when shown.isEmpty => Center(
              child: Text(
                all.isEmpty ? 'No instances yet.' : 'Nothing matches.',
              ),
            ),
            AsyncValue(hasValue: true) =>
              wide
                  ? InstanceTable(instances: shown)
                  : ListView.separated(
                      padding: const EdgeInsets.fromLTRB(16, 0, 16, 16),
                      itemCount: shown.length,
                      separatorBuilder: (_, _) => const SizedBox(height: 8),
                      itemBuilder: (_, i) => InstanceCard(instance: shown[i]),
                    ),
            AsyncValue(:final error?) => Center(
              child: Text("Couldn't load instances: ${errorMessage(error)}"),
            ),
            _ => const Center(child: CircularProgressIndicator()),
          },
        ),
      ],
    );
  }
}
