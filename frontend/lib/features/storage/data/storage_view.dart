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

String storedKindLabel(StoredKind kind) => switch (kind) {
  StoredKind.filesystem => 'Filesystem',
  StoredKind.block => 'Block',
  StoredKind.iso => 'ISO',
};
