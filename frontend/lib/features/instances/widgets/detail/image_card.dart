import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart' show InstanceDetail;
import '../../../../core/api.dart';
import '../../../../core/confirm.dart';
import '../../data/instance_op.dart';
import '../../data/instance_view.dart';
import '../../providers/instance_actions.dart';
import '../../providers/instances_provider.dart';
import '../../providers/update_check_provider.dart';
import '../instance_action_buttons.dart' show runOp;

/// The image of an OCI container made here, and what can be done about it:
/// update and roll back, or restore if this is a kept version.
class ImageCard extends ConsumerWidget {
  const ImageCard({
    super.key,
    required this.instance,
    required this.detail,
    required this.online,
    required this.current,
  });

  final InstanceRef instance;
  final InstanceDetail detail;

  /// Whether the host is.
  final bool online;

  /// Whether [detail] could be read just now.
  final bool current;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final previousOf = detail.summary.previousOf;
    final cutShort = detail.updateCutShort;
    final (:kept, :stale) = ref.watch(
      instancesProvider.select((list) {
        final all = list.value ?? const [];
        return (
          kept: all.any(
            (i) => i.hostId == instance.hostId && i.previousOf == instance.name,
          ),
          stale: all.any((i) => i.ref == instance && i.stale),
        );
      }),
    );
    // A restore runs as an operation on the instance it restores.
    final target = (hostId: instance.hostId, name: previousOf ?? instance.name);
    final busy = ref.watch(
      instanceActionsProvider.select(
        (ops) => ops.containsKey(instance.key) || ops.containsKey(target.key),
      ),
    );
    final blocked = !online
        ? 'The host is not online.'
        : !current || stale
        ? 'Wait until the data is up to date.'
        : null;
    final enabled = blocked == null && !busy;
    final theme = Theme.of(context);
    return Card(
      key: const ValueKey('image-card'),
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 12,
          children: [
            Text('Image', style: theme.textTheme.titleMedium),
            SelectableText(detail.ociImage!),
            if (cutShort && previousOf == null)
              const Text('The last update was cut short.'),
            if (previousOf == null && !cutShort)
              _Check(instance: instance, enabled: enabled, online: online),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                if (previousOf != null)
                  FilledButton.tonal(
                    key: const ValueKey('restore'),
                    onPressed: enabled
                        ? () => _restore(context, ref, target)
                        : null,
                    child: Text('Restore as $previousOf'),
                  )
                else ...[
                  if (!cutShort)
                    FilledButton(
                      key: const ValueKey('update'),
                      onPressed: enabled
                          ? () => _update(context, ref, kept)
                          : null,
                      child: const Text('Update'),
                    ),
                  if (kept || cutShort)
                    OutlinedButton(
                      key: const ValueKey('rollback'),
                      onPressed: enabled
                          ? () => _rollBack(context, ref, cutShort)
                          : null,
                      child: const Text('Roll back'),
                    ),
                ],
                if (busy)
                  const SizedBox.square(
                    dimension: 20,
                    child: CircularProgressIndicator(strokeWidth: 2),
                  ),
              ],
            ),
            if (blocked != null)
              Text(
                blocked,
                style: TextStyle(color: theme.colorScheme.onSurfaceVariant),
              ),
          ],
        ),
      ),
    );
  }

  Future<void> _update(BuildContext context, WidgetRef ref, bool kept) {
    final name = instance.name;
    return _ask(
      context,
      ref,
      InstanceOp.update,
      instance,
      title: 'Update $name?',
      text:
          "The new image is downloaded first, then it's down for a few "
          'seconds. Its volumes, env and ports stay. Files outside a volume, '
          'and its snapshots, stay in $name-old.'
          '${kept ? ' This replaces the current $name-old and its snapshots.' : ''}',
    );
  }

  Future<void> _rollBack(BuildContext context, WidgetRef ref, bool cutShort) =>
      cutShort
      ? _ask(
          context,
          ref,
          InstanceOp.rollback,
          instance,
          title: 'Finish or undo the update of ${instance.name}?',
          text:
              'If the version before it is still there, it comes back and the '
              'new one is deleted.',
        )
      : _askRollBack(context, ref, instance);

  /// Restore this kept version as [target].
  Future<void> _restore(
    BuildContext context,
    WidgetRef ref,
    InstanceRef target,
  ) {
    final there =
        target != instance &&
        (ref.read(instancesProvider).value?.any((i) => i.ref == target) ??
            false);
    if (there) return _askRollBack(context, ref, target);
    return _ask(
      context,
      ref,
      InstanceOp.rollback,
      target,
      title: 'Restore ${target.name}?',
      text:
          'An update or rollback of it was cut short. This version becomes '
          '${target.name} again, and an unfinished new version is deleted.',
      action: 'Restore',
    );
  }

  Future<void> _askRollBack(
    BuildContext context,
    WidgetRef ref,
    InstanceRef target,
  ) => _ask(
    context,
    ref,
    InstanceOp.rollback,
    target,
    title: 'Roll ${target.name} back?',
    text: 'The version running now is kept as ${target.name}-old.',
  );

  /// Ask, then run [op] (update or rollback) on [target].
  Future<void> _ask(
    BuildContext context,
    WidgetRef ref,
    InstanceOp op,
    InstanceRef target, {
    required String title,
    required String text,
    String? action,
  }) async {
    final sure = await confirm(
      context,
      title: title,
      text: text,
      action: action ?? op.label,
    );
    if (!sure || !context.mounted) return;
    final ops = ref.read(instanceActionsProvider.notifier);
    await runOp(
      context,
      op,
      target.name,
      () => op == InstanceOp.update ? ops.update(target) : ops.rollback(target),
    );
  }
}

/// The running digest and what the registry says about the tag.
class _Check extends ConsumerWidget {
  const _Check({
    required this.instance,
    required this.enabled,
    required this.online,
  });

  final InstanceRef instance;
  final bool enabled;
  final bool online;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final provider = updateCheckProvider(instance);
    // Not worth a first check while the host can't answer.
    final check = online || ref.read(provider.exists)
        ? ref.watch(provider)
        : null;
    final loading = check?.isLoading ?? false;
    final digest = check?.value?.runningDigest;
    final theme = Theme.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 8,
      children: [
        if (digest != null)
          Text(
            digest.replaceFirst('sha256:', '').substring(0, 12),
            style: const TextStyle(fontFamily: 'monospace'),
          ),
        Wrap(
          spacing: 8,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            if (loading)
              const Text('Checking…')
            else if (check?.error case final error?)
              Text(
                errorMessage(error),
                style: TextStyle(color: theme.colorScheme.error),
              )
            else if (check?.value case final result?)
              result.updateAvailable
                  ? const Badge(label: Text('Update available'))
                  : const Text('Up to date'),
            TextButton(
              key: const ValueKey('check-again'),
              onPressed: enabled && !loading
                  ? ref.read(provider.notifier).refresh
                  : null,
              child: const Text('Check again'),
            ),
          ],
        ),
      ],
    );
  }
}
