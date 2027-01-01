import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/dropdown.dart';
import '../../../core/form_fields.dart';
import '../../create/providers/create_provider.dart' show hostOptionsProvider;
import '../../hosts/data/host_view.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../instances/data/instance_view.dart';
import '../../projects/providers/projects_provider.dart';
import '../../storage/widgets/job_dialog.dart';
import '../data/transfer_form.dart';

/// Copy or move [instance] to another online host via the hub.
class MigrateDialog extends ConsumerStatefulWidget {
  const MigrateDialog(
    this.instance, {
    required this.stopped,
    required this.isVersion,
    super.key,
  });

  final InstanceRef instance;
  final bool stopped;
  final bool isVersion;

  @override
  ConsumerState<MigrateDialog> createState() => _MigrateDialogState();
}

class _MigrateDialogState extends ConsumerState<MigrateDialog> {
  String? _targetHost;
  late String _to = widget.instance.name;
  String _project = 'default';
  String? _pool;
  bool _snapshots = false;
  bool _deleteSource = false;

  @override
  Widget build(BuildContext context) {
    final instance = widget.instance;
    final router = GoRouter.of(context);
    final hosts = [
      for (final h in ref.watch(hostsProvider).value ?? const <HostSummary>[])
        if (h.id != instance.hostId && h.isOnline) h,
    ];
    final selectedOffline =
        _targetHost != null && !hosts.any((h) => h.id == _targetHost);
    final targetId = selectedOffline
        ? null
        : (_targetHost ?? hosts.firstOrNull?.id);
    final targetHost = hosts.where((h) => h.id == targetId).firstOrNull;

    final projectsAsync = targetId == null
        ? null
        : ref.watch(projectsProvider(targetId));
    final projects = [
      for (final p in projectsAsync?.value ?? const <ProjectInfo>[]) p.name,
    ];
    final project = projects.contains(_project) ? _project : 'default';

    final options = targetId == null
        ? null
        : ref.watch(hostOptionsProvider((hostId: targetId, project: project)));
    final pools = options?.value?.pools ?? const <String>[];
    final pool = pools.contains(_pool) ? _pool : pools.firstOrNull;

    final to = _to.trim();
    final nameError = to.isEmpty ? null : instanceNameError(to);
    final canMove = widget.stopped && !widget.isVersion;
    final deleteSource = canMove && _deleteSource;

    return JobDialog(
      title: 'Migrate ${instance.name}',
      action: deleteSource ? 'Move' : 'Copy to host',
      hostId: instance.hostId,
      codeReason: 'Migrating an instance to another host needs a code.',
      ready:
          targetId != null &&
          projectsAsync?.isLoading != true &&
          pool != null &&
          to.isNotEmpty &&
          nameError == null,
      start: () {
        final api = ref.read(apiProvider).instances;
        final body = MigrateInstance(
          targetHost: targetId!,
          to: to == instance.name ? null : to,
          project: project == 'default' ? null : project,
          pool: pool!,
          snapshots: _snapshots,
          deleteSource: deleteSource,
        );
        return (_) => api.migrateInstance(
          host: instance.hostId,
          name: instance.name,
          project: instance.queryProject,
          body: body,
        );
      },
      onDone: _onDone(
        context,
        router: router,
        targetId: targetId ?? '',
        project: project,
        to: to,
        hostName: targetHost?.name ?? targetId ?? '',
        moved: deleteSource,
      ),
      children: (enabled) => [
        if (hosts.isEmpty)
          const Text('No other online host is available.')
        else
          Dropdown<String>(
            key: ValueKey(
              'migrate-host:$targetId:${hosts.map((h) => h.id).join(',')}',
            ),
            value: targetId,
            decoration: fieldDecoration('Destination host', null),
            items: [
              for (final h in hosts)
                DropdownMenuItem(value: h.id, child: Text(h.name)),
            ],
            onChanged: enabled
                ? (id) => setState(() {
                    _targetHost = id;
                    _project = 'default';
                    _pool = null;
                  })
                : null,
          ),
        if (selectedOffline)
          Text(
            'The selected destination host went offline. Pick another host.',
            style: TextStyle(color: Theme.of(context).colorScheme.error),
          ),
        TextFormField(
          key: const ValueKey('migrate-to'),
          initialValue: _to,
          enabled: enabled,
          autocorrect: false,
          enableSuggestions: false,
          decoration: fieldDecoration('Name on destination', nameError),
          onChanged: (text) => setState(() => _to = text),
        ),
        if (projects.length > 1)
          Dropdown<String>(
            key: ValueKey(
              'migrate-project:$targetId:$project:${projects.join(',')}',
            ),
            value: project,
            decoration: fieldDecoration('Destination project', null),
            items: [
              for (final name in projects)
                DropdownMenuItem(value: name, child: Text(name)),
            ],
            onChanged: enabled
                ? (name) => setState(() {
                    _project = name!;
                    _pool = null;
                  })
                : null,
          ),
        Dropdown<String>(
          key: ValueKey('migrate-pool:$targetId:$project:${pools.join(',')}'),
          value: pool,
          decoration: fieldDecoration('Destination pool', null),
          items: [
            for (final p in pools) DropdownMenuItem(value: p, child: Text(p)),
          ],
          onChanged: enabled ? (p) => setState(() => _pool = p) : null,
        ),
        CheckboxListTile(
          key: const ValueKey('migrate-snapshots'),
          contentPadding: EdgeInsets.zero,
          title: const Text('With snapshots'),
          value: _snapshots,
          onChanged: enabled
              ? (value) => setState(() => _snapshots = value!)
              : null,
        ),
        CheckboxListTile(
          key: const ValueKey('migrate-delete-source'),
          contentPadding: EdgeInsets.zero,
          title: const Text('Delete source after transfer (move)'),
          subtitle: Text(
            widget.isVersion
                ? 'Not available for a kept or unfinished version.'
                : widget.stopped
                ? 'Deletes ${instance.name} on the source host only after the '
                      'transfer succeeds.'
                      '${_snapshots ? '' : ' Its snapshots, if any, are deleted '
                                'with it: they are not copied.'}'
                : 'Stop ${instance.name} first to move it.',
          ),
          value: deleteSource,
          onChanged: enabled && canMove
              ? (value) => setState(() => _deleteSource = value!)
              : null,
        ),
        const Text(
          'Attached volumes are not included. The instance is left stopped '
          'with autostart off on the destination host.',
        ),
        if (options?.isLoading == true || projectsAsync?.isLoading == true)
          const LinearProgressIndicator(),
        if (projectsAsync?.error case final why? when !projectsAsync!.isLoading)
          Text(
            "Couldn't load destination projects: ${errorMessage(why)}",
            style: TextStyle(color: Theme.of(context).colorScheme.error),
          ),
        if (options?.error case final why? when !options!.isLoading)
          Text(
            "Couldn't load destination pools: ${errorMessage(why)}",
            style: TextStyle(color: Theme.of(context).colorScheme.error),
          ),
      ],
    );
  }

  VoidCallback _onDone(
    BuildContext context, {
    required GoRouter router,
    required String targetId,
    required String project,
    required String to,
    required String hostName,
    required bool moved,
  }) {
    final messenger = ScaffoldMessenger.of(context);
    final instance = widget.instance;
    return () {
      if (moved && targetId.isNotEmpty) {
        final open = router.routeInformationProvider.value.uri;
        final here = Uri.parse(instancePath(instance));
        if (open.path == here.path &&
            open.queryParameters['project'] ==
                here.queryParameters['project']) {
          router.go(
            instancePath((hostId: targetId, project: project, name: to)),
          );
        }
      }
      if (!messenger.mounted) return;
      final text = moved
          ? 'Moved ${instance.name} to $hostName.'
          : 'Copied ${instance.name} to $hostName as $to.';
      messenger.showSnackBar(SnackBar(content: Text(text)));
    };
  }
}
