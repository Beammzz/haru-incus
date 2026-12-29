import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/jobs.dart';
import '../../editor/data/editor_target.dart';
import '../../editor/providers/editor_provider.dart';
import '../../instances/data/instance_view.dart';

/// Attaches or removes Incus's `agent:config` drive on a VM so `incus-agent`
/// can be installed from the Screen tab.
class AgentDriveButton extends ConsumerStatefulWidget {
  const AgentDriveButton({super.key, required this.instance});

  final InstanceRef instance;

  @override
  ConsumerState<AgentDriveButton> createState() => _AgentDriveButtonState();
}

class _AgentDriveButtonState extends ConsumerState<AgentDriveButton> {
  bool _busy = false;

  static bool _isAgentDrive(Device device) =>
      device.props.any((p) => p.key == 'source' && p.value == 'agent:config');

  Future<void> _toggle(
    InstanceTarget target,
    Editable editable,
    Device? own,
  ) async {
    final messenger = ScaffoldMessenger.of(context);
    final actions = ref.read(editorActionsProvider);
    setState(() => _busy = true);
    String said;
    try {
      if (own != null) {
        await actions.run(
          target,
          () => target.removeDevice(own.name, editable.version),
        );
        said = 'Agent drive removed.';
      } else {
        await actions.run(
          target,
          () => target.setDevice(
            'agent',
            DeviceUpdate(
              version: editable.version,
              device: const DeviceSpecAgentDisk(
                kind: DeviceSpecAgentDiskKind.agentDisk,
              ),
            ),
          ),
        );
        said = 'Agent drive added.';
      }
    } on ActionFailed catch (error) {
      said = own != null
          ? "Couldn't remove agent drive: $error"
          : "Couldn't add agent drive: $error";
    } on Object catch (error) {
      said = own != null
          ? "Couldn't remove agent drive: ${errorMessage(error)}"
          : "Couldn't add agent drive: ${errorMessage(error)}";
    }
    messenger.showSnackBar(SnackBar(content: Text(said)));
    if (mounted) setState(() => _busy = false);
  }

  @override
  Widget build(BuildContext context) {
    final target = InstanceTarget(
      ref.read(apiProvider).instances,
      widget.instance,
    );
    final editable = ref.watch(editorProvider(target)).value;
    if (editable == null) {
      return OutlinedButton.icon(
        key: const ValueKey('agent-drive'),
        onPressed: null,
        icon: const Icon(Icons.album_outlined),
        label: const Text('Agent drive'),
      );
    }
    final own = editable.devices.where(_isAgentDrive).firstOrNull;
    final ownNames = {for (final d in editable.devices) d.name};
    final inherited = own == null
        ? editable.inherited
              .where((d) => !ownNames.contains(d.name) && _isAgentDrive(d))
              .firstOrNull
        : null;
    if (inherited != null) {
      return Tooltip(
        message: 'Agent drive comes from a profile',
        child: OutlinedButton.icon(
          key: const ValueKey('agent-drive'),
          onPressed: null,
          icon: const Icon(Icons.album),
          label: const Text('Agent drive'),
        ),
      );
    }
    final onPressed = _busy ? null : () => _toggle(target, editable, own);
    if (own != null) {
      return FilledButton.tonalIcon(
        key: const ValueKey('agent-drive'),
        onPressed: onPressed,
        icon: const Icon(Icons.album),
        label: const Text('Remove agent drive'),
      );
    }
    return OutlinedButton.icon(
      key: const ValueKey('agent-drive'),
      onPressed: onPressed,
      icon: const Icon(Icons.album_outlined),
      label: const Text('Add agent drive'),
    );
  }
}
