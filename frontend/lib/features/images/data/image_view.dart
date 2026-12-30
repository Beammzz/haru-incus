import '../../../api/incus_ui_api.dart';
import '../../create/data/create_form.dart' show CreateMode;

/// The Images page, of [host] or of all hosts.
String imagesPath({String? host}) => Uri(
  path: '/images',
  queryParameters: host == null ? null : {'host': host},
).toString();

/// The Create page with the image [image] of [host] picked.
String createFromImagePath(String host, LocalImage image) => Uri(
  path: '/create',
  queryParameters: {
    'host': host,
    'project': image.project,
    'image': image.fingerprint,
    'kind': image.kind.toJson(),
  },
).toString();

/// What an image was picked for on the Create page: see [createFromImagePath].
typedef ImagePreset = ({
  String host,
  String project,
  String fingerprint,
  ImageType kind,
});

/// The preset in the query of a Create page's address, if it has one.
ImagePreset? imagePreset(Map<String, String> query) {
  final (host, project) = (query['host'], query['project']);
  final (image, kind) = (query['image'], query['kind']);
  if (host == null || project == null || image == null) return null;
  return (
    host: host,
    project: project,
    fingerprint: image,
    kind: kind == ImageType.vm.value ? ImageType.vm : ImageType.container,
  );
}

extension LocalImageView on LocalImage {
  String get shortFingerprint =>
      fingerprint.length > 12 ? fingerprint.substring(0, 12) : fingerprint;

  /// Its names, else the start of its fingerprint.
  String get name => aliases.isEmpty ? shortFingerprint : aliases.join(', ');

  /// Human-readable title for pickers and summaries: its aliases, else its
  /// description, else the start of its fingerprint.
  String get label {
    if (aliases.isNotEmpty) return aliases.join(', ');
    final text = description.trim();
    return text.isEmpty ? shortFingerprint : text;
  }

  /// `OCI`, `VM` or `Container`.
  String get kindText {
    if (oci) return 'OCI';
    return kind == ImageType.vm ? 'VM' : 'Container';
  }

  /// Whether the Linux form can make an instance of [mode] from it. App images
  /// are the OCI form's.
  bool fits(CreateMode mode) =>
      !oci &&
      mode == (kind == ImageType.vm ? CreateMode.vm : CreateMode.container);

  /// The `project` of a request about it.
  String? get queryProject => project == 'default' ? null : project;

  /// Whether a host of [arch] can run it: the hub refuses others. An agent on
  /// 32-bit ARM says `arm` where Incus says `armv7l`.
  bool runsOn(String? arch) {
    String? same(String? name) => name == 'arm' ? 'armv7l' : name;
    return arch != null && same(arch) == same(architecture);
  }

  /// Whether every word of [query] is in its names, description or
  /// fingerprint.
  bool matches(String query) {
    final text = '$name $description $fingerprint'.toLowerCase();
    return query.toLowerCase().split(RegExp(r'\s+')).every(text.contains);
  }
}

/// The images of the project [project] of a host that keeps [all]: its own if
/// it has any, else those of `default`, unless it is [separate] and may only
/// have none of its own yet.
List<LocalImage> imagesOfProject(
  List<LocalImage> all,
  String project, {
  required bool separate,
}) {
  final own = [
    for (final image in all)
      if (image.project == project) image,
  ];
  if (own.isNotEmpty || project == 'default' || separate) return own;
  return [
    for (final image in all)
      if (image.project == 'default') image,
  ];
}

// The hub's rule: backend/crates/server/src/local_images/mod.rs.
final _alias = RegExp(r'^[A-Za-z0-9]([A-Za-z0-9_.:/-]{0,61}[A-Za-z0-9])?$');

/// Why the hub would refuse [name] as a new name of an image.
String? aliasError(String name) {
  final parts = name.split('/');
  final ok =
      _alias.hasMatch(name) &&
      !parts.any((part) => part.isEmpty || part == '.' || part == '..');
  return ok
      ? null
      : "1 to 63 letters, digits, '-', '_', '.', ':' or '/', starting and "
            "ending with a letter or digit, without an empty, '.' or '..' part "
            "between '/'.";
}

/// Why the hub would refuse [text] as the description of an upload.
String? descriptionError(String text) =>
    text.length > 1024 || text.contains(RegExp(r'[\x00-\x1f\x7f-\x9f]'))
    ? 'At most 1024 characters, without control characters.'
    : null;
