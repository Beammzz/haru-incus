import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../shell_layout/widgets/shell_layout.dart';
import '../data/instance_view.dart';
import '../providers/instances_provider.dart';

/// Search plus host, status and type filters.
class InstanceFiltersBar extends ConsumerStatefulWidget {
  const InstanceFiltersBar({super.key, required this.statuses});

  /// The statuses present, to filter by.
  final List<String> statuses;

  @override
  ConsumerState<InstanceFiltersBar> createState() => _InstanceFiltersBarState();
}

class _InstanceFiltersBarState extends ConsumerState<InstanceFiltersBar> {
  late final _search = TextEditingController(
    text: ref.read(instanceFilterProvider).query,
  );

  @override
  void dispose() {
    _search.dispose();
    super.dispose();
  }

  void _set({
    Object? hostId = _keep,
    Object? status = _keep,
    Object? kind = _keep,
    String? query,
  }) {
    final f = ref.read(instanceFilterProvider);
    ref
        .read(instanceFilterProvider.notifier)
        .set(
          InstanceFilter(
            hostId: hostId == _keep ? f.hostId : hostId as String?,
            status: status == _keep ? f.status : status as String?,
            kind: kind == _keep ? f.kind : kind as Kind?,
            query: query ?? f.query,
          ),
        );
  }

  @override
  Widget build(BuildContext context) {
    final filter = ref.watch(instanceFilterProvider);
    final hosts = ref.watch(hostsProvider).value ?? const [];
    final statuses = {...widget.statuses, ?filter.status}.toList()..sort();
    return Wrap(
      spacing: 12,
      runSpacing: 12,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        SizedBox(
          width: isWide(context) ? 260 : double.infinity,
          child: TextField(
            controller: _search,
            decoration: const InputDecoration(
              labelText: 'Search',
              prefixIcon: Icon(Icons.search),
            ),
            onChanged: (text) => _set(query: text),
          ),
        ),
        _Choice<String?>(
          key: const ValueKey('filter-host'),
          value: hosts.any((h) => h.id == filter.hostId) ? filter.hostId : null,
          items: {null: 'All hosts', for (final h in hosts) h.id: h.name},
          onChanged: (id) => _set(hostId: id),
        ),
        _Choice<String?>(
          key: const ValueKey('filter-status'),
          value: filter.status,
          items: {null: 'All statuses', for (final s in statuses) s: s},
          onChanged: (status) => _set(status: status),
        ),
        _Choice<Kind?>(
          key: const ValueKey('filter-type'),
          value: filter.kind,
          items: {
            null: 'All types',
            for (final k in Kind.values) k: kindLabel(k),
          },
          onChanged: (kind) => _set(kind: kind),
        ),
      ],
    );
  }
}

const _keep = Object();

/// A compact outlined dropdown.
class _Choice<T> extends StatelessWidget {
  const _Choice({
    super.key,
    required this.value,
    required this.items,
    required this.onChanged,
  });

  final T value;
  final Map<T, String> items;
  final ValueChanged<T> onChanged;

  @override
  Widget build(BuildContext context) {
    return DecoratedBox(
      decoration: BoxDecoration(
        border: Border.all(color: Theme.of(context).colorScheme.outline),
        borderRadius: BorderRadius.circular(4),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12),
        child: DropdownButtonHideUnderline(
          child: DropdownButton<T>(
            value: value,
            items: [
              for (final entry in items.entries)
                DropdownMenuItem<T>(value: entry.key, child: Text(entry.value)),
            ],
            onChanged: (v) => onChanged(v as T),
          ),
        ),
      ),
    );
  }
}
