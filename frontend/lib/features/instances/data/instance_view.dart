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

/// The columns the list can be sorted by.
enum InstanceSort { name, host, type, status, ipv4, image }

/// [list] in the order of [by]; equal ones by name, then host.
List<InstanceSummary> sortInstances(
  Iterable<InstanceSummary> list,
  InstanceSort by, {
  bool descending = false,
}) {
  int text(String a, String b) => a.toLowerCase().compareTo(b.toLowerCase());
  int compare(InstanceSummary a, InstanceSummary b) => switch (by) {
    InstanceSort.name => text(a.name, b.name),
    InstanceSort.host => text(a.hostName, b.hostName),
    InstanceSort.type => text(kindLabel(a.kind), kindLabel(b.kind)),
    InstanceSort.status => text(a.status, b.status),
    InstanceSort.ipv4 => _ipNumber(a).compareTo(_ipNumber(b)),
    InstanceSort.image => text(a.image ?? '', b.image ?? ''),
  };
  return list.toList()..sort((a, b) {
    final order = compare(a, b);
    if (order != 0) return descending ? -order : order;
    final byName = text(a.name, b.name);
    return byName != 0 ? byName : text(a.hostName, b.hostName);
  });
}

/// Its first address, so that .9 comes before .10; those without one last.
int _ipNumber(InstanceSummary i) => i.ipv4.isEmpty
    ? 0x100000000 // more than any
    : i.ipv4.first
          .split('.')
          .fold(0, (sum, part) => sum * 256 + (int.tryParse(part) ?? 0));

/// Whether [nic] is a bridge a container runtime made inside the instance.
bool isInternalNic(String nic) =>
    nic == 'docker0' || nic.startsWith('br-') || nic.startsWith('veth');

/// Host, status and type filters plus free-text search.
class InstanceFilter {
  const InstanceFilter({this.hostId, this.status, this.kind, this.query = ''});

  final String? hostId;
  final String? status;
  final Kind? kind;
  final String query;

  bool get isEmpty =>
      hostId == null && status == null && kind == null && query.isEmpty;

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
