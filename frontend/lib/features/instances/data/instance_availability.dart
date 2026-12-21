import '../../../api/incus_ui_api.dart';
import '../../../core/format.dart';
import '../../hosts/data/host_view.dart';

/// Whether an instance's host can take actions, and what to say if not.
class Availability {
  const Availability({required this.online, this.note});

  final bool online;

  /// "last seen 5 min ago", "host pending", …
  final String? note;
}

Availability availabilityOf(
  InstanceSummary instance,
  Map<String, HostSummary> hosts,
) {
  final host = hosts[instance.hostId];
  if (host == null) {
    return instance.stale
        ? const Availability(online: false, note: 'out of date')
        : const Availability(online: true);
  }
  if (host.isOnline) {
    return Availability(
      online: true,
      note: instance.stale ? 'out of date' : null,
    );
  }
  final seen = host.lastContact;
  return Availability(
    online: false,
    note: switch (host.status) {
      HostStatusOffline() when seen != null => 'last seen ${ago(seen)}',
      HostStatusOffline() => 'host offline',
      HostStatusPending() => 'host pending',
      _ => 'host error',
    },
  );
}
