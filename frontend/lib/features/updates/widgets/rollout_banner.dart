import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/tokens.dart';

/// How "Update all" is getting on, or where and why the last one stopped.
/// Nothing when there is none, it worked, or the host it stopped at has been
/// updated since (or is gone).
class RolloutBanner extends StatelessWidget {
  const RolloutBanner(this.overview, {super.key});

  final UpdatesOverview overview;

  @override
  Widget build(BuildContext context) {
    final rollout = overview.activeRollout ?? overview.lastRollout;
    if (rollout == null || rollout.hostIds.isEmpty || _isOver(rollout)) {
      return const SizedBox.shrink();
    }
    final failed = rollout.state == RolloutState.failed;
    final colors = Theme.of(context).colorScheme;
    final foreground = failed
        ? colors.onErrorContainer
        : colors.onSecondaryContainer;
    final total = rollout.hostIds.length;
    final index = rollout.currentIndex.clamp(0, total - 1);
    final name = _name(rollout.hostIds[index]);
    return Padding(
      padding: const EdgeInsets.only(bottom: Space.md),
      child: Card(
        key: const ValueKey('rollout-banner'),
        color: failed ? colors.errorContainer : colors.secondaryContainer,
        child: Padding(
          padding: const EdgeInsets.all(Space.lg),
          child: DefaultTextStyle.merge(
            style: TextStyle(color: foreground),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: Space.sm,
              children: [
                Semantics(
                  liveRegion: true,
                  child: Text(
                    failed
                        ? 'Update all stopped at $name (${index + 1} of $total)'
                        : 'Updating ${index + 1} of $total: $name…',
                    style: const TextStyle(fontWeight: Weights.heading),
                  ),
                ),
                if (rollout.message case final message? when failed)
                  SelectableText(message),
                Wrap(
                  spacing: Space.lg,
                  runSpacing: Space.sm,
                  children: [
                    for (final (i, id) in rollout.hostIds.indexed)
                      _step(
                        id,
                        i < index
                            ? (Icons.check_circle_outline, 'done')
                            : i > index
                            ? (
                                Icons.circle_outlined,
                                failed ? 'not started' : 'waiting',
                              )
                            : failed
                            ? (Icons.error_outline, 'failed')
                            : (Icons.sync, 'updating'),
                        foreground,
                      ),
                  ],
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  bool _isOver(RolloutSummary rollout) {
    switch (rollout.state) {
      case RolloutState.running:
        return false;
      case RolloutState.succeeded:
        return true;
      case RolloutState.failed:
        final id = rollout.hostIds.elementAtOrNull(rollout.currentIndex);
        final host = overview.hosts.where((h) => h.hostId == id).firstOrNull;
        final run = host?.lastRun;
        return host == null ||
            run != null &&
                run.rolloutId != rollout.id &&
                run.startedAt >= (rollout.finishedAt ?? rollout.startedAt);
    }
  }

  String _name(String hostId) =>
      overview.hosts.where((h) => h.hostId == hostId).firstOrNull?.hostName ??
      hostId;

  Widget _step(String hostId, (IconData, String) state, Color color) => Row(
    mainAxisSize: MainAxisSize.min,
    spacing: Space.xs,
    children: [
      Icon(state.$1, size: 16, color: color),
      Flexible(child: Text('${_name(hostId)}: ${state.$2}')),
    ],
  );
}
