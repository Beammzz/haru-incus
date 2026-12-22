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

/// Narrow layout: one card per instance instead of a table row.
class InstanceCard extends ConsumerWidget {
  const InstanceCard({super.key, required this.instance});

  final InstanceSummary instance;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final availability = availabilityOf(instance, ref.watch(hostsByIdProvider));
    final theme = Theme.of(context);
    final muted = theme.colorScheme.onSurfaceVariant;
    final details = [
      instance.hostName,
      kindLabel(instance.kind),
      ...instance.ipv4,
    ].join(' · ');
    return Card(
      clipBehavior: Clip.antiAlias,
      child: InkWell(
        key: ValueKey('open:${instance.key}'),
        onTap: () => context.go(instancePath(instance.ref)),
        child: Opacity(
          opacity: availability.online ? 1 : 0.6,
          child: Padding(
            padding: const EdgeInsets.fromLTRB(16, 12, 4, 12),
            child: Row(
              children: [
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(instance.name, style: theme.textTheme.titleMedium),
                      if (instance.previousOf != null) PreviousOf(instance),
                      const SizedBox(height: 4),
                      Text(details, style: TextStyle(color: muted)),
                      if (instance.image != null)
                        Text(
                          instance.image!,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(color: muted),
                        ),
                      const SizedBox(height: 8),
                      InstanceStatus(
                        instance: instance,
                        availability: availability,
                      ),
                    ],
                  ),
                ),
                InstanceActionButtons(
                  instance: instance,
                  enabled: availability.online,
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
