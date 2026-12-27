import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/section.dart';
import '../../instances/data/instance_view.dart';
import 'limits_dialog.dart';

/// On an instance's page: its memory and CPU limits, and the way to change
/// them.
class LimitsCard extends StatelessWidget {
  const LimitsCard({super.key, required this.detail, required this.online});

  final InstanceDetail detail;

  /// Whether its host is.
  final bool online;

  @override
  Widget build(BuildContext context) {
    final ref = detail.summary.ref;
    String limit(String key) =>
        detail.config.where((e) => e.key == key).firstOrNull?.value ??
        'No limit';
    return Section(
      title: 'Limits',
      children: [
        Fact('Memory', limit('limits.memory')),
        Fact('CPUs', limit('limits.cpu')),
        Align(
          alignment: Alignment.centerLeft,
          child: OutlinedButton(
            key: const ValueKey('instance-limits'),
            onPressed: online
                ? () => showDialog<void>(
                    context: context,
                    builder: (_) => LimitsDialog((
                      hostId: ref.hostId,
                      project: ref.project,
                    ), instance: ref.name),
                  )
                : null,
            child: const Text('Change limits'),
          ),
        ),
      ],
    );
  }
}
