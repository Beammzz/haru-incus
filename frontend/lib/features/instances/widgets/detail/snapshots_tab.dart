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
import '../../../editor/data/edit_form.dart' show entryMap, switchText;
import '../../../editor/data/editor_target.dart';
import '../../../editor/providers/editor_provider.dart';
import '../../../editor/widgets/settings_dialog.dart';
import '../../../images/widgets/publish_dialog.dart';
import '../../../shell_layout/widgets/shell_layout.dart' show isWide;
import '../../../transfers/widgets/copy_dialog.dart';
import '../../data/instance_op.dart';
import '../../data/instance_view.dart';
import '../../providers/instance_actions.dart';
import '../../providers/instance_detail_provider.dart';
import '../../providers/snapshots_provider.dart';
import '../instance_action_buttons.dart' show runOp;
import 'detail_placeholder.dart';
import 'out_of_date.dart';

final _validName = RegExp(r'^[A-Za-z0-9._-]{1,63}$');

/// Lists, creates, edits, renames, restores, copies and deletes snapshots,
/// and shows the instance's snapshot schedule and retention.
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
  int? _createExpiresAt;
  final _selected = <String>{};
  bool _loadingSchedule = false;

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
    final detail = ref.watch(instanceDetailProvider(instance)).detail;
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
    final availableNames = {for (final s in list) s.name};
    _selected.retainAll(availableNames);

    final enabled = online && !busy;
    final isVersion =
        detail?.summary.previousOf != null || detail?.summary.newFor != null;
    final error = snapshots.error;
    final config = entryMap(detail?.config ?? const []);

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
              _scheduleCard(
                context,
                config: config,
                canEdit: online && !isVersion && !_loadingSchedule,
              ),
              const SizedBox(height: Space.md),
              _createBar(context, enabled),
              if (_selected.isNotEmpty) ...[
                const SizedBox(height: Space.sm),
                _bulkBar(context, list, enabled),
              ],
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
              else ...[
                _narrowSelectAll(list, enabled),
                Section(
                  rows: true,
                  children: [for (final s in list) _row(s, enabled)],
                ),
              ],
            ],
          ),
        ),
      ],
    );
  }

  Widget _scheduleCard(
    BuildContext context, {
    required Map<String, String> config,
    required bool canEdit,
  }) {
    final schedule = config['snapshots.schedule'];
    final stopped = config['snapshots.schedule.stopped'];
    final expiry = config['snapshots.expiry'];
    final pattern = config['snapshots.pattern'];
    final parts = <String>[
      if (schedule != null && schedule.isNotEmpty) 'Schedule: $schedule',
      if (expiry != null && expiry.isNotEmpty) 'Expiry: $expiry',
      if (pattern != null && pattern.isNotEmpty) 'Pattern: $pattern',
      if (stopped != null && stopped.isNotEmpty)
        'When stopped: ${switchText(stopped)}',
    ];
    final muted = Theme.of(context).colorScheme.onSurfaceVariant;
    return Card(
      child: Padding(
        padding: const EdgeInsets.symmetric(
          horizontal: Space.lg,
          vertical: Space.md,
        ),
        child: Wrap(
          alignment: WrapAlignment.spaceBetween,
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: Space.md,
          runSpacing: Space.sm,
          children: [
            Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                Text(
                  'Automatic snapshots',
                  style: Theme.of(context).textTheme.titleSmall,
                ),
                const SizedBox(height: Space.xs),
                Text(
                  parts.isEmpty ? 'No schedule configured.' : parts.join(' · '),
                  style: TextStyle(color: muted),
                ),
              ],
            ),
            OutlinedButton(
              key: const ValueKey('edit-snapshot-schedule'),
              onPressed: canEdit ? _editSchedule : null,
              child: Text(_loadingSchedule ? 'Loading…' : 'Edit schedule'),
            ),
          ],
        ),
      ),
    );
  }

  Widget _createBar(BuildContext context, bool enabled) {
    final expiryLabel = _createExpiresAt == null
        ? 'Expiry'
        : 'Expires ${formatDate(_createExpiresAt!)}';
    return Wrap(
      crossAxisAlignment: WrapCrossAlignment.start,
      spacing: Space.sm,
      runSpacing: Space.sm,
      children: [
        ConstrainedBox(
          constraints: const BoxConstraints(minWidth: 200, maxWidth: 360),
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
        PopupMenuButton<_ExpiryChoice>(
          key: const ValueKey('create-snapshot-expiry'),
          enabled: enabled,
          tooltip: 'Snapshot expiry',
          onSelected: (choice) => _applyCreateExpiry(context, choice),
          itemBuilder: (_) => [
            const PopupMenuItem(
              value: _ExpiryChoice.none,
              child: Text('Default / never'),
            ),
            const PopupMenuItem(
              value: _ExpiryChoice.day1,
              child: Text('In 1 day'),
            ),
            const PopupMenuItem(
              value: _ExpiryChoice.day7,
              child: Text('In 7 days'),
            ),
            const PopupMenuItem(
              value: _ExpiryChoice.day30,
              child: Text('In 30 days'),
            ),
            const PopupMenuItem(
              value: _ExpiryChoice.custom,
              child: Text('Pick date & time…'),
            ),
          ],
          child: IgnorePointer(
            child: OutlinedButton.icon(
              onPressed: enabled ? () {} : null,
              icon: const Icon(Icons.schedule, size: Sizes.iconSmall),
              label: Text(expiryLabel),
            ),
          ),
        ),
        FilledButton(
          key: const ValueKey('create-snapshot'),
          onPressed: enabled ? _create : null,
          child: const Text('Create snapshot'),
        ),
      ],
    );
  }

  Widget _bulkBar(BuildContext context, List<Snapshot> list, bool enabled) {
    final count = _selected.length;
    final selectedNames = [
      for (final s in list)
        if (_selected.contains(s.name)) s.name,
    ];
    return Card(
      color: Theme.of(context).colorScheme.surfaceContainerHighest,
      child: Padding(
        padding: const EdgeInsets.symmetric(
          horizontal: Space.md,
          vertical: Space.xs,
        ),
        child: Wrap(
          alignment: WrapAlignment.spaceBetween,
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: Space.sm,
          runSpacing: Space.xs,
          children: [
            Text('$count selected'),
            Row(
              mainAxisSize: MainAxisSize.min,
              spacing: Space.xs,
              children: [
                TextButton(
                  key: const ValueKey('clear-snapshot-selection'),
                  onPressed: () => setState(_selected.clear),
                  child: const Text('Clear'),
                ),
                FilledButton.tonal(
                  key: const ValueKey('bulk-delete-snapshots'),
                  onPressed: enabled ? () => _bulkDelete(selectedNames) : null,
                  child: Text(
                    'Delete $count ${count == 1 ? 'snapshot' : 'snapshots'}',
                  ),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Widget _table(List<Snapshot> list, bool enabled) {
    final allSelected =
        list.isNotEmpty && list.every((s) => _selected.contains(s.name));
    final someSelected = _selected.isNotEmpty && !allSelected;
    return Card(
      clipBehavior: Clip.antiAlias,
      child: LayoutBuilder(
        builder: (context, box) => SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          child: ConstrainedBox(
            constraints: BoxConstraints(minWidth: box.maxWidth),
            child: DataTable(
              columnSpacing: Space.lg,
              horizontalMargin: Space.md,
              columns: [
                DataColumn(
                  label: Checkbox(
                    key: const ValueKey('select-all-snapshots'),
                    tristate: true,
                    value: allSelected
                        ? true
                        : someSelected
                        ? null
                        : false,
                    onChanged: enabled
                        ? (_) => setState(() {
                            if (allSelected) {
                              _selected.clear();
                            } else {
                              _selected.addAll(list.map((s) => s.name));
                            }
                          })
                        : null,
                  ),
                ),
                const DataColumn(label: Text('Name')),
                const DataColumn(label: Text('Created')),
                const DataColumn(label: Text('Expires')),
                const DataColumn(label: Text('Size')),
                const DataColumn(label: SizedBox.shrink()),
              ],
              rows: [
                for (final snapshot in list)
                  DataRow(
                    key: ValueKey('snapshot:${snapshot.name}'),
                    cells: [
                      DataCell(
                        Checkbox(
                          key: ValueKey('select-snapshot:${snapshot.name}'),
                          value: _selected.contains(snapshot.name),
                          onChanged: enabled
                              ? (checked) => setState(() {
                                  if (checked == true) {
                                    _selected.add(snapshot.name);
                                  } else {
                                    _selected.remove(snapshot.name);
                                  }
                                })
                              : null,
                        ),
                      ),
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
  }

  Widget _narrowSelectAll(List<Snapshot> list, bool enabled) {
    final allSelected =
        list.isNotEmpty && list.every((s) => _selected.contains(s.name));
    final someSelected = _selected.isNotEmpty && !allSelected;
    return Row(
      children: [
        Checkbox(
          key: const ValueKey('select-all-snapshots'),
          tristate: true,
          value: allSelected
              ? true
              : someSelected
              ? null
              : false,
          onChanged: enabled
              ? (_) => setState(() {
                  if (allSelected) {
                    _selected.clear();
                  } else {
                    _selected.addAll(list.map((s) => s.name));
                  }
                })
              : null,
        ),
        const Text('Select all'),
      ],
    );
  }

  Widget _row(Snapshot snapshot, bool enabled) => Padding(
    padding: const EdgeInsets.fromLTRB(Space.xs, Space.md, Space.xs, Space.xs),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Checkbox(
              key: ValueKey('select-snapshot:${snapshot.name}'),
              value: _selected.contains(snapshot.name),
              onChanged: enabled
                  ? (checked) => setState(() {
                      if (checked == true) {
                        _selected.add(snapshot.name);
                      } else {
                        _selected.remove(snapshot.name);
                      }
                    })
                  : null,
            ),
            Expanded(
              child: Padding(
                padding: const EdgeInsets.only(top: Space.xs),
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
                  ],
                ),
              ),
            ),
          ],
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

  List<Widget> _buttons(Snapshot snapshot, bool enabled) {
    final compact = TextButton.styleFrom(
      visualDensity: VisualDensity.compact,
      padding: const EdgeInsets.symmetric(horizontal: Space.sm),
    );
    return [
      TextButton(
        key: ValueKey('edit-snapshot:${snapshot.name}'),
        style: compact,
        onPressed: enabled ? () => _edit(snapshot) : null,
        child: const Text('Edit'),
      ),
      TextButton(
        key: ValueKey('copy-snapshot:${snapshot.name}'),
        style: compact,
        onPressed: enabled ? () => _copyFrom(snapshot.name) : null,
        child: const Text('Copy'),
      ),
      TextButton(
        key: ValueKey('publish-snapshot:${snapshot.name}'),
        style: compact,
        onPressed: enabled ? () => _publish(snapshot.name) : null,
        child: const Text('Publish'),
      ),
      TextButton(
        key: ValueKey('restore:${snapshot.name}'),
        style: compact,
        onPressed: enabled ? () => _restore(snapshot.name) : null,
        child: const Text('Restore'),
      ),
      TextButton(
        key: ValueKey('delete-snapshot:${snapshot.name}'),
        style: compact,
        onPressed: enabled ? () => _delete(snapshot.name) : null,
        child: const Text('Delete'),
      ),
    ];
  }

  Future<void> _editSchedule() async {
    setState(() => _loadingSchedule = true);
    final target = InstanceTarget(ref.read(apiProvider).instances, instance);
    // Keep the autoDispose editorProvider alive until the dialog closes.
    final sub = ref.listenManual(editorProvider(target), (_, _) {});
    try {
      await ref.read(editorProvider(target).future);
      if (!mounted) return;
      setState(() => _loadingSchedule = false);
      await showDialog<void>(
        context: context,
        builder: (_) =>
            SettingsDialog(target: target, section: SettingsSection.snapshots),
      );
    } on Object catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Text(
              "Couldn't load snapshot settings: ${errorMessage(e)}",
            ),
          ),
        );
      }
    } finally {
      sub.close();
      if (mounted && _loadingSchedule) {
        setState(() => _loadingSchedule = false);
      }
    }
  }

  Future<void> _applyCreateExpiry(
    BuildContext context,
    _ExpiryChoice choice,
  ) async {
    final picked = await _resolveExpiryChoice(
      context,
      choice,
      _createExpiresAt,
    );
    if (!mounted || picked == null) return;
    setState(() => _createExpiresAt = picked.value);
  }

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
    final expiresAt = _createExpiresAt;
    final done = await _run(
      InstanceOp.createSnapshot,
      (ops) => ops.createSnapshot(
        instance,
        name: name.isEmpty ? null : name,
        expiresAt: expiresAt,
      ),
    );
    // Not what was typed meanwhile, for the next one.
    if (done && mounted) {
      if (_name.text == typed) _name.clear();
      if (_createExpiresAt == expiresAt) {
        setState(() => _createExpiresAt = null);
      }
    }
  }

  Future<void> _edit(Snapshot snapshot) async {
    final result = await showDialog<_SnapshotEditResult>(
      context: context,
      builder: (_) => _EditSnapshotDialog(snapshot: snapshot),
    );
    if (result == null || !mounted) return;
    var currentName = snapshot.name;
    if (result.name != snapshot.name) {
      final renamed = await _run(
        InstanceOp.renameSnapshot,
        (ops) =>
            ops.renameSnapshot(instance, currentName, newName: result.name),
      );
      if (!renamed || !mounted) return;
      currentName = result.name;
    }
    if (result.expiresAt != snapshot.expiresAt) {
      await _run(
        InstanceOp.updateSnapshot,
        (ops) => ops.updateSnapshot(
          instance,
          currentName,
          expiresAt: result.expiresAt,
        ),
      );
    }
  }

  void _copyFrom(String snapshot) => unawaited(
    showDialog<void>(
      context: context,
      builder: (_) => CopyDialog(instance, snapshot: snapshot),
    ),
  );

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

  Future<void> _bulkDelete(List<String> names) async {
    final count = names.length;
    final sure = await confirm(
      context,
      title: 'Delete $count ${count == 1 ? 'snapshot' : 'snapshots'}?',
      text:
          'Delete ${names.join(', ')}? '
          "It can't be undone.",
      action: 'Delete',
    );
    if (!sure || !mounted) return;
    final done = await _run(
      InstanceOp.deleteSnapshots,
      (ops) => ops.deleteSnapshots(instance, names),
    );
    if (done && mounted) {
      setState(() => _selected.removeAll(names));
    }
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

enum _ExpiryChoice { none, day1, day7, day30, custom }

/// Null return means the user cancelled; `({int? value})` means set or clear.
Future<({int? value})?> _resolveExpiryChoice(
  BuildContext context,
  _ExpiryChoice choice,
  int? currentUnix,
) async {
  final now = DateTime.now();
  return switch (choice) {
    _ExpiryChoice.none => (value: null),
    _ExpiryChoice.day1 => (
      value: now.add(const Duration(days: 1)).millisecondsSinceEpoch ~/ 1000,
    ),
    _ExpiryChoice.day7 => (
      value: now.add(const Duration(days: 7)).millisecondsSinceEpoch ~/ 1000,
    ),
    _ExpiryChoice.day30 => (
      value: now.add(const Duration(days: 30)).millisecondsSinceEpoch ~/ 1000,
    ),
    _ExpiryChoice.custom => _pickDateTime(context, currentUnix),
  };
}

Future<({int? value})?> _pickDateTime(
  BuildContext context,
  int? currentUnix,
) async {
  final now = DateTime.now();
  final initial = currentUnix != null
      ? DateTime.fromMillisecondsSinceEpoch(currentUnix * 1000)
      : now.add(const Duration(days: 7));
  final first = DateTime(now.year, now.month, now.day);
  final defaultLast = DateTime(now.year + 10);
  final last = initial.isAfter(defaultLast)
      ? DateTime(initial.year + 1)
      : defaultLast;
  final clampedInitial = initial.isBefore(first) ? first : initial;
  final date = await showDatePicker(
    context: context,
    initialDate: clampedInitial,
    firstDate: first,
    lastDate: last,
  );
  if (date == null || !context.mounted) return null;
  final time = await showTimePicker(
    context: context,
    initialTime: TimeOfDay.fromDateTime(initial),
  );
  if (time == null || !context.mounted) return null;
  final dt = DateTime(date.year, date.month, date.day, time.hour, time.minute);
  if (!dt.isAfter(DateTime.now())) {
    ScaffoldMessenger.of(context).showSnackBar(
      const SnackBar(content: Text('Expiry must be in the future.')),
    );
    return null;
  }
  return (value: dt.millisecondsSinceEpoch ~/ 1000);
}

class _SnapshotEditResult {
  const _SnapshotEditResult({required this.name, required this.expiresAt});

  final String name;
  final int? expiresAt;
}

class _EditSnapshotDialog extends StatefulWidget {
  const _EditSnapshotDialog({required this.snapshot});

  final Snapshot snapshot;

  @override
  State<_EditSnapshotDialog> createState() => _EditSnapshotDialogState();
}

class _EditSnapshotDialogState extends State<_EditSnapshotDialog> {
  late final TextEditingController _name = TextEditingController(
    text: widget.snapshot.name,
  );
  late int? _expiresAt = widget.snapshot.expiresAt;

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  bool get _nameUnchanged => _name.text == widget.snapshot.name;

  String get _effectiveName =>
      _nameUnchanged ? widget.snapshot.name : _name.text.trim();

  String? get _nameError {
    if (_nameUnchanged) return null;
    final trimmed = _name.text.trim();
    if (!_validName.hasMatch(trimmed) || trimmed == '.' || trimmed == '..') {
      return 'Use 1 to 63 letters, digits, "-", "_" or ".".';
    }
    return null;
  }

  bool get _changed =>
      !_nameUnchanged || _expiresAt != widget.snapshot.expiresAt;

  @override
  Widget build(BuildContext context) {
    final error = _nameError;
    return AlertDialog(
      title: Text('Edit ${widget.snapshot.name}'),
      content: SizedBox(
        width: 400,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: Space.md,
          children: [
            TextField(
              key: const ValueKey('edit-snapshot-name'),
              controller: _name,
              autocorrect: false,
              enableSuggestions: false,
              decoration: InputDecoration(
                labelText: 'Name',
                errorText: error,
                errorMaxLines: 2,
              ),
              onChanged: (_) => setState(() {}),
            ),
            Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: Space.xs,
              children: [
                Text('Expiry', style: Theme.of(context).textTheme.labelMedium),
                Text(
                  _expiresAt == null ? 'Never' : formatDate(_expiresAt!),
                  key: const ValueKey('edit-snapshot-expiry-value'),
                ),
                Wrap(
                  spacing: Space.xs,
                  runSpacing: Space.xs,
                  children: [
                    ActionChip(
                      key: const ValueKey('edit-snapshot-clear-expiry'),
                      label: const Text('Never'),
                      onPressed: () => setState(() => _expiresAt = null),
                    ),
                    ActionChip(
                      key: const ValueKey('edit-snapshot-expiry-1d'),
                      label: const Text('+1 day'),
                      onPressed: () => _apply(_ExpiryChoice.day1),
                    ),
                    ActionChip(
                      key: const ValueKey('edit-snapshot-expiry-7d'),
                      label: const Text('+7 days'),
                      onPressed: () => _apply(_ExpiryChoice.day7),
                    ),
                    ActionChip(
                      key: const ValueKey('edit-snapshot-expiry-30d'),
                      label: const Text('+30 days'),
                      onPressed: () => _apply(_ExpiryChoice.day30),
                    ),
                    ActionChip(
                      key: const ValueKey('edit-snapshot-expiry-pick'),
                      label: const Text('Pick…'),
                      onPressed: () => _apply(_ExpiryChoice.custom),
                    ),
                  ],
                ),
              ],
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const ValueKey('save-snapshot-edit'),
          onPressed: _changed && error == null
              ? () => Navigator.of(context).pop(
                  _SnapshotEditResult(
                    name: _effectiveName,
                    expiresAt: _expiresAt,
                  ),
                )
              : null,
          child: const Text('Save'),
        ),
      ],
    );
  }

  Future<void> _apply(_ExpiryChoice choice) async {
    final picked = await _resolveExpiryChoice(context, choice, _expiresAt);
    if (!mounted || picked == null) return;
    setState(() => _expiresAt = picked.value);
  }
}

String? _created(Snapshot s) => s.createdAt == null ? null : ago(s.createdAt!);
String? _size(Snapshot s) => s.size == null ? null : formatBytes(s.size!);
String? _expires(Snapshot s) =>
    s.expiresAt == null ? null : formatDate(s.expiresAt!);
