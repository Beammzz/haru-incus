import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' show HostSummary;
import '../../../core/format.dart';
import '../../../core/status_label.dart';
import '../data/host_view.dart';

/// A host's status, with why when it is an error.
class HostStatusLabel extends StatelessWidget {
  const HostStatusLabel(this.host, {super.key});

  final HostSummary host;

  @override
  Widget build(BuildContext context) => StatusLabel(
    tone: host.statusTone,
    text: host.statusText,
    detail: host.statusMessage,
  );
}

/// "now" while it is online, else how long ago it was.
String hostLastSeen(HostSummary host) {
  if (host.isOnline) return 'now';
  final seen = host.lastContact;
  return seen == null ? '—' : ago(seen);
}
