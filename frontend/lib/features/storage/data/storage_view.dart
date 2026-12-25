import '../../../api/incus_ui_api.dart';
import '../../../core/format.dart';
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
