import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/app_messenger.dart';
import '../../../core/confirm_name_dialog.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../shell_layout/widgets/host_list_page.dart';
import '../../storage/providers/volume_actions.dart';
import '../data/project_view.dart';
import '../providers/projects_provider.dart';
import 'limits_dialog.dart';
import 'project_dialog.dart';

const _columns = [
  ListedColumn('Name', mono: true),
  ListedColumn('Host'),
  ListedColumn('Description'),
  ListedColumn('Separate'),
  ListedColumn('Instances'),
  ListedColumn('Memory'),
  ListedColumn('CPUs'),
  ListedColumn('Disk'),
];

/// Of the first of them, Memory.
const _budgets = 5;

/// The Incus projects of every host: `/projects?host=`.
class ProjectsPage extends ConsumerWidget {
  const ProjectsPage({super.key, this.hostId});

  /// The `host` of the URL.
  final String? hostId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final hosts = ref.watch(hostsProvider);
    final picked = pickHosts(hosts.value ?? const [], hostId);
    final reads = [
      for (final host in picked.online)
        (host: host, state: ref.watch(projectsProvider(host.id))),
    ];
    final projects = [
      for (final (:host, :state) in reads)
        for (final p in state.value ?? const <ProjectInfo>[]) (host, p),
    ];
    // Where one can be made: asked, and answered.
    final answered = [
      for (final (:host, :state) in reads)
        if (state.hasValue) host,
    ];
    return HostListPage<List<ProjectInfo>>(
      title: 'Projects',
      actions: [
        if (answered.isNotEmpty)
          FilledButton(
            key: const ValueKey('create-project'),
            onPressed: () => showDialog<void>(
              context: context,
              builder: (_) => ProjectDialog.create(answered),
            ),
            child: const Text('Create project'),
          ),
      ],
      hosts: hosts,
      wanted: hostId,
      reads: reads,
      onHost: (host) => context.go(projectsPath(host: host)),
      onRetry: (host) => ref.invalidate(projectsProvider(host)),
      onRetryHosts: () => ref.invalidate(hostsProvider),
      above: projects.isEmpty
          ? null
          : Text(
              'Memory, CPUs and disk add up the limits given to the instances, '
              'not what they use.',
              style: TextStyle(
                color: Theme.of(context).colorScheme.onSurfaceVariant,
              ),
            ),
      list: projects.isEmpty
          ? null
          : ListedRows(
              columns: _columns,
              rows: [
                for (final (host, p) in projects)
                  (
                    id: 'project:${host.id}/${p.name}',
                    cells: [
                      p.name,
                      host.name,
                      p.description.isEmpty ? '—' : p.description,
                      p.isDefault
                          ? '—'
                          : p.separate
                          ? 'Yes'
                          : 'No',
                      '${p.instances}',
                      p.memoryText,
                      p.cpusText,
                      p.diskText,
                    ],
                  ),
              ],
              bar: (row, column) {
                if (column < _budgets) return null;
                final p = projects[row].$2;
                final part = budgetPart(
                  [p.memory, p.cpus, p.disk][column - _budgets],
                );
                return part == null
                    ? null
                    : (part, '${_columns[column].title} given out');
              },
              menu: (i) =>
                  _ProjectMenu(host: projects[i].$1, project: projects[i].$2),
            ),
      empty: 'No projects.',
    );
  }
}

class _ProjectMenu extends ConsumerWidget {
  const _ProjectMenu({required this.host, required this.project});

  final HostSummary host;
  final ProjectInfo project;

  @override
  Widget build(BuildContext context, WidgetRef ref) =>
      PopupMenuButton<VoidCallback>(
        key: ValueKey('more-project:${host.id}/${project.name}'),
        tooltip: 'Actions for ${project.name}',
        // Over the sidebar too: a press there closes it.
        useRootNavigator: true,
        onSelected: (run) => run(),
        itemBuilder: (_) => [
          rowAction(
            context,
            'edit-project',
            'Edit',
            () => showDialog<void>(
              context: context,
              builder: (_) => ProjectDialog.edit(host, project),
            ),
          ),
          rowAction(
            context,
            'project-limits',
            'Limits',
            () => showDialog<void>(
              context: context,
              builder: (_) =>
                  LimitsDialog((hostId: host.id, project: project.name)),
            ),
          ),
          rowAction(
            context,
            'delete-project',
            'Delete',
            () => _delete(context, ref),
            off: project.keepReason,
          ),
        ],
      );

  Future<void> _delete(BuildContext context, WidgetRef ref) async {
    // The row may be gone before the job ends.
    final actions = ref.read(volumeActionsProvider);
    final api = ref.read(apiProvider).projects;
    final say = failureSayer(context);
    final (hostId, name) = (host.id, project.name);
    final sure = await showDialog<bool>(
      context: context,
      builder: (_) => ConfirmNameDialog(
        name: name,
        action: 'Delete',
        text: [
          'This deletes the empty project $name on ${host.name}.',
          if (project.separate) 'Its own default profile goes with it.',
        ],
      ),
    );
    if (sure != true) return;
    try {
      // The hub looks again whether something has come into it meanwhile.
      await actions.run(
        hostId,
        (_) => api.deleteProject(host: hostId, project: name),
      );
    } on Object catch (error) {
      say("Couldn't delete $name: ${errorMessage(error)}");
    }
  }
}
