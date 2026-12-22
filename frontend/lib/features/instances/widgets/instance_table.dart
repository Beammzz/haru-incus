import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../data/instance_availability.dart';
import '../data/instance_view.dart';
import 'instance_action_buttons.dart';
import 'instance_status.dart';
import 'previous_of.dart';

/// Wide layout: one row per instance. Rows of hosts that are not online are
/// dimmed and their actions disabled.
class InstanceTable extends ConsumerWidget {
  const InstanceTable({super.key, required this.instances});

  final List<InstanceSummary> instances;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final hosts = ref.watch(hostsByIdProvider);
    return LayoutBuilder(
      builder: (context, constraints) => SingleChildScrollView(
        padding: const EdgeInsets.fromLTRB(24, 0, 24, 24),
        child: Card(
          clipBehavior: Clip.antiAlias,
          child: SingleChildScrollView(
            scrollDirection: Axis.horizontal,
            child: ConstrainedBox(
              constraints: BoxConstraints(minWidth: constraints.maxWidth - 48),
              child: DataTable(
                columnSpacing: 28,
                horizontalMargin: 16,
                columns: const [
                  DataColumn(label: Text('Name')),
                  DataColumn(label: Text('Host')),
                  DataColumn(label: Text('Type')),
                  DataColumn(label: Text('Status')),
                  DataColumn(label: Text('IPv4')),
                  DataColumn(label: Text('Image')),
                  DataColumn(label: SizedBox.shrink()),
                ],
                rows: [
                  for (final instance in instances)
                    _row(
                      instance,
                      availabilityOf(instance, hosts),
                      () => context.go(instancePath(instance.ref)),
                    ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }

  DataRow _row(
    InstanceSummary instance,
    Availability availability,
    VoidCallback open,
  ) {
    Widget dim(Widget child) =>
        availability.online ? child : Opacity(opacity: 0.55, child: child);
    return DataRow(
      key: ValueKey(instance.key),
      cells: [
        DataCell(
          dim(
            Column(
              key: ValueKey('open:${instance.key}'),
              mainAxisAlignment: MainAxisAlignment.center,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  instance.name,
                  style: const TextStyle(fontWeight: FontWeight.w500),
                ),
                if (instance.previousOf != null) PreviousOf(instance),
              ],
            ),
          ),
          onTap: open,
        ),
        DataCell(dim(Text(instance.hostName))),
        DataCell(dim(Text(kindLabel(instance.kind)))),
        DataCell(
          dim(InstanceStatus(instance: instance, availability: availability)),
        ),
        DataCell(
          dim(
            instance.ipv4.isEmpty
                ? const Text('—')
                : Text(instance.ipv4.join('\n')),
          ),
        ),
        DataCell(
          dim(
            ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 220),
              child: Text(
                instance.image ?? '—',
                overflow: TextOverflow.ellipsis,
              ),
            ),
          ),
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
