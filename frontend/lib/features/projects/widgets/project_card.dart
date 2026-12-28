import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/form_fields.dart';
import '../../../core/section.dart';
import '../../instances/data/instance_view.dart';
import '../../storage/widgets/job_dialog.dart';
import '../providers/projects_provider.dart';

/// On an instance's page: its project, and the way to another one.
class ProjectCard extends StatelessWidget {
  const ProjectCard({super.key, required this.summary, required this.online});

  final InstanceSummary summary;

  /// Whether its host is.
  final bool online;

  void _move(BuildContext context) {
    // The page goes before the dialog does.
    final router = GoRouter.of(context);
    showDialog<void>(
      context: context,
      builder: (_) => _MoveDialog(summary.ref, router),
    );
  }

  @override
  Widget build(BuildContext context) {
    final of = summary.previousOf ?? summary.newFor;
    return Section(
      title: 'Project',
      children: [
        Fact('Project', summary.inProject, mono: true),
        if (of != null)
          Text('It moves together with $of.')
        else ...[
          if (!summary.isStopped) const Text('Stop it first to move it.'),
          Align(
            alignment: Alignment.centerLeft,
            child: OutlinedButton(
              key: const ValueKey('move-instance'),
              onPressed: online && summary.isStopped
                  ? () => _move(context)
                  : null,
              child: const Text('Move to project'),
            ),
          ),
        ],
      ],
    );
  }
}

class _MoveDialog extends ConsumerStatefulWidget {
  const _MoveDialog(this.instance, this.router);

  final InstanceRef instance;
  final GoRouter router;

  @override
  ConsumerState<_MoveDialog> createState() => _MoveDialogState();
}

class _MoveDialogState extends ConsumerState<_MoveDialog> {
  String? _to;

  /// The instance has another address now. Unless they went somewhere else
  /// meanwhile, the page follows it.
  void _follow(String to) {
    final (:hostId, :project, :name) = widget.instance;
    final router = widget.router;
    final at = router.routerDelegate.currentConfiguration.uri;
    final old = Uri.parse(instancePath(widget.instance));
    if (at.path != old.path ||
        (at.queryParameters['project'] ?? defaultProject) != project) {
      return;
    }
    router.go(instancePath((hostId: hostId, project: to, name: name)));
  }

  @override
  Widget build(BuildContext context) {
    final instance = widget.instance;
    final read = ref.watch(projectsProvider(instance.hostId));
    final others = [
      for (final p in read.value ?? const <ProjectInfo>[])
        if (p.name != instance.project) p.name,
    ];
    final to = _to ?? others.firstOrNull;
    return JobDialog(
      title: 'Move ${instance.name}',
      action: 'Move',
      hostId: instance.hostId,
      codeReason: 'In that project the instance gets more access to the host.',
      start: () {
        if (to == null) return null;
        final api = ref.read(apiProvider).projects;
        return (_) => api.moveInstance(
          host: instance.hostId,
          name: instance.name,
          project: instance.queryProject,
          body: MoveToProject(to: to),
        );
      },
      onDone: () => _follow(to!),
      children: (enabled) => [
        if (read.hasError && !read.hasValue)
          Text(
            "Couldn't load the projects: ${errorMessage(read.error!)}",
            style: TextStyle(color: Theme.of(context).colorScheme.error),
          )
        else if (!read.hasValue)
          const LinearProgressIndicator()
        else if (others.isEmpty)
          const Text(
            'This host has no other project yet. Create one on the Projects '
            'page.',
          )
        else ...[
          DropdownButtonFormField<String>(
            key: const ValueKey('move-to'),
            initialValue: to,
            isExpanded: true,
            decoration: fieldDecoration('To project', null),
            items: [
              for (final name in others)
                DropdownMenuItem(
                  value: name,
                  child: Text(name, overflow: TextOverflow.ellipsis),
                ),
            ],
            onChanged: enabled ? (name) => setState(() => _to = name) : null,
          ),
          const Text(
            'Its snapshots and the version kept by the last update go with it. '
            'The disk may be copied, which can take a while.',
          ),
        ],
      ],
    );
  }
}
