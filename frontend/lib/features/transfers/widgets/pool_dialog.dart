import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/form_fields.dart';
import '../../instances/data/instance_view.dart';
import '../../storage/widgets/job_dialog.dart';

/// Moves [instance], which is stopped, to another of its host's [pools].
class PoolDialog extends ConsumerStatefulWidget {
  const PoolDialog(this.instance, this.pools, {super.key});

  final InstanceRef instance;
  final List<String> pools;

  @override
  ConsumerState<PoolDialog> createState() => _PoolDialogState();
}

class _PoolDialogState extends ConsumerState<PoolDialog> {
  String? _pool;

  @override
  Widget build(BuildContext context) {
    final instance = widget.instance;
    final pool = _pool;
    return JobDialog(
      title: 'Move ${instance.name} to another pool',
      action: 'Move',
      hostId: instance.hostId,
      ready: pool != null,
      start: () {
        final api = ref.read(apiProvider).instances;
        final body = MoveToPool(pool: pool!);
        return (_) => api.moveInstancePool(
          host: instance.hostId,
          name: instance.name,
          project: instance.queryProject,
          body: body,
        );
      },
      children: (enabled) => [
        DropdownButtonFormField<String>(
          key: const ValueKey('move-pool'),
          initialValue: pool,
          isExpanded: true,
          decoration: fieldDecoration('Pool', null),
          items: [
            for (final name in widget.pools)
              DropdownMenuItem(value: name, child: Text(name)),
          ],
          onChanged: enabled ? (name) => setState(() => _pool = name) : null,
        ),
        const Text(
          'Its snapshots and the version that its last update kept go with it.',
        ),
      ],
    );
  }
}
