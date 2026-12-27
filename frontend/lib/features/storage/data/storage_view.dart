import '../../../api/incus_ui_api.dart';
import '../../../core/format.dart';
import '../../instances/data/instance_view.dart';
import '../../shell_layout/widgets/route_tabs.dart';

/// The tabs of the Storage page, by their name in the URL.
enum StorageTab implements PageTab {
  volumes('Volumes'),
  isos('ISOs'),
  buckets('Buckets');

  const StorageTab(this.label);

  @override
  final String label;

  @override
  bool get isTerminal => false;
}

/// The Storage page on [tab], of [host] or of all hosts.
String storagePath({StorageTab tab = StorageTab.volumes, String? host}) {
  final query = {if (tab != StorageTab.volumes) 'tab': tab.name, 'host': ?host};
  return Uri(
    path: '/storage',
    queryParameters: query.isEmpty ? null : query,
  ).toString();
}

/// An instance in a project of its host, as text: `web`, or `media/web`.
String nameInProject(String project, String name) =>
    project == defaultProject ? name : '$project/$name';

/// What tells a volume or bucket of a pool from others on its host.
String _storedKey(String pool, String project, String name) =>
    project == defaultProject ? '$pool/$name' : '$pool/$name@$project';

String? _query(String project) => project == defaultProject ? null : project;

extension VolumeView on Volume {
  /// An older hub shows only those of `default`.
  String get inProject => project ?? defaultProject;
  String? get queryProject => _query(inProject);
  String get key => _storedKey(pool, inProject, name);

  /// The instances that have it.
  List<InstanceUser> get usedIn =>
      users ??
      [
        for (final name in instances)
          InstanceUser(project: defaultProject, name: name),
      ];

  /// `web, media/web, profile lan`, or a dash.
  String get usedByText => usedBy([
    for (final InstanceUser(:project, :name) in usedIn)
      nameInProject(project, name),
  ], profiles);
}

extension BucketView on Bucket {
  String get inProject => project ?? defaultProject;
  String? get queryProject => _query(inProject);
  String get key => _storedKey(pool, inProject, name);
}

/// A size limit, which there need not be.
String formatLimit(int? bytes) =>
    bytes == null ? 'No limit' : formatBytes(bytes);

final _volumeName = RegExp(r'^[A-Za-z0-9]([A-Za-z0-9._-]{0,61}[A-Za-z0-9])?$');

/// Why the hub would refuse [name] as a volume's new name.
String? volumeNameError(String name) => _volumeName.hasMatch(name.trim())
    ? null
    : "1 to 63 letters, digits, '.', '_' or '-', with a letter or digit at "
          'both ends.';

/// The volume name an ISO gets from the name of its file; empty if nothing of
/// it can be one.
String isoName(String fileName) {
  var name = fileName
      .replaceFirst(RegExp(r'\.iso$', caseSensitive: false), '')
      .replaceAll(RegExp('[^A-Za-z0-9._-]+'), '-');
  final ends = RegExp(r'^[^A-Za-z0-9]+|[^A-Za-z0-9]+$');
  name = name.replaceAll(ends, '');
  if (name.length > 63) name = name.substring(0, 63).replaceAll(ends, '');
  return name;
}

/// What the proxy in front of the hub was measured to pass, in bytes a second.
const _uploadRate = 2900000;

/// How long [bytes], or 6 GB while no file is picked, take to upload from
/// outside the LAN. No bit shifts: the web cuts them to 32 bits.
String uploadTime(int? bytes) {
  final size = bytes ?? 6000000000;
  final String shown;
  if (size >= 1000000000) {
    final tenths = (size + 50000000) ~/ 100000000;
    final rest = tenths % 10 == 0 ? '' : '.${tenths % 10}';
    shown = '${tenths ~/ 10}$rest GB';
  } else {
    shown = '${(size + 500000) ~/ 1000000} MB';
  }
  final seconds = (size + _uploadRate - 1) ~/ _uploadRate;
  final time = seconds < 60
      ? 'Under a minute'
      : 'About ${formatDuration(Duration(minutes: (seconds + 59) ~/ 60))}';
  return '$time for $shown from outside your network';
}

String storedKindLabel(StoredKind kind) => switch (kind) {
  StoredKind.filesystem => 'Filesystem',
  StoredKind.block => 'Block',
  StoredKind.iso => 'ISO',
};

final _bucketName = RegExp(r'^[a-z0-9][a-z0-9.-]{2,62}$');

/// Why the hub would refuse [name] as a new bucket's name.
String? bucketNameError(String name) => _bucketName.hasMatch(name.trim())
    ? null
    : "3 to 63 lowercase letters, digits, '.' or '-', starting with a letter "
          'or digit.';

// `[IPv6]:port`, `IPv4:port` or `:port`; a bare IPv6 has more colons.
final _withPort = RegExp(r'^(\[.*\]|[^:]*):([0-9]+)$');

/// The port of an S3 [address]; without one Incus takes 9000.
int s3Port(String address) {
  final port = _withPort.firstMatch(address)?.group(2);
  return port == null ? 9000 : int.parse(port);
}

/// The host part of an S3 [address], without port and brackets.
String s3Host(String address) {
  final host = _withPort.firstMatch(address)?.group(1) ?? address;
  return host.replaceAll(RegExp(r'[\[\]]'), '');
}

final _nixIdentifier = RegExp(r"^[A-Za-z_][A-Za-z0-9_'-]*$");
const _nixWords = {
  'assert',
  'else',
  'if',
  'in',
  'inherit',
  'let',
  'or',
  'rec',
  'then',
  'with',
};

/// [name] as a name in a Nix attribute path, in quotes if it has to be.
String nixName(String name) {
  if (_nixIdentifier.hasMatch(name) && !_nixWords.contains(name)) return name;
  final escaped = name
      .replaceAll(r'\', r'\\')
      .replaceAll('"', r'\"')
      .replaceAll(r'${', r'\${');
  return '"$escaped"';
}

/// The line of a host's flake that lets [port] in on [interface].
String firewallLine(String interface, int port) =>
    'networking.firewall.interfaces.${nixName(interface)}'
    '.allowedTCPPorts = [ $port ];';

/// The managed bridges with an IPv4 address: what S3 can be on.
List<Network> s3Bridges(List<Network> networks) => [
  for (final n in networks)
    if (n.managed &&
        n.kind == 'bridge' &&
        n.ipv4.address != null &&
        !n.ipv4.address!.startsWith('0.0.0.0'))
      n,
];
