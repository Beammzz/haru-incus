import '../../../api/incus_ui_api.dart';
import '../../../core/status_label.dart';

/// The Incus project that every host has. The hub means it where it names none.
const defaultProject = 'default';

/// Which instance: names are only unique in their host's project.
typedef InstanceRef = ({String hostId, String project, String name});

extension InstanceRefKey on InstanceRef {
  /// Unique across hosts: `<host id>/<name>`, with the project between them
  /// outside of `default`.
  String get key =>
      project == defaultProject ? '$hostId/$name' : '$hostId/$project/$name';

  /// The `project` of a request about it.
  String? get queryProject => project == defaultProject ? null : project;
}

/// A project of a host.
typedef ProjectRef = ({String hostId, String project});

extension ProjectRefQuery on ProjectRef {
  String? get queryProject => project == defaultProject ? null : project;
}

/// The app route of an instance's page, optionally at one of its tabs.
String instancePath(InstanceRef instance, {String? tab, String? view}) {
  final query = [
    if (instance.queryProject case final project?)
      'project=${Uri.encodeQueryComponent(project)}',
    if (tab != null) 'tab=$tab',
    if (view != null) 'view=$view',
  ];
  return '/hosts/${Uri.encodeComponent(instance.hostId)}'
      '/instances/${Uri.encodeComponent(instance.name)}'
      '${query.isEmpty ? '' : '?${query.join('&')}'}';
}

/// The app route of an instance's YAML editor.
String instanceYamlPath(InstanceRef instance) {
  final project = switch (instance.queryProject) {
    final project? => '?project=${Uri.encodeQueryComponent(project)}',
    null => '',
  };
  return '/hosts/${Uri.encodeComponent(instance.hostId)}'
      '/instances/${Uri.encodeComponent(instance.name)}/yaml$project';
}

extension InstanceRemovedRef on AppEventInstanceRemoved {
  InstanceRef get ref =>
      (hostId: hostId, project: project ?? defaultProject, name: name);
}

extension InstanceChangedRef on AppEventInstanceChanged {
  InstanceRef get ref =>
      (hostId: hostId, project: project ?? defaultProject, name: name);
}

extension InstanceView on InstanceSummary {
  InstanceRef get ref => (hostId: hostId, project: inProject, name: name);

  /// Its project; an older hub knows only `default`.
  String get inProject => project ?? defaultProject;

  String get key => ref.key;

  /// Whether it is the version of [other] from before its last swap.
  bool isKeptFor(InstanceRef other) =>
      previousOf == other.name &&
      hostId == other.hostId &&
      inProject == other.project;

  bool get isRunning => status == 'Running';

  bool get isPaused => status == 'Frozen';

  String get statusName => statusNameOf(status);

  /// Anything else can be stuck, so it can be force-stopped.
  bool get isStopped => status == 'Stopped';

  /// Incus deletes neither a running nor a paused instance.
  bool get mustStopToDelete => isRunning || isPaused;

  /// Its IPv4 addresses, the main one first, without those that nothing outside
  /// of it can reach. An older hub doesn't say which is which.
  List<InstanceNetwork> get reachable {
    final all = _networks.where((n) => n.role != NetworkRole.internal);
    return [
      ...all.where((n) => n.role == NetworkRole.main),
      ...all.where((n) => n.role != NetworkRole.main),
    ];
  }

  List<InstanceNetwork> get _networks =>
      networks ??
      [
        for (final address in ipv4)
          InstanceNetwork(nic: '', address: address, role: NetworkRole.other),
      ];

  /// The address to show for it in a list, and the other [reachable] ones: the
  /// first of them, or ([found]) another one that a search for [query] found
  /// it by.
  ({InstanceNetwork network, bool found, List<InstanceNetwork> more})?
  addressFor(String query) {
    final all = reachable;
    final q = query.trim();
    final first = all.firstOrNull;
    if (_ipPart.hasMatch(q) && !(first?.address.contains(q) ?? false)) {
      final hit = [
        ...all,
        ..._networks,
      ].where((n) => n.address.contains(q)).firstOrNull;
      if (hit != null) {
        return (
          network: hit,
          found: true,
          more: [...all.where((n) => n.address != hit.address)],
        );
      }
    }
    return first == null
        ? null
        : (network: first, found: false, more: all.sublist(1));
  }

  StatusTone get statusTone => switch (status) {
    'Running' => StatusTone.running,
    'Frozen' => StatusTone.frozen,
    'Error' => StatusTone.error,
    _ => StatusTone.stopped,
  };
}

/// What the app calls a status of Incus.
String statusNameOf(String status) => status == 'Frozen' ? 'Paused' : status;

final _ipPart = RegExp(r'^[\d.]+$');

String kindLabel(Kind kind) => switch (kind) {
  Kind.container => 'Container',
  Kind.vm => 'VM',
  Kind.oci => 'OCI',
};

/// The columns the list can be sorted by.
enum InstanceSort { name, host, type, status, ipv4, image }

/// [list] in the order of [by]; equal ones by name, then host and project.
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
    InstanceSort.status => text(a.statusName, b.statusName),
    InstanceSort.ipv4 => _ipNumber(a).compareTo(_ipNumber(b)),
    InstanceSort.image => text(a.image ?? '', b.image ?? ''),
  };
  return list.toList()..sort((a, b) {
    final order = compare(a, b);
    if (order != 0) return descending ? -order : order;
    final byName = text(a.name, b.name);
    if (byName != 0) return byName;
    final byHost = text(a.hostName, b.hostName);
    return byHost != 0 ? byHost : text(a.inProject, b.inProject);
  });
}

/// The address it shows, so that .9 comes before .10; those without one last.
int _ipNumber(InstanceSummary i) => switch (i.reachable.firstOrNull) {
  null => 0x100000000, // more than any
  final first =>
    first.address
        .split('.')
        .fold(0, (sum, part) => sum * 256 + (int.tryParse(part) ?? 0)),
};

/// Host, project, status and type filters plus free-text search.
class InstanceFilter {
  const InstanceFilter({
    this.hostId,
    this.project,
    this.status,
    this.kind,
    this.query = '',
  });

  final String? hostId;
  final String? project;
  final String? status;
  final Kind? kind;
  final String query;

  bool get isEmpty =>
      hostId == null &&
      project == null &&
      status == null &&
      kind == null &&
      query.isEmpty;

  bool matches(InstanceSummary i) {
    if (hostId != null && i.hostId != hostId) return false;
    if (project != null && i.inProject != project) return false;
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
