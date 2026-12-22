import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart' show InstanceDetail;
import '../../../../core/api.dart';
import '../../../../core/confirm.dart';
import '../../data/instance_op.dart';
import '../../data/instance_view.dart';
import '../../data/version_question.dart';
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
    final newFor = detail.summary.newFor;
    // The container this is a version of, or is. A restore runs on it.
    final container = (
      hostId: instance.hostId,
      name: previousOf ?? newFor ?? instance.name,
    );
    final (:loaded, :kept, :stale) = ref.watch(
      instancesProvider.select((list) {
        final all = list.value;
        return (
          // Not while events may have been missed: a kept version could be
          // missing from it.
          loaded: all != null && !list.isLoading && !list.hasError,
          kept:
              all?.any(
                (i) =>
                    i.hostId == instance.hostId &&
                    i.previousOf == instance.name,
              ) ??
              false,
          stale: all?.any((i) => i.ref == instance && i.stale) ?? false,
        );
      }),
    );
    final (:swap, :busy) = ref.watch(
      instanceActionsProvider.select((ops) {
        final op = ops[container.key];
        return (
          swap: (op?.isSwap ?? false) ? op : null,
          busy: op != null || ops.containsKey(instance.key),
        );
      }),
    );
    final blocked = !online
        ? 'The host is not online.'
        : !current || stale
        ? 'Wait until the data is up to date.'
        // Without it, what gets deleted is unknown.
        : !loaded
        ? "The instance list isn't loaded."
        : null;
    // The card hides the check while a swap runs; keep it, to be read again.
    final check = updateCheckProvider(instance);
    if (ref.read(check.exists)) ref.listen(check, (_, _) {});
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
            // The marks change under way, so they say nothing until the end.
            if (swap != null)
              Text(swap == InstanceOp.update ? 'Updating…' : 'Rolling back…')
            else ...[
              SelectableText(detail.ociImage!),
              // An unfinished new version of another has nothing to offer.
              if (newFor == null || newFor == instance.name)
                ..._actions(
                  context,
                  ref,
                  enabled: blocked == null && !busy,
                  kept: kept,
                  busy: busy,
                ),
              if (blocked != null)
                Text(
                  blocked,
                  style: TextStyle(color: theme.colorScheme.onSurfaceVariant),
                ),
            ],
          ],
        ),
      ),
    );
  }

  List<Widget> _actions(
    BuildContext context,
    WidgetRef ref, {
    required bool enabled,
    required bool kept,
    required bool busy,
  }) {
    final previousOf = detail.summary.previousOf;
    // Marked for itself: an update is under way here, or was cut short.
    final unfinished = detail.summary.newFor == instance.name;
    return [
      if (unfinished) const Text('An update is running, or was cut short.'),
      if (previousOf == null && !unfinished)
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
                  ? () => _ask(
                      context,
                      ref,
                      InstanceOp.rollback,
                      restoreQuestion(
                        ref.read(instancesProvider).value!,
                        detail.summary,
                      ),
                    )
                  : null,
              child: Text('Restore as $previousOf'),
            )
          else ...[
            if (!unfinished)
              FilledButton(
                key: const ValueKey('update'),
                onPressed: enabled
                    ? () => _ask(
                        context,
                        ref,
                        InstanceOp.update,
                        _updateQuestion(kept),
                      )
                    : null,
                child: const Text('Update'),
              ),
            if (kept || unfinished)
              OutlinedButton(
                key: const ValueKey('rollback'),
                onPressed: enabled
                    ? () => _ask(
                        context,
                        ref,
                        InstanceOp.rollback,
                        unfinished
                            ? _finishQuestion()
                            : rollBackQuestion(instance),
                      )
                    : null,
                child: const Text('Roll back'),
              ),
          ],
          if (busy)
            const SizedBox.square(
              dimension: 20,
              child: CircularProgressIndicator(
                strokeWidth: 2,
                semanticsLabel: 'Something is running on it',
              ),
            ),
        ],
      ),
    ];
  }

  Question _updateQuestion(bool kept) {
    final name = instance.name;
    return (
      target: instance,
      title: 'Update $name?',
      text:
          "The new image is downloaded first, then it's down for a few "
          'seconds. Its volumes, env and ports stay. Files outside a volume, '
          'and its snapshots, stay in $name-old.'
          '${kept ? ' This replaces the current $name-old and its snapshots.' : ''}',
      action: InstanceOp.update.label,
    );
  }

  Question _finishQuestion() => (
    target: instance,
    title: 'Finish or undo the update of ${instance.name}?',
    text:
        'If the version before it is still there, it comes back and the new '
        'one is deleted.',
    action: InstanceOp.rollback.label,
  );

  /// Ask, then run [op] (update or rollback).
  Future<void> _ask(
    BuildContext context,
    WidgetRef ref,
    InstanceOp op,
    Question question,
  ) async {
    final (:target, :title, :text, :action) = question;
    final sure = await confirm(
      context,
      title: title,
      text: text,
      action: action,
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
    final digest = check?.value?.runningDigest?.replaceFirst('sha256:', '');
    final theme = Theme.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 8,
      children: [
        if (digest != null && digest.isNotEmpty)
          Wrap(
            spacing: 8,
            children: [
              Text(
                'Digest',
                style: TextStyle(color: theme.colorScheme.onSurfaceVariant),
              ),
              Text(
                digest.length > 12 ? digest.substring(0, 12) : digest,
                key: const ValueKey('digest'),
                style: const TextStyle(fontFamily: 'monospace'),
              ),
            ],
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
                  ? Badge(
                      backgroundColor: theme.colorScheme.primary,
                      textColor: theme.colorScheme.onPrimary,
                      label: const Text('Update available'),
                    )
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
