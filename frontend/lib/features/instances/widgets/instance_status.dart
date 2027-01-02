import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/status_label.dart';
import '../data/instance_availability.dart';
import '../data/instance_view.dart';

/// The instance's status; amber with a note when its host is not online.
class InstanceStatus extends StatelessWidget {
  const InstanceStatus({
    super.key,
    required this.instance,
    required this.availability,
  });

  final InstanceSummary instance;
  final Availability availability;

  @override
  Widget build(BuildContext context) => StatusLabel(
    // Offline host or stale data: amber, whatever the last known status.
    tone: availability.online && !instance.stale
        ? instance.statusTone
        : StatusTone.offline,
    text: instance.statusName,
    detail: availability.note,
  );
}
