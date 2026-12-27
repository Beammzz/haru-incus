import '../../../api/incus_ui_api.dart' show FileEntry, FileKind;
import '../../hosts/data/host_view.dart';
import '../../instances/data/instance_view.dart';

/// Whose files: an instance's, or without one the host's own. The project is
/// the instance's, null for `default`.
typedef FileOwner = ({String hostId, String? project, String? instance});

extension FileOwnerRef on InstanceRef {
  FileOwner get files =>
      (hostId: hostId, project: queryProject, instance: name);
}

/// The hub's endpoints for files start with this. They take the project too.
String filesEndpoint(FileOwner owner) {
  final host = '/api/v1/hosts/${Uri.encodeComponent(owner.hostId)}';
  final name = owner.instance;
  return name == null
      ? '$host/files'
      : '$host/instances/${Uri.encodeComponent(name)}/files';
}

/// The owner's page, at [below] it and with [query].
String _page(FileOwner owner, String query, {String below = ''}) {
  final page = switch (owner.instance) {
    null => hostPath(owner.hostId),
    final name => instancePath((
      hostId: owner.hostId,
      project: defaultProject,
      name: name,
    )),
  };
  final project = switch (owner.project) {
    null => '',
    final project => 'project=${Uri.encodeQueryComponent(project)}&',
  };
  return '$page$below?$project$query';
}

/// The Files tab at [folder].
String folderPath(FileOwner owner, String folder) =>
    _page(owner, 'tab=files&path=${Uri.encodeComponent(folder)}');

/// The editor of [file] in [folder]. The tab is in it too, as that stays below.
String editorPath(FileOwner owner, String folder, String file) => _page(
  owner,
  'tab=files&path=${Uri.encodeComponent(folder)}'
  '&file=${Uri.encodeComponent(file)}',
  below: '/edit',
);

/// A folder's path as the hub takes it, from the URL: `/` for anything else.
String cleanFolder(String? path) {
  if (path == null || !path.startsWith('/')) return '/';
  final parts = pathParts(path);
  if (parts.any((part) => part == '.' || part == '..')) return '/';
  return '/${parts.join('/')}';
}

List<String> pathParts(String path) => [
  for (final part in path.split('/'))
    if (part.isNotEmpty) part,
];

String joinPath(String folder, String name) =>
    folder == '/' ? '/$name' : '$folder/$name';

/// The folder [folder] is in, null for `/`.
String? parentFolder(String folder) {
  final parts = pathParts(folder);
  return parts.isEmpty ? null : '/${parts.take(parts.length - 1).join('/')}';
}

/// Why [name] can't be a file's name, or null if it can.
String? nameProblem(String name) {
  if (name.isEmpty) return 'Enter a name.';
  if (name.contains('/')) return "A name can't have a / in it.";
  if (name == '.' || name == '..') return "This name can't be used.";
  return null;
}

extension FileView on FileEntry {
  bool get opensFolder =>
      kind == FileKind.folder || targetKind == FileKind.folder;
  bool get opensFile => kind == FileKind.file || targetKind == FileKind.file;

  /// The hub can't be told a name that isn't UTF-8.
  bool get nameKnown => !name.contains('\uFFFD');
}

/// Folders first, then by name.
List<FileEntry> sortedEntries(List<FileEntry> entries) {
  final lower = {for (final e in entries) e: e.name.toLowerCase()};
  return [...entries]..sort((a, b) {
    if (a.opensFolder != b.opensFolder) return a.opensFolder ? -1 : 1;
    final byName = lower[a]!.compareTo(lower[b]!);
    return byName != 0 ? byName : a.name.compareTo(b.name);
  });
}
