import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/status_label.dart';
import '../../../core/tokens.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../data/instance_availability.dart';
import '../data/instance_view.dart';
import '../providers/instance_actions.dart';
import 'instance_action_buttons.dart';
import 'instance_status.dart';
import 'project_label.dart';
import 'version_note.dart';

/// Narrow layout: the instances as rows of one box.
class InstanceRows extends StatelessWidget {
  const InstanceRows({super.key, required this.instances, this.query = ''});

  final List<InstanceSummary> instances;

  /// What they were searched by.
  final String query;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return DecoratedSliver(
      decoration: BoxDecoration(
        color: scheme.surfaceContainer,
        border: Border.all(color: scheme.outlineVariant),
        borderRadius: BorderRadius.circular(Corner.md),
      ),
      sliver: SliverList.separated(
        itemCount: instances.length,
        separatorBuilder: (_, _) => const Divider(),
        itemBuilder: (_, i) =>
            InstanceRow(instance: instances[i], query: query),
      ),
    );
  }
}

/// It has no buttons: those are on the instance's page, so that none is
/// pressed by mistake while scrolling.
class InstanceRow extends ConsumerWidget {
  const InstanceRow({super.key, required this.instance, this.query = ''});

  final InstanceSummary instance;
  final String query;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final availability = availabilityOf(instance, ref.watch(hostsByIdProvider));
    final busy = ref.watch(
      instanceActionsProvider.select((ops) => ops.containsKey(instance.key)),
    );
    final address = instance.addressFor(query);
    return Material(
      type: MaterialType.transparency,
      child: InkWell(
        key: ValueKey('open:${instance.key}'),
        borderRadius: BorderRadius.circular(Corner.md),
        onTap: () => context.go(instancePath(instance.ref)),
        child: Opacity(
          opacity: availability.online ? 1 : offlineOpacity,
          child: Padding(
            padding: const EdgeInsets.symmetric(
              horizontal: Space.lg,
              vertical: Space.md,
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: Space.xs,
              children: [
                Row(
                  spacing: Space.md,
                  children: [
                    Expanded(
                      child: Align(
                        alignment: Alignment.centerLeft,
                        child: NameWithProject(
                          name: Text(
                            instance.name,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: codeStyle.copyWith(
                              fontSize: FontSizes.body,
                              fontWeight: Weights.strong,
                            ),
                          ),
                          project: instance.project,
                        ),
                      ),
                    ),
                    if (busy)
                      BusyMark(instance.key)
                    else
                      EndOfRow(
                        InstanceStatus(
                          instance: instance,
                          availability: availability,
                        ),
                      ),
                  ],
                ),
                VersionNote(instance),
                DefaultTextStyle.merge(
                  style: TextStyle(
                    color: Theme.of(context).colorScheme.onSurfaceVariant,
                  ),
                  child: Wrap(
                    spacing: Space.md,
                    children: [
                      Text(instance.hostName),
                      Text(kindLabel(instance.kind)),
                      if (address != null)
                        Text(
                          [
                            address.network.address,
                            if (address.found) address.network.nic,
                            if (address.more.isNotEmpty)
                              '+${address.more.length}',
                          ].join(' '),
                          style: codeStyle,
                        ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
