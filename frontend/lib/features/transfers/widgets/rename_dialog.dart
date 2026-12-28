import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/form_fields.dart';
import '../../instances/data/instance_view.dart';
import '../../instances/providers/pins_provider.dart';
import '../../storage/widgets/job_dialog.dart';
import '../data/transfer_form.dart';

/// Another name for [instance], which is stopped.
class RenameDialog extends ConsumerStatefulWidget {
  const RenameDialog(this.instance, {super.key});

  final InstanceRef instance;

  @override
  ConsumerState<RenameDialog> createState() => _RenameDialogState();
}

class _RenameDialogState extends ConsumerState<RenameDialog> {
  String _to = '';

  /// Tells the pins how the rename under way ended.
  void Function(bool done)? _pins;

  void _ended(bool done) {
    _pins?.call(done);
    _pins = null;
  }

  @override
  Widget build(BuildContext context) {
    final instance = widget.instance;
    final to = _to.trim();
    final error = to.isEmpty ? null : instanceNameError(to);
    final router = GoRouter.of(context);
    return JobDialog(
      title: 'Rename ${instance.name}',
      action: 'Rename',
      hostId: instance.hostId,
      ready: to.isNotEmpty && error == null && to != instance.name,
      start: () {
        final api = ref.read(apiProvider).instances;
        _pins = ref.read(pinsProvider.notifier).renaming(instance, to);
        return (_) => api.renameInstance(
          host: instance.hostId,
          name: instance.name,
          project: instance.queryProject,
          body: RenameInstance(to: to),
        );
      },
      onFailed: () => _ended(false),
      onDone: () {
        _ended(true);
        // Its page goes with it, unless another one is open by now.
        final open = router.routeInformationProvider.value.uri;
        final here = Uri.parse(instancePath(instance));
        if (open.path == here.path &&
            open.queryParameters['project'] ==
                here.queryParameters['project']) {
          router.go(
            instancePath((
              hostId: instance.hostId,
              project: instance.project,
              name: to,
            )),
          );
        }
      },
      children: (enabled) => [
        TextFormField(
          key: const ValueKey('rename-to'),
          enabled: enabled,
          autofocus: true,
          autocorrect: false,
          enableSuggestions: false,
          decoration: fieldDecoration('New name', error),
          onChanged: (text) => setState(() => _to = text),
        ),
        const Text(
          'The version that its last update kept is renamed with it. Its '
          'usage history starts again.',
        ),
      ],
    );
  }
}
