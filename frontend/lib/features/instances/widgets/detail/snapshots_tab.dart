import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart' show Snapshot;
import '../../../../core/api.dart';
import '../../../../core/confirm.dart';
import '../../../../core/format.dart';
import '../../../../core/section.dart';
import '../../../../core/theme.dart';
import '../../../../core/tokens.dart';
import '../../../images/widgets/publish_dialog.dart';
import '../../../shell_layout/widgets/shell_layout.dart' show isWide;
import '../../data/instance_op.dart';
import '../../data/instance_view.dart';
import '../../providers/instance_actions.dart';
import '../../providers/snapshots_provider.dart';
import '../instance_action_buttons.dart' show runOp;
import 'detail_placeholder.dart';
import 'out_of_date.dart';

final _validName = RegExp(r'^[A-Za-z0-9._-]{1,63}$');

/// Lists, creates, restores and deletes snapshots.
class SnapshotsTab extends ConsumerStatefulWidget {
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
  ConsumerState<SnapshotsTab> createState() => _SnapshotsTabState();
}

class _SnapshotsTabState extends ConsumerState<SnapshotsTab> {
  final _name = TextEditingController();
  String? _nameError;

  InstanceRef get instance => widget.instance;

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final online = widget.online;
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
            padding: EdgeInsets.all(pageEdge(context)),
            children: [
              Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: Space.sm,
                children: [
                  Expanded(
                    child: TextField(
                      key: const ValueKey('snapshot-name'),
                      controller: _name,
                      decoration: InputDecoration(
                        hintText: 'Name (optional)',
                        errorText: _nameError,
                        errorMaxLines: 2,
                      ),
                      onChanged: (_) {
                        if (_nameError != null) {
                          setState(() => _nameError = null);
                        }
                      },
                      onSubmitted: enabled ? (_) => _create() : null,
                    ),
                  ),
                  FilledButton(
                    key: const ValueKey('create-snapshot'),
                    onPressed: enabled ? _create : null,
                    child: const Text('Create snapshot'),
                  ),
                ],
              ),
              const SizedBox(height: Space.md),
              if (list.isEmpty)
                const Card(
                  child: Padding(
                    padding: EdgeInsets.all(Space.xl),
                    child: Center(child: Text('No snapshots yet.')),
                  ),
                )
              else if (isWide(context))
                _table(list, enabled)
              else
                Section(
                  rows: true,
                  children: [for (final s in list) _row(s, enabled)],
                ),
            ],
          ),
        ),
      ],
    );
  }

  Widget _table(List<Snapshot> list, bool enabled) => Card(
    clipBehavior: Clip.antiAlias,
    child: LayoutBuilder(
      builder: (context, box) => SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        child: ConstrainedBox(
          constraints: BoxConstraints(minWidth: box.maxWidth),
          child: DataTable(
            columns: const [
              DataColumn(label: Text('Name')),
              DataColumn(label: Text('Created')),
              DataColumn(label: Text('Expires')),
              DataColumn(label: Text('Size')),
              DataColumn(label: SizedBox.shrink()),
            ],
            rows: [
              for (final snapshot in list)
                DataRow(
                  key: ValueKey('snapshot:${snapshot.name}'),
                  cells: [
                    DataCell(Text(snapshot.name, style: codeStyle)),
                    DataCell(Text(_created(snapshot) ?? '—')),
                    DataCell(Text(_expires(snapshot) ?? '—')),
                    DataCell(Text(_size(snapshot) ?? '—')),
                    DataCell(
                      Align(
                        alignment: Alignment.centerRight,
                        child: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: _buttons(snapshot, enabled),
                        ),
                      ),
                    ),
                  ],
                ),
            ],
          ),
        ),
      ),
    ),
  );

  Widget _row(Snapshot snapshot, bool enabled) => Padding(
    padding: const EdgeInsets.fromLTRB(Space.lg, Space.md, Space.xs, Space.xs),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(snapshot.name, style: codeStyle),
        Text(
          [
            ?_created(snapshot),
            ?_size(snapshot),
            if (_expires(snapshot) case final at?) 'expires $at',
          ].join(' · '),
          style: TextStyle(
            color: Theme.of(context).colorScheme.onSurfaceVariant,
          ),
        ),
        Align(
          alignment: Alignment.centerRight,
          child: Wrap(
            alignment: WrapAlignment.end,
            children: _buttons(snapshot, enabled),
          ),
        ),
      ],
    ),
  );

  List<Widget> _buttons(Snapshot snapshot, bool enabled) => [
    TextButton(
      key: ValueKey('publish-snapshot:${snapshot.name}'),
      onPressed: enabled ? () => _publish(snapshot.name) : null,
      child: const Text('Publish as image'),
    ),
    TextButton(
      key: ValueKey('restore:${snapshot.name}'),
      onPressed: enabled ? () => _restore(snapshot.name) : null,
      child: const Text('Restore'),
    ),
    TextButton(
      key: ValueKey('delete-snapshot:${snapshot.name}'),
      onPressed: enabled ? () => _delete(snapshot.name) : null,
      child: const Text('Delete'),
    ),
  ];

  /// An empty name is an automatic one.
  Future<void> _create() async {
    final typed = _name.text;
    final name = typed.trim();
    final ok =
        name.isEmpty ||
        (_validName.hasMatch(name) && name != '.' && name != '..');
    if (!ok) {
      setState(
        () => _nameError = 'Use 1 to 63 letters, digits, "-", "_" or ".".',
      );
      return;
    }
    final done = await _run(
      InstanceOp.createSnapshot,
      (ops) => ops.createSnapshot(instance, name: name.isEmpty ? null : name),
    );
    // Not what was typed meanwhile, for the next one.
    if (done && mounted && _name.text == typed) _name.clear();
  }

  void _publish(String snapshot) => unawaited(
    showDialog<void>(
      context: context,
      builder: (_) => PublishDialog(instance, snapshot: snapshot),
    ),
  );

  Future<void> _restore(String snapshot) async {
    final sure = await confirm(
      context,
      title: 'Restore ${instance.name}?',
      text:
          'Restore ${instance.name} to $snapshot? '
          'Everything changed on its root disk since then is lost, and its '
          'config goes back too. Attached volumes stay as they are.'
          '${widget.running ? "\n\nIt's running and will be restarted." : ''}',
      action: 'Restore',
    );
    if (!sure || !mounted) return;
    await _run(
      InstanceOp.restoreSnapshot,
      (ops) => ops.restoreSnapshot(instance, snapshot),
    );
  }

  Future<void> _delete(String snapshot) async {
    final sure = await confirm(
      context,
      title: 'Delete snapshot?',
      text: "Delete snapshot $snapshot? It can't be undone.",
      action: 'Delete',
    );
    if (!sure || !mounted) return;
    await _run(
      InstanceOp.deleteSnapshot,
      (ops) => ops.deleteSnapshot(instance, snapshot),
    );
  }

  Future<bool> _run(
    InstanceOp op,
    Future<bool> Function(InstanceActionsController ops) body,
  ) async {
    final ops = ref.read(instanceActionsProvider.notifier);
    final done = await runOp(context, op, instance.name, () => body(ops));
    // The event that says so can get lost.
    if (mounted) ref.invalidate(snapshotsProvider(instance));
    return done;
  }
}

String? _created(Snapshot s) => s.createdAt == null ? null : ago(s.createdAt!);
String? _size(Snapshot s) => s.size == null ? null : formatBytes(s.size!);
String? _expires(Snapshot s) =>
    s.expiresAt == null ? null : formatDate(s.expiresAt!);
