import 'package:flutter/foundation.dart' show UniqueKey;

import '../../../api/incus_ui_api.dart';
import '../../instances/data/instance_view.dart';
import 'compute_limits.dart';
import 'create_extras.dart';

/// What `/create` makes: an OCI container, or a Linux one or a VM from an image
/// of the image server.
enum CreateMode { oci, container, vm }

/// One row of a list in the form. [id] stays with it when others are removed.
abstract class FormRow {
  final id = UniqueKey();

  /// Nothing typed: the row isn't checked or sent.
  bool get isBlank;
}

class EnvRow extends FormRow {
  EnvRow({this.name = '', this.value = ''});

  String name;
  String value;

  @override
  bool get isBlank => name.trim().isEmpty && value.isEmpty;
}

class PortRow extends FormRow {
  PortRow({
    this.protocol = PortProtocol.tcp,
    this.host = '',
    this.container = '',
  });

  PortProtocol protocol;
  String host;
  String container;

  @override
  bool get isBlank => host.isEmpty && container.isEmpty;
}

class VolumeRow extends FormRow {
  VolumeRow({
    this.kind = VolumeKind.new2,
    this.pool,
    this.source = '',
    this.path = '',
  });

  VolumeKind kind;

  /// Of a new or existing volume.
  String? pool;

  /// The volume's name, or the host path.
  String source;
  String path;

  @override
  bool get isBlank => source.trim().isEmpty && path.trim().isEmpty;
}

/// Where a new volume goes unless another pool is picked.
String? defaultPool(List<String> pools) =>
    pools.contains('default') ? 'default' : pools.firstOrNull;

/// `registry/repo[:tag]` with a registry the hub has, as its parts, with
/// [noTag] if it has no tag; else null.
({String registry, String image, String tag})? splitReference(
  String text,
  Iterable<String> registries, {
  String noTag = 'latest',
}) {
  final reference = text.trim();
  final slash = reference.indexOf('/');
  if (slash < 0 || reference.contains('@')) return null;
  final registry = reference.substring(0, slash);
  if (!registries.contains(registry)) return null;
  var image = reference.substring(slash + 1);
  var tag = noTag;
  final colon = image.lastIndexOf(':');
  if (colon >= 0) {
    tag = image.substring(colon + 1);
    image = image.substring(0, colon);
  }
  return (registry: registry, image: image, tag: tag);
}

// The hub's rules: backend/crates/server/src/oci/{create,image}.rs.
final _name = RegExp(r'^[A-Za-z]([A-Za-z0-9-]{0,57}[A-Za-z0-9])?$');
final _repoPart = RegExp(r'^[a-z0-9]+((\.|_|__|-+)[a-z0-9]+)*$');
final _tag = RegExp(r'^[A-Za-z0-9_][A-Za-z0-9._-]{0,127}$');
final _envKey = RegExp(r'^[A-Za-z_][A-Za-z0-9_.-]*$');
final _volumeName = RegExp(r'^[A-Za-z0-9][A-Za-z0-9._-]{0,62}$');
final _control = RegExp(r'[\x00-\x1f\x7f-\x9f]');
final _controlButTab = RegExp(r'[\x00-\x08\x0a-\x1f\x7f-\x9f]');

/// Why [text] is refused for its control characters.
String _controlWhy(String text) => text.contains(RegExp(r'[\r\n]'))
    ? "Line breaks aren't allowed."
    : 'Has control characters.';

bool _absolute(String path) =>
    path.startsWith('/') && !path.split('/').contains('..');

int? _port(String text) {
  final port = int.tryParse(text);
  return port != null && port >= 1 && port <= 65535 ? port : null;
}

/// Why the hub would refuse [typed] as the path to mount a volume at.
String? mountPathError(String typed) {
  // As typed: trimming would drop a line break unseen.
  if (_control.hasMatch(typed)) return _controlWhy(typed);
  final path = typed.trim();
  final root = path.split('/').every((part) => part == '' || part == '.');
  return !_absolute(path) || root
      ? "Not an absolute path below '/' without '..'."
      : null;
}

/// Why the hub would refuse [name] for a new instance.
String? nameError(String name) {
  final trimmed = name.trim();
  if (trimmed.length <= 59 && _name.hasMatch(trimmed)) return null;
  return "1 to 59 letters, digits or '-', starting with a letter and not "
      "ending with '-'.";
}

/// The form of an OCI container, as typed. Its host and name are also those of
/// the other modes.
class CreateForm with ComputeLimits {
  CreateForm({
    this.hostId,
    this.name = '',
    this.registry,
    this.image = '',
    this.tag = 'latest',
    this.entrypoint = '',
  });

  String? hostId;

  /// The Incus project it is made in.
  String project = defaultProject;
  String name;
  String? registry;
  String image;
  String tag;
  String entrypoint;
  ProjectRef? get where => switch (hostId) {
    null => null,
    final id => (hostId: id, project: project),
  };
  final env = <EnvRow>[];
  final ports = <PortRow>[];
  final volumes = <VolumeRow>[];

  /// Picked volumes and pools belong to one host.
  void useHost(String id) {
    if (id == hostId) return;
    hostId = id;
    project = defaultProject;
    _dropVolumes();
  }

  /// A project can have its own volumes.
  void useProject(String name) {
    if (name == project) return;
    project = name;
    _dropVolumes();
  }

  void _dropVolumes() {
    for (final volume in volumes) {
      if (volume.kind == VolumeKind.path) continue;
      volume.pool = null;
      if (volume.kind == VolumeKind.existing) volume.source = '';
    }
  }

  /// Give every new volume that has no pool the default one of [pools].
  void usePools(List<String> pools) {
    for (final volume in volumes) {
      if (volume.kind == VolumeKind.new2) volume.pool ??= defaultPool(pools);
    }
  }

  /// If Image has a whole reference with one of [registries], move its registry
  /// and tag to their fields. Without a tag, that becomes [noTag].
  void splitImage(Iterable<String> registries, {String noTag = 'latest'}) {
    final parts = splitReference(image, registries, noTag: noTag);
    if (parts == null) return;
    registry = parts.registry;
    image = parts.image;
    tag = parts.tag;
  }

  /// What the hub would refuse, by field, such as `name` or `ports.0.host`.
  Map<String, String> errors() {
    final errors = <String, String>{};
    void refuse(String field, String why) =>
        errors.putIfAbsent(field, () => why);

    if (hostId == null) refuse('host', 'Pick a host.');
    if (nameError(name) case final why?) refuse('name', why);
    if (registry == null) refuse('registry', 'Pick a registry.');
    var repo = image.trim();
    if (repo.contains('@')) {
      refuse('image', "A digest (@) can't be used. Give a tag.");
    }
    if (registry == 'docker.io' && repo.isNotEmpty && !repo.contains('/')) {
      repo = 'library/$repo';
    }
    if (repo.length > 255 || !repo.split('/').every(_repoPart.hasMatch)) {
      refuse('image', 'Not a repository name.');
    }
    if (!_tag.hasMatch(tag.trim())) refuse('tag', 'Not a tag name.');

    final keys = <String>{};
    for (final (i, row) in env.indexed) {
      if (row.isBlank) continue;
      final key = row.name.trim();
      if (!_envKey.hasMatch(key)) {
        refuse('env.$i.key', 'Not a variable name.');
      } else if (!keys.add(key)) {
        refuse('env.$i.key', 'Given twice.');
      }
      if (_controlButTab.hasMatch(row.value)) {
        refuse('env.$i.value', _controlWhy(row.value));
      }
    }
    if (_controlButTab.hasMatch(entrypoint)) {
      refuse('entrypoint', _controlWhy(entrypoint));
    }
    computeErrors().forEach(refuse);

    final hostPorts = <(PortProtocol, int)>{};
    for (final (i, row) in ports.indexed) {
      if (row.isBlank) continue;
      const range = 'A port from 1 to 65535.';
      final host = _port(row.host);
      if (host == null) {
        refuse('ports.$i.host', range);
      } else if (!hostPorts.add((row.protocol, host))) {
        refuse('ports.$i.host', 'Given twice.');
      }
      if (_port(row.container) == null) refuse('ports.$i.container', range);
    }

    final paths = <String>{};
    for (final (i, row) in volumes.indexed) {
      if (row.isBlank) continue;
      final source = row.source.trim();
      final path = row.path.trim();
      // As typed: trimming would drop a line break unseen.
      if (_control.hasMatch(row.source)) {
        refuse('volumes.$i.source', _controlWhy(row.source));
      }
      if (row.kind == VolumeKind.path) {
        if (!_absolute(source)) {
          refuse('volumes.$i.source', "Not an absolute path without '..'.");
        }
      } else {
        if (!_volumeName.hasMatch(source)) {
          refuse(
            'volumes.$i.source',
            row.kind == VolumeKind.existing
                ? 'Pick a volume.'
                : 'Not a volume name.',
          );
        }
        // An existing volume brings its pool with it.
        if (row.kind == VolumeKind.new2) {
          if (row.pool == null) {
            refuse('volumes.$i.pool', 'Pick a pool.');
          } else if (!_volumeName.hasMatch(row.pool!)) {
            refuse('volumes.$i.pool', 'Not a pool name.');
          }
        }
      }
      if (mountPathError(row.path) case final why?) {
        refuse('volumes.$i.path', why);
      } else if (!paths.add(path)) {
        refuse('volumes.$i.path', 'Given twice.');
      }
    }
    return errors;
  }

  /// Only for a form without [errors].
  CreateInstanceOci toRequest({CreateExtras? extras}) {
    final desc = extras?.description.trim();
    final profiles = extras?.profiles;
    final hasCustomProfiles =
        profiles != null &&
        profiles.isNotEmpty &&
        (profiles.length > 1 || profiles.single != 'default');
    return CreateInstanceOci(
      kind: CreateInstanceOciKind.oci,
      name: name.trim(),
      description: desc == null || desc.isEmpty ? null : desc,
      registry: registry!,
      image: image.trim(),
      tag: tag.trim(),
      entrypoint: entrypoint.trim().isEmpty ? null : entrypoint,
      cpus: cpuCount,
      memoryMib: memoryMib,
      profiles: hasCustomProfiles ? List.of(profiles) : null,
      extraDevices: extras?.toExtraDevices(),
      config: extras?.toConfigEntries(isVm: false, fromIso: false),
      env: [
        for (final row in env)
          if (!row.isBlank) ConfigEntry(key: row.name.trim(), value: row.value),
      ],
      ports: [
        for (final row in ports)
          if (!row.isBlank)
            PortMap(
              protocol: row.protocol,
              host: int.parse(row.host),
              container: int.parse(row.container),
            ),
      ],
      volumes: [
        for (final row in volumes)
          if (!row.isBlank)
            VolumeMount(
              kind: row.kind,
              pool: row.kind == VolumeKind.path ? null : row.pool,
              source: row.source.trim(),
              path: row.path.trim(),
            ),
      ],
    );
  }
}
