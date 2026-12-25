import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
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
    // Cleared from elsewhere.
    ref.listen(instanceFilterProvider, (_, next) {
      if (_search.text != next.query) _search.text = next.query;
    });
    final hosts = ref.watch(hostsProvider).value ?? const [];
    final statuses = {...widget.statuses, ?filter.status}.toList()..sort();
    final search = TextField(
      controller: _search,
      decoration: const InputDecoration(
        hintText: 'Search name, host, IP or image',
        prefixIcon: Icon(Icons.search),
      ),
      onChanged: (text) => _set(query: text),
    );
    final choices = [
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
    ];
    if (isWide(context)) {
      return Row(
        spacing: Space.sm,
        children: [
          Expanded(child: search),
          for (final choice in choices)
            SizedBox(width: _choiceWidth, child: choice),
        ],
      );
    }
    return Column(
      spacing: Space.sm,
      children: [
        search,
        Row(
          spacing: Space.sm,
          children: [for (final choice in choices) Expanded(child: choice)],
        ),
      ],
    );
  }
}

const _choiceWidth = 132.0;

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
    final scheme = Theme.of(context).colorScheme;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: scheme.surfaceContainer,
        border: Border.all(color: scheme.outline),
        borderRadius: BorderRadius.circular(Corner.md),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: Space.sm),
        child: SizedBox(
          height: isDense(context) ? Sizes.controlDense : Sizes.control,
          child: DropdownButtonHideUnderline(
            child: DropdownButton<T>(
              value: value,
              isExpanded: true,
              isDense: true,
              iconSize: Sizes.icon,
              style: Theme.of(context).textTheme.bodyMedium,
              items: [
                for (final entry in items.entries)
                  DropdownMenuItem<T>(
                    value: entry.key,
                    child: Text(
                      entry.value,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
              ],
              onChanged: (v) => onChanged(v as T),
            ),
          ),
        ),
      ),
    );
  }
}
