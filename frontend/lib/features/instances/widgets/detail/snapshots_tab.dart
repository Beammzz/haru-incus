import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart' show Snapshot;
import '../../../../core/api.dart';
import '../../../../core/confirm.dart';
import '../../../../core/format.dart';
import '../../data/instance_op.dart';
import '../../data/instance_view.dart';
import '../../providers/instance_actions.dart';
import '../../providers/snapshots_provider.dart';
import '../instance_action_buttons.dart' show runOp;
import 'detail_placeholder.dart';
import 'out_of_date.dart';

/// Lists, creates, restores and deletes snapshots.
class SnapshotsTab extends ConsumerWidget {
  const SnapshotsTab({
    super.key,
    required this.instance,
    required this.online,
    required this.running,
  });

  final InstanceRef instance;

  /// Whether the host is.
  final bool online;
  final bool running;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final snapshots = ref.watch(snapshotsProvider(instance));
    final busy = ref.watch(
      instanceActionsProvider.select((ops) => ops.containsKey(instance.key)),
    );
    final list = snapshots.value;
    if (list == null) {
      return DetailPlaceholder(
        what: 'Snapshots',
        online: online,
        error: snapshots.error,
        onRetry: () => ref.invalidate(snapshotsProvider(instance)),
      );
    }
    final enabled = online && !busy;
    final error = snapshots.error;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        // The page itself says when the host is offline.
        if (online && error != null)
          OutOfDate(
            errorMessage(error),
            onRetry: () => ref.invalidate(snapshotsProvider(instance)),
          ),
        Expanded(
          child: ListView(
            padding: const EdgeInsets.fromLTRB(16, 8, 16, 24),
            children: [
              Align(
                alignment: Alignment.centerLeft,
                child: FilledButton.icon(
                  key: const ValueKey('create-snapshot'),
                  icon: const Icon(Icons.add),
                  label: const Text('Create snapshot'),
                  onPressed: enabled ? () => _create(context, ref) : null,
                ),
              ),
              const SizedBox(height: 12),
              if (list.isEmpty)
                const Padding(
                  padding: EdgeInsets.all(8),
                  child: Text('No snapshots yet.'),
                )
              else
                Card(
                  child: Column(
                    children: [
                      for (final snapshot in list)
                        _Row(
                          snapshot: snapshot,
                          onRestore: enabled
                              ? () => _restore(context, ref, snapshot.name)
                              : null,
                          onDelete: enabled
                              ? () => _delete(context, ref, snapshot.name)
                              : null,
                        ),
                    ],
                  ),
                ),
            ],
          ),
        ),
      ],
    );
  }

  Future<void> _create(BuildContext context, WidgetRef ref) async {
    final name = await showDialog<String>(
      context: context,
      builder: (_) => const _CreateDialog(),
    );
    if (name == null || !context.mounted) return;
    await _run(
      context,
      ref,
      InstanceOp.createSnapshot,
      (ops) => ops.createSnapshot(instance, name: name.isEmpty ? null : name),
    );
  }

  Future<void> _restore(
    BuildContext context,
    WidgetRef ref,
    String snapshot,
  ) async {
    final sure = await confirm(
      context,
      title: 'Restore ${instance.name}?',
      text:
          'Restore ${instance.name} to $snapshot? '
          'Everything changed on its root disk since then is lost, and its '
          'config goes back too. Attached volumes stay as they are.'
          '${running ? "\n\nIt's running and will be restarted." : ''}',
      action: 'Restore',
    );
    if (!sure || !context.mounted) return;
    await _run(
      context,
      ref,
      InstanceOp.restoreSnapshot,
      (ops) => ops.restoreSnapshot(instance, snapshot),
    );
  }

  Future<void> _delete(
    BuildContext context,
    WidgetRef ref,
    String snapshot,
  ) async {
    final sure = await confirm(
      context,
      title: 'Delete snapshot?',
      text: "Delete snapshot $snapshot? It can't be undone.",
      action: 'Delete',
    );
    if (!sure || !context.mounted) return;
    await _run(
      context,
      ref,
      InstanceOp.deleteSnapshot,
      (ops) => ops.deleteSnapshot(instance, snapshot),
    );
  }

  Future<void> _run(
    BuildContext context,
    WidgetRef ref,
    InstanceOp op,
    Future<bool> Function(InstanceActionsController ops) body,
  ) async {
    final ops = ref.read(instanceActionsProvider.notifier);
    await runOp(context, op, instance.name, () => body(ops));
    // The event that says so can get lost.
    if (context.mounted) ref.invalidate(snapshotsProvider(instance));
  }
}

class _Row extends StatelessWidget {
  const _Row({
    required this.snapshot,
    required this.onRestore,
    required this.onDelete,
  });

  final Snapshot snapshot;
  final VoidCallback? onRestore;
  final VoidCallback? onDelete;

  @override
  Widget build(BuildContext context) {
    final Snapshot(:name, :createdAt, :size, :expiresAt) = snapshot;
    final facts = [
      if (createdAt != null) ago(createdAt),
      if (size != null) formatBytes(size),
      if (expiresAt != null) 'expires ${formatDate(expiresAt)}',
    ];
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 8, 8, 8),
      child: Row(
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(name, style: const TextStyle(fontWeight: FontWeight.w500)),
                Text(
                  facts.join(' · '),
                  style: TextStyle(
                    color: Theme.of(context).colorScheme.onSurfaceVariant,
                  ),
                ),
              ],
            ),
          ),
          TextButton(
            key: ValueKey('restore:$name'),
            onPressed: onRestore,
            child: const Text('Restore'),
          ),
          TextButton(
            key: ValueKey('delete-snapshot:$name'),
            onPressed: onDelete,
            child: const Text('Delete'),
          ),
        ],
      ),
    );
  }
}

final _validName = RegExp(r'^[A-Za-z0-9._-]{1,63}$');

/// Pops the name, `''` for an automatic one, or null when cancelled.
class _CreateDialog extends StatefulWidget {
  const _CreateDialog();

  @override
  State<_CreateDialog> createState() => _CreateDialogState();
}

class _CreateDialogState extends State<_CreateDialog> {
  final _name = TextEditingController();
  String? _error;

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  void _submit() {
    final name = _name.text.trim();
    final ok =
        name.isEmpty ||
        (_validName.hasMatch(name) && name != '.' && name != '..');
    if (ok) {
      Navigator.pop(context, name);
    } else {
      setState(() => _error = 'Use 1 to 63 letters, digits, "-", "_" or ".".');
    }
  }

  @override
  Widget build(BuildContext context) => AlertDialog(
    title: const Text('Create snapshot'),
    content: SizedBox(
      width: 400,
      child: TextField(
        controller: _name,
        autofocus: true,
        decoration: InputDecoration(
          labelText: 'Name (optional)',
          hintText: 'Leave empty for an automatic name',
          errorText: _error,
        ),
        onSubmitted: (_) => _submit(),
      ),
    ),
    actions: [
      TextButton(
        onPressed: () => Navigator.pop(context),
        child: const Text('Cancel'),
      ),
      FilledButton(
        key: const ValueKey('confirm'),
        onPressed: _submit,
        child: const Text('Create'),
      ),
    ],
  );
}
