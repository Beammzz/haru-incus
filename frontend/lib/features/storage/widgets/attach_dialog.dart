import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/form_fields.dart';
import '../../create/data/create_form.dart' show mountPathError;
import '../../instances/data/instance_view.dart';
import '../../instances/widgets/project_label.dart';
import 'job_dialog.dart';

/// Attaches [volume] to one of [instances], which can all take it.
class AttachDialog extends StatefulWidget {
  const AttachDialog({
    super.key,
    required this.hostId,
    required this.volume,
    required this.instances,
  });

  final String hostId;
  final Volume volume;
  final List<InstanceSummary> instances;

  @override
  State<AttachDialog> createState() => _AttachDialogState();
}

class _AttachDialogState extends State<AttachDialog> {
  late InstanceRef? _instance = widget.instances.length == 1
      ? widget.instances.single.ref
      : null;
  final _path = TextEditingController();
  bool _tried = false;

  /// Only a filesystem is mounted; a block volume is a disk.
  bool get _mounted => widget.volume.kind == StoredKind.filesystem;

  @override
  void dispose() {
    _path.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => JobDialog(
    title: 'Attach ${widget.volume.name}',
    action: 'Attach',
    hostId: widget.hostId,
    start: () {
      setState(() => _tried = true);
      final instance = _instance;
      if (instance == null || _mounted && mountPathError(_path.text) != null) {
        return null;
      }
      final host = widget.hostId;
      final body = AttachVolume(
        pool: widget.volume.pool,
        volume: widget.volume.name,
        path: _mounted ? _path.text.trim() : null,
      );
      return (storage) => storage.attachVolume(
        host: host,
        project: instance.queryProject,
        name: instance.name,
        body: body,
      );
    },
    children: (enabled) => [
      DropdownButtonFormField<InstanceRef>(
        key: const ValueKey('attach-instance'),
        initialValue: _instance,
        isExpanded: true,
        decoration: fieldDecoration(
          'Instance',
          _tried && _instance == null ? 'Pick an instance.' : null,
        ),
        items: [
          for (final i in widget.instances)
            DropdownMenuItem(
              value: i.ref,
              child: NameWithProject(
                name: Text(i.name, overflow: TextOverflow.ellipsis),
                project: i.project,
              ),
            ),
        ],
        onChanged: enabled
            ? (picked) => setState(() => _instance = picked)
            : null,
      ),
      if (_mounted)
        TextField(
          key: const ValueKey('mount-path'),
          controller: _path,
          enabled: enabled,
          autocorrect: false,
          enableSuggestions: false,
          decoration: fieldDecoration(
            'Path in the instance',
            _tried ? mountPathError(_path.text) : null,
          ),
          onChanged: (_) => setState(() {}),
        ),
    ],
  );
}
