import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/format.dart';
import '../../../core/section.dart';
import '../../../core/tag.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../hosts/data/host_view.dart';
import '../../instances/widgets/detail/out_of_date.dart';
import '../providers/generations_provider.dart';
import '../providers/updates_provider.dart';
import 'host_cleanup.dart';
import 'host_update_card.dart';
import 'rollback_dialog.dart';

/// The Updates tab of one host: what can be updated, as on `/updates`, and the
/// generations to go back to.
class HostUpdatesTab extends ConsumerWidget {
  const HostUpdatesTab({super.key, required this.host});

  final HostSummary host;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final updates = ref.watch(updatesProvider);
    final overview = updates.value;
    final summary = overview?.hosts
        .where((h) => h.hostId == host.id)
        .firstOrNull;
    final retry = ref.read(updatesProvider.notifier).refresh;
    // Not a lazy list: the card out of sight would forget its open log.
    return SingleChildScrollView(
      padding: EdgeInsets.all(pageEdge(context)),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: Space.md,
        children: [
          if (overview != null && updates.hasError)
            OutOfDate(errorMessage(updates.error!), onRetry: retry),
          if (summary != null)
            HostUpdateCard(summary)
          else if (overview != null)
            const Text('No update status for this host yet.')
          else if (updates.hasError) ...[
            Text("Couldn't load updates: ${errorMessage(updates.error!)}"),
            Center(
              child: TextButton(
                onPressed: retry,
                child: const Text('Try again'),
              ),
            ),
          ] else
            const LinearProgressIndicator(),
          _Generations(
            host: host,
            update: summary,
            rollout: overview?.activeRollout != null,
          ),
          if (summary != null && summary.configured && host.isOnline)
            HostCleanupSection(
              host: summary,
              blocked:
                  overview?.activeRollout != null || summary.activeRun != null,
            ),
        ],
      ),
    );
  }
}

class _Generations extends ConsumerStatefulWidget {
  const _Generations({
    required this.host,
    required this.update,
    required this.rollout,
  });

  final HostSummary host;

  /// Null while unknown: there is nothing to roll back with then.
  final HostUpdateSummary? update;

  /// Whether "Update all" runs.
  final bool rollout;

  @override
  ConsumerState<_Generations> createState() => _GenerationsState();
}

class _GenerationsState extends ConsumerState<_Generations> {
  /// How many of the newest show at first; a host can have hundreds.
  static const _few = 10;

  bool _all = false;

  Future<void> _rollBack(HostGeneration generation) => showDialog<void>(
    context: context,
    builder: (_) =>
        RollbackDialog(host: widget.update!, generation: generation),
  );

  @override
  Widget build(BuildContext context) => Section(
    key: const ValueKey('generations'),
    title: 'Generations',
    children: _content(),
  );

  List<Widget> _content() {
    if (!widget.host.isOnline) {
      return const [
        Text('The host is not online. Its generations show when it is back.'),
      ];
    }
    final provider = generationsProvider(widget.host.id);
    final read = ref.watch(provider);
    final error = read.error;
    // Also after a rollback: the older system can have an older agent.
    if (error != null && errorCode(error) == 'agent_too_old') {
      return const [Text('Its agent is too old to list generations.')];
    }
    final list = read.value;
    if (list == null) {
      return [
        if (error == null)
          const LinearProgressIndicator()
        else ...[
          Text("Couldn't load generations: ${errorMessage(error)}"),
          Center(
            child: TextButton(
              onPressed: () => ref.invalidate(provider),
              child: const Text('Try again'),
            ),
          ),
        ],
      ];
    }
    final update = widget.update;
    final canRollBack = update != null && update.configured;
    final blocked = widget.rollout
        ? 'Wait until “Update all” is done.'
        : update?.activeRun != null
        ? 'Wait until the current run is done.'
        : null;
    return [
      if (error != null)
        OutOfDate(errorMessage(error), onRetry: () => ref.invalidate(provider)),
      if (list.isEmpty) const Text('No NixOS generations on this host.'),
      if (canRollBack && blocked != null && list.any((g) => !g.current))
        Text(
          blocked,
          style: TextStyle(
            color: Theme.of(context).colorScheme.onSurfaceVariant,
          ),
        ),
      for (final (index, generation) in list.indexed)
        // The current and booted ones are never folded away.
        if (_all || index < _few || generation.current || generation.booted)
          _Generation(
            generation,
            key: ValueKey('generation:${generation.number}'),
            onRollBack: !canRollBack || generation.current
                ? null
                : (enabled: blocked == null, run: () => _rollBack(generation)),
          ),
      if (!_all && list.length > _few)
        Center(
          child: TextButton(
            onPressed: () => setState(() => _all = true),
            child: Text('Show all ${list.length}'),
          ),
        ),
    ];
  }
}

class _Generation extends StatelessWidget {
  const _Generation(this.generation, {super.key, required this.onRollBack});

  final HostGeneration generation;

  /// Null where there is no button.
  final ({bool enabled, VoidCallback run})? onRollBack;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final version = generation.nixosVersion;
    return Row(
      spacing: Space.md,
      children: [
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Wrap(
                spacing: Space.sm,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  Text('Generation ${generation.number}'),
                  for (final (label, shown) in [
                    ('Current', generation.current),
                    ('Booted', generation.booted),
                  ])
                    if (shown)
                      Tag(
                        label,
                        tone: generation.current
                            ? TagTone.accent
                            : TagTone.plain,
                      ),
                ],
              ),
              Text(
                [
                  formatDate(generation.createdAt),
                  if (version != null) 'NixOS $version',
                ].join(' · '),
                style: theme.textTheme.bodySmall?.copyWith(
                  color: theme.colorScheme.onSurfaceVariant,
                ),
              ),
            ],
          ),
        ),
        if (onRollBack case final rollBack?)
          OutlinedButton(
            key: ValueKey('rollback:${generation.number}'),
            onPressed: rollBack.enabled ? rollBack.run : null,
            child: const Text('Roll back'),
          ),
      ],
    );
  }
}
