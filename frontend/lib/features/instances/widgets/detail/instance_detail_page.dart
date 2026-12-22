import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart' show InstanceSummary;
import '../../../../core/api.dart';
import '../../../hosts/providers/hosts_provider.dart';
import '../../data/instance_availability.dart';
import '../../data/instance_op.dart';
import '../../data/instance_view.dart';
import '../../providers/instance_actions.dart';
import '../../providers/instance_detail_provider.dart';
import '../../providers/instances_provider.dart';
import '../instance_action_buttons.dart';
import '../instance_status.dart';
import 'delete_dialog.dart';
import 'overview_tab.dart';

/// One instance: `/hosts/:h/instances/:n`.
class InstanceDetailPage extends ConsumerWidget {
  const InstanceDetailPage({super.key, required this.instance, this.tab});

  final InstanceRef instance;

  /// The `tab` of the URL.
  final String? tab;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final state = ref.watch(instanceDetailProvider(instance));
    // The list knows it even when its host is offline.
    final listed = ref.watch(
      instancesProvider.select(
        (list) => list.value?.where((i) => i.ref == instance).firstOrNull,
      ),
    );
    final summary = listed ?? state.detail?.summary;
    if (state.gone) return const _Gone();

    final availability = summary == null
        ? const Availability(online: true)
        : availabilityOf(summary, ref.watch(hostsByIdProvider));
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _Header(
          instance: instance,
          summary: summary,
          availability: availability,
          onDelete: state.detail == null
              ? null
              : () => _delete(context, ref, state.detail!.ephemeral),
        ),
        if (state.detail != null &&
            (!availability.online || state.error != null))
          _Notice(
            availability.online
                ? 'Out of date: ${errorMessage(state.error!)}'
                : 'Out of date: the host is not online.',
          ),
        Expanded(child: _body(state, availability)),
      ],
    );
  }

  Widget _body(DetailState state, Availability availability) {
    return OverviewTab(
      instance: instance,
      state: state,
      online: availability.online,
    );
  }

  Future<void> _delete(
    BuildContext context,
    WidgetRef ref,
    bool ephemeral,
  ) async {
    bool isRunning() =>
        ref
            .read(instancesProvider)
            .value
            ?.where((i) => i.ref == instance)
            .firstOrNull
            ?.isRunning ??
        ref.read(instanceDetailProvider(instance)).detail?.summary.isRunning ??
        false;
    final ops = ref.read(instanceActionsProvider.notifier);
    final router = GoRouter.of(context);
    final running = isRunning();
    final sure = await showDialog<bool>(
      context: context,
      builder: (_) =>
          DeleteInstanceDialog(name: instance.name, running: running),
    );
    if (sure != true || !context.mounted) return;
    final deleted = await runOp(
      context,
      InstanceOp.delete,
      instance.name,
      () => ops.delete(instance, running: running, ephemeral: ephemeral),
    );
    // Unless they went somewhere else meanwhile.
    if (deleted && context.mounted) router.go('/instances');
  }
}

class _Header extends StatelessWidget {
  const _Header({
    required this.instance,
    required this.summary,
    required this.availability,
    required this.onDelete,
  });

  final InstanceRef instance;
  final InstanceSummary? summary;
  final Availability availability;
  final VoidCallback? onDelete;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final summary = this.summary;
    return Padding(
      padding: const EdgeInsets.fromLTRB(8, 12, 16, 8),
      child: Wrap(
        alignment: WrapAlignment.spaceBetween,
        crossAxisAlignment: WrapCrossAlignment.center,
        spacing: 16,
        children: [
          Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              IconButton(
                key: const ValueKey('back'),
                tooltip: 'All instances',
                icon: const Icon(Icons.arrow_back),
                onPressed: () => context.go('/instances'),
              ),
              const SizedBox(width: 4),
              Flexible(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      instance.name,
                      style: theme.textTheme.headlineSmall,
                      overflow: TextOverflow.ellipsis,
                    ),
                    if (summary != null)
                      Text(
                        '${summary.hostName} · ${kindLabel(summary.kind)}',
                        style: TextStyle(
                          color: theme.colorScheme.onSurfaceVariant,
                        ),
                      ),
                  ],
                ),
              ),
              if (summary != null) ...[
                const SizedBox(width: 20),
                Flexible(
                  child: InstanceStatus(
                    instance: summary,
                    availability: availability,
                  ),
                ),
              ],
            ],
          ),
          if (summary != null)
            InstanceActionButtons(
              instance: summary,
              enabled: availability.online,
              full: true,
              onDelete: onDelete,
            ),
        ],
      ),
    );
  }
}

class _Notice extends StatelessWidget {
  const _Notice(this.text);

  final String text;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    return Container(
      color: colors.surfaceContainerHighest,
      padding: const EdgeInsets.symmetric(horizontal: 24, vertical: 8),
      child: Text(text, style: TextStyle(color: colors.onSurfaceVariant)),
    );
  }
}

class _Gone extends StatelessWidget {
  const _Gone();

  @override
  Widget build(BuildContext context) => Center(
    child: Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        const Text('This instance no longer exists.'),
        const SizedBox(height: 12),
        FilledButton.tonal(
          onPressed: () => context.go('/instances'),
          child: const Text('Back to instances'),
        ),
      ],
    ),
  );
}
