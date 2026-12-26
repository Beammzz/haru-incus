import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/form_fields.dart';
import '../../storage/providers/volume_actions.dart';
import '../../storage/widgets/job_dialog.dart';

/// The hub's rule for a new name (`projects/api.rs`).
final _newName = RegExp(r'^[A-Za-z0-9]([A-Za-z0-9.-]{0,38}[A-Za-z0-9])?$');

/// Creates a project on one of some hosts, or edits one.
class ProjectDialog extends ConsumerStatefulWidget {
  const ProjectDialog.create(this.hosts, {super.key}) : project = null;

  ProjectDialog.edit(HostSummary host, ProjectInfo this.project, {super.key})
    : hosts = [host];

  final List<HostSummary> hosts;

  /// As it was when this was opened; null for a new one.
  final ProjectInfo? project;

  @override
  ConsumerState<ProjectDialog> createState() => _ProjectDialogState();
}

class _ProjectDialogState extends ConsumerState<ProjectDialog> {
  late String _host = widget.hosts.first.id;
  final _name = TextEditingController();
  late final _description = TextEditingController(
    text: widget.project?.description,
  );
  bool _separate = false;
  bool _tried = false;

  @override
  void dispose() {
    _name.dispose();
    _description.dispose();
    super.dispose();
  }

  String? get _nameError => _newName.hasMatch(_name.text.trim())
      ? null
      : "1 to 40 letters, digits, '.' or '-', starting and ending with a "
            'letter or digit.';

  VolumeCall? _start() {
    setState(() => _tried = true);
    final api = ref.read(apiProvider).projects;
    final host = _host;
    final description = _description.text.trim();
    if (widget.project case final was?) {
      final body = UpdateProject(description: description);
      return (_) =>
          api.updateProject(host: host, project: was.name, body: body);
    }
    if (_nameError != null) return null;
    final body = CreateProject(
      name: _name.text.trim(),
      description: description,
      separate: _separate,
    );
    return (_) => api.createProject(host: host, body: body);
  }

  @override
  Widget build(BuildContext context) {
    final was = widget.project;
    return JobDialog(
      title: was == null ? 'Create project' : 'Edit ${was.name}',
      action: was == null ? 'Create' : 'Save',
      hostId: _host,
      start: _start,
      children: (enabled) => [
        if (was == null) ...[
          DropdownButtonFormField<String>(
            key: const ValueKey('project-host'),
            initialValue: _host,
            isExpanded: true,
            decoration: fieldDecoration('Host', null),
            items: [
              for (final host in widget.hosts)
                DropdownMenuItem(
                  value: host.id,
                  child: Text(host.name, overflow: TextOverflow.ellipsis),
                ),
            ],
            onChanged: enabled ? (id) => setState(() => _host = id!) : null,
          ),
          TextField(
            key: const ValueKey('project-name'),
            controller: _name,
            enabled: enabled,
            autocorrect: false,
            enableSuggestions: false,
            decoration: fieldDecoration('Name', _tried ? _nameError : null),
            onChanged: (_) => setState(() {}),
          ),
        ],
        TextField(
          key: const ValueKey('project-description'),
          controller: _description,
          enabled: enabled,
          decoration: fieldDecoration('Description', null),
        ),
        if (was == null)
          SwitchListTile(
            key: const ValueKey('project-separate'),
            contentPadding: EdgeInsets.zero,
            title: const Text('Keep separate'),
            subtitle: Text(
              _separate
                  ? 'Its own profiles, images, volumes and buckets. It starts '
                        'with a copy of the default profile, and volumes of '
                        "default can't be used in it."
                  : 'It uses the profiles, images, volumes and buckets of '
                        'default.',
            ),
            value: _separate,
            onChanged: enabled ? (on) => setState(() => _separate = on) : null,
          ),
      ],
    );
  }
}
