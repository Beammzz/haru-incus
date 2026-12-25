import '../../../api/incus_ui_api.dart';
import '../../../core/status_label.dart';

/// Which instance: names are only unique on their host.
typedef InstanceRef = ({String hostId, String name});

extension InstanceRefKey on InstanceRef {
  /// Unique across hosts: `<host id>/<name>`.
  String get key => '$hostId/$name';
}

/// The app route of an instance's page, optionally at one of its tabs.
String instancePath(InstanceRef instance, {String? tab}) =>
    '/hosts/${Uri.encodeComponent(instance.hostId)}'
    '/instances/${Uri.encodeComponent(instance.name)}'
    '${tab == null ? '' : '?tab=$tab'}';

extension InstanceView on InstanceSummary {
  InstanceRef get ref => (hostId: hostId, name: name);

  /// Unique across hosts: `<host id>/<name>`.
  String get key => ref.key;

  bool get isRunning => status == 'Running';

  /// Anything else can be stuck, so it can be force-stopped.
  bool get isStopped => status == 'Stopped';

  /// Incus deletes neither a running nor a paused instance.
  bool get mustStopToDelete => isRunning || status == 'Frozen';

  StatusTone get statusTone => switch (status) {
    'Running' => StatusTone.running,
    'Frozen' => StatusTone.frozen,
    'Error' => StatusTone.error,
    _ => StatusTone.stopped,
  };
}

String kindLabel(Kind kind) => switch (kind) {
  Kind.container => 'Container',
  Kind.vm => 'VM',
  Kind.oci => 'OCI',
};

/// Host, status and type filters plus free-text search.
class InstanceFilter {
  const InstanceFilter({this.hostId, this.status, this.kind, this.query = ''});

  final String? hostId;
  final String? status;
  final Kind? kind;
  final String query;

  bool matches(InstanceSummary i) {
    if (hostId != null && i.hostId != hostId) return false;
    if (status != null && i.status != status) return false;
    if (kind != null && i.kind != kind) return false;
    final q = query.trim().toLowerCase();
    if (q.isEmpty) return true;
    return [
      i.name,
      i.hostName,
      i.image ?? '',
      ...i.ipv4,
    ].any((field) => field.toLowerCase().contains(q));
  }
}
