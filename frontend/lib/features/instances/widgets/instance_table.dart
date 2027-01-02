import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/tokens.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../data/instance_availability.dart';
import '../data/instance_view.dart';
import '../providers/instances_provider.dart';
import '../providers/selection_provider.dart';
import 'instance_action_buttons.dart';
import 'instance_status.dart';
import 'project_label.dart';
import 'version_note.dart';

/// Wide layout: one row per instance; a press on a column's name sorts by it.
/// Rows of hosts that are not online are dimmed and their actions disabled.
class InstanceTable extends ConsumerWidget {
  const InstanceTable({super.key, required this.instances, this.query = ''});

  /// In the order to show them.
  final List<InstanceSummary> instances;

  /// What they were searched by.
  final String query;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final hosts = ref.watch(hostsByIdProvider);
    final order = ref.watch(instanceOrderProvider);
    final all = MediaQuery.sizeOf(context).width >= Widths.allColumns;
    final columns = [
      for (final column in InstanceSort.values)
        if (column != InstanceSort.image || all) column,
    ];
    final sorted = columns.indexOf(order.by);
    final selection = ref.watch(selectionProvider);
    final select = ref.read(selectionProvider.notifier);
    final selectable = {for (final i in ref.watch(selectableProvider)) i.ref};
    final every =
        selectable.isNotEmpty && selection.length == selectable.length;
    return Card(
      clipBehavior: Clip.antiAlias,
      child: LayoutBuilder(
        builder: (context, box) => SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          child: ConstrainedBox(
            constraints: BoxConstraints(minWidth: box.maxWidth),
            child: DataTable(
              // Closer together, so that the buttons are in sight.
              columnSpacing: all ? null : Space.sm,
              horizontalMargin: all ? null : Space.sm,
              // After the one with the boxes.
              sortColumnIndex: sorted < 0 ? null : sorted + 1,
              sortAscending: !order.descending,
              columns: [
                DataColumn(
                  label: Checkbox(
                    key: const ValueKey('select-all'),
                    semanticLabel: 'Select all',
                    tristate: true,
                    value: every
                        ? true
                        : selection.isEmpty
                        ? false
                        : null,
                    onChanged: selectable.isEmpty
                        ? null
                        : (_) => every
                              ? select.clear()
                              : select.setAll(selectable),
                  ),
                ),
                for (final column in columns)
                  DataColumn(
                    label: Text(_title(column)),
                    onSort: (_, ascending) => ref
                        .read(instanceOrderProvider.notifier)
                        .set(column, descending: !ascending),
                  ),
                const DataColumn(label: SizedBox.shrink()),
              ],
              rows: [
                for (final instance in instances)
                  _row(
                    instance,
                    availabilityOf(instance, hosts),
                    columns,
                    () => context.go(instancePath(instance.ref)),
                    SelectBox(
                      instance,
                      selected: selection.contains(instance.ref),
                      enabled: selectable.contains(instance.ref),
                    ),
                    Theme.of(context).colorScheme.surfaceContainerHighest,
                  ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  static String _title(InstanceSort column) => switch (column) {
    InstanceSort.name => 'Name',
    InstanceSort.host => 'Host',
    InstanceSort.type => 'Type',
    InstanceSort.status => 'Status',
    InstanceSort.ipv4 => 'IPv4',
    InstanceSort.image => 'Image',
  };

  DataRow _row(
    InstanceSummary instance,
    Availability availability,
    List<InstanceSort> columns,
    VoidCallback open,
    SelectBox box,
    Color selectedColor,
  ) {
    Widget dim(Widget child) => Opacity(
      opacity: availability.online ? 1 : offlineOpacity,
      // For cells of two lines.
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: Space.xs),
        child: child,
      ),
    );
    return DataRow(
      key: ValueKey(instance.key),
      selected: box.selected,
      color: WidgetStateProperty.resolveWith(
        (states) =>
            states.contains(WidgetState.selected) ? selectedColor : null,
      ),
      cells: [
        DataCell(box),
        for (final column in columns)
          DataCell(
            dim(switch (column) {
              InstanceSort.name => Column(
                key: ValueKey('open:${instance.key}'),
                mainAxisAlignment: MainAxisAlignment.center,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  NameWithProject(
                    name: _Short(
                      instance.name,
                      style: codeStyle.copyWith(fontWeight: Weights.strong),
                    ),
                    project: instance.project,
                  ),
                  VersionNote(instance),
                ],
              ),
              InstanceSort.host => _Short(instance.hostName),
              InstanceSort.type => Text(kindLabel(instance.kind)),
              InstanceSort.status => InstanceStatus(
                instance: instance,
                availability: availability,
              ),
              InstanceSort.ipv4 => _Addresses(instance, query),
              InstanceSort.image => _Short(
                instance.image ?? '—',
                style: codeStyle,
              ),
            }),
            onTap: column == InstanceSort.name ? open : null,
          ),
        DataCell(
          Align(
            alignment: Alignment.centerRight,
            child: InstanceActionButtons(
              instance: instance,
              enabled: availability.online,
            ),
          ),
        ),
      ],
    );
  }
}

/// Ticks an instance, for what is done to several at once.
class SelectBox extends ConsumerWidget {
  const SelectBox(
    this.instance, {
    super.key,
    required this.selected,
    required this.enabled,
  });

  final InstanceSummary instance;
  final bool selected;
  final bool enabled;

  @override
  Widget build(BuildContext context, WidgetRef ref) => Checkbox(
    key: ValueKey('select:${instance.key}'),
    semanticLabel: 'Select ${instance.name}',
    value: selected,
    onChanged: enabled
        ? (_) => ref.read(selectionProvider.notifier).toggle(instance.ref)
        : null,
  );
}

/// On one line and not too wide; the whole text as a tooltip if it was cut.
class _Short extends StatelessWidget {
  const _Short(this.text, {this.style});

  final String text;
  final TextStyle? style;

  static const _width = 220.0;
  static const _narrow = 112.0;

  /// So many letters fit in [_narrow].
  static const _fits = 14;

  @override
  Widget build(BuildContext context) {
    final all = MediaQuery.sizeOf(context).width >= Widths.allColumns;
    final short = ConstrainedBox(
      constraints: BoxConstraints(maxWidth: all ? _width : _narrow),
      child: Text(
        text,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: style,
      ),
    );
    return text.length <= _fits ? short : Tooltip(message: text, child: short);
  }
}

/// One address, and how many more there are.
class _Addresses extends StatelessWidget {
  const _Addresses(this.instance, this.query);

  final InstanceSummary instance;
  final String query;

  @override
  Widget build(BuildContext context) {
    final shown = instance.addressFor(query);
    if (shown == null) return const Text('—');
    final more = [for (final n in shown.more) '${n.nic} ${n.address}'.trim()];
    final muted = TextStyle(
      color: Theme.of(context).colorScheme.onSurfaceVariant,
    );
    return Row(
      mainAxisSize: MainAxisSize.min,
      spacing: Space.sm,
      children: [
        Text(shown.network.address, style: codeStyle),
        if (shown.found && shown.network.nic.isNotEmpty)
          Text(shown.network.nic, style: codeStyle.merge(muted)),
        if (more.isNotEmpty)
          Tooltip(
            message: more.join('\n'),
            child: Text('+${more.length}', style: muted),
          ),
      ],
    );
  }
}
