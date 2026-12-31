import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/form_fields.dart';
import '../../create/providers/create_provider.dart' show hostOptionsProvider;
import '../../editor/data/edit_form.dart' show entryMap;
import '../../editor/providers/editor_provider.dart' show cardNetworksProvider;
import '../../instances/data/instance_view.dart';
import '../../projects/providers/projects_provider.dart';
import '../../storage/widgets/job_dialog.dart';
import '../data/transfer_form.dart';
import '../providers/transfer_actions.dart';

/// A new instance like [instance] (or its [snapshot]), on the same host.
class CopyDialog extends ConsumerStatefulWidget {
  const CopyDialog(this.instance, {this.snapshot, super.key});

  final InstanceRef instance;
  final String? snapshot;

  @override
  ConsumerState<CopyDialog> createState() => _CopyDialogState();
}

class _CopyDialogState extends ConsumerState<CopyDialog> {
  String _to = '';
  late String _project = widget.instance.project;

  /// Null: as the original has it.
  String? _pool;
  bool _snapshots = false;
  final _keep = <String>{};

  @override
  Widget build(BuildContext context) {
    final instance = widget.instance;
    final snapshot = widget.snapshot;
    final host = instance.hostId;
    final to = _to.trim();
    final error = to.isEmpty ? null : instanceNameError(to);
    final source = ref.watch(
      copySourceProvider((instance: instance, snapshot: snapshot)),
    );
    final networks = ref.watch(
      cardNetworksProvider((hostId: host, project: instance.project)),
    );
    final physical = {
      for (final network in networks.value ?? const <Network>[])
        if (network.managed && network.kind == 'physical') network.name,
    };
    final shared = [
      for (final device in source.value?.devices ?? const <Device>[])
        if (sharedDevice(entryMap(device.props), physical) case final what?)
          (device.name, what, entryMap(device.props)['path']),
    ];
    final projects = [
      for (final project
          in ref.watch(projectsProvider(host)).value ?? const <ProjectInfo>[])
        project.name,
    ];
    final pools =
        ref
            .watch(hostOptionsProvider((hostId: host, project: _project)))
            .value
            ?.pools ??
        const <String>[];
    return JobDialog(
      title: snapshot == null
          ? 'Copy ${instance.name}'
          : 'New instance from ${instance.name}/$snapshot',
      action: snapshot == null ? 'Copy' : 'Create',
      hostId: host,
      codeReason: 'A copy that reaches the host needs a code.',
      // Not before what it would share is listed.
      ready:
          source.hasValue &&
          !networks.isLoading &&
          to.isNotEmpty &&
          error == null,
      start: () {
        final api = ref.read(apiProvider).instances;
        final body = CopyInstance(
          to: to,
          snapshot: snapshot,
          project: _project == instance.project ? null : _project,
          pool: pools.contains(_pool) ? _pool : null,
          snapshots: snapshot == null && _snapshots,
          keep: [
            for (final (name, _, _) in shared)
              if (_keep.contains(name)) name,
          ],
        );
        return (_) => api.copyInstance(
          host: host,
          name: instance.name,
          project: instance.queryProject,
          body: body,
        );
      },
      onDone: _sayDone(context, to, snapshot),
      children: (enabled) => [
        TextFormField(
          key: const ValueKey('copy-to'),
          enabled: enabled,
          autocorrect: false,
          enableSuggestions: false,
          decoration: fieldDecoration(
            snapshot == null ? 'Name of the copy' : 'Instance name',
            error,
          ),
          onChanged: (text) => setState(() => _to = text),
        ),
        if (projects.length > 1)
          DropdownButtonFormField<String>(
            key: const ValueKey('copy-project'),
            initialValue: _project,
            isExpanded: true,
            decoration: fieldDecoration('Project', null),
            items: [
              for (final name in projects)
                DropdownMenuItem(value: name, child: Text(name)),
            ],
            onChanged: enabled
                ? (name) => setState(() => _project = name!)
                : null,
          ),
        DropdownButtonFormField<String?>(
          key: ValueKey('copy-pool:$_project:${pools.length}'),
          initialValue: pools.contains(_pool) ? _pool : null,
          isExpanded: true,
          decoration: fieldDecoration('Pool', null),
          items: [
            const DropdownMenuItem(child: Text('As the original')),
            for (final pool in pools)
              DropdownMenuItem(value: pool, child: Text(pool)),
          ],
          onChanged: enabled ? (pool) => setState(() => _pool = pool) : null,
        ),
        if (snapshot == null)
          CheckboxListTile(
            key: const ValueKey('copy-snapshots'),
            contentPadding: EdgeInsets.zero,
            title: const Text('With snapshots'),
            subtitle: const Text(
              'Restoring a copied snapshot brings back the devices it had, also '
              'left-out ones. So snapshots can\'t go along while one holds such '
              'a device.',
            ),
            value: _snapshots,
            onChanged: enabled
                ? (value) => setState(() => _snapshots = value!)
                : null,
          ),
        if (shared.isNotEmpty)
          const Text(
            'The copy would share these with the original, or clash with it. '
            'They are left out unless ticked.',
          ),
        for (final (name, what, path) in shared)
          CheckboxListTile(
            key: ValueKey('keep:$name'),
            contentPadding: EdgeInsets.zero,
            title: Text(name),
            subtitle: Text(path == null ? what : '$what at $path'),
            value: _keep.contains(name),
            onChanged: enabled
                ? (keep) => setState(
                    () => keep! ? _keep.add(name) : _keep.remove(name),
                  )
                : null,
          ),
        const Text(
          'What its profiles give comes along. The copy is not started.',
        ),
        if (source.isLoading) const LinearProgressIndicator(),
        if (source.error case final why? when !source.isLoading)
          Text(
            "Couldn't load what it has: ${errorMessage(why)}",
            style: TextStyle(color: Theme.of(context).colorScheme.error),
          ),
        if (networks.error case final why? when !networks.isLoading)
          Text(
            "Couldn't check physical networks: ${errorMessage(why)}",
            style: TextStyle(color: Theme.of(context).colorScheme.error),
          ),
      ],
    );
  }

  /// Said on whatever page is open once the job is done.
  VoidCallback _sayDone(BuildContext context, String to, String? snapshot) {
    final messenger = ScaffoldMessenger.of(context);
    return () {
      if (!messenger.mounted) return;
      messenger.showSnackBar(
        SnackBar(
          content: Text(
            snapshot == null ? 'Copied to $to.' : 'Created $to from $snapshot.',
          ),
        ),
      );
    };
  }
}
