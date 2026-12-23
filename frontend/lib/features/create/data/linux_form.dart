import 'dart:convert' show utf8;

import '../../../api/incus_ui_api.dart';
import '../../cloud_init/data/cloud_config.dart';
import 'create_form.dart';

enum MemoryUnit { mib, gib }

/// Reading a [LinuxImage] for display.
extension LinuxImageView on LinuxImage {
  /// `Debian 13 (trixie)`, `Alpine 3.22`, `Ubuntu 24.04 (noble), desktop`.
  String get title {
    final number = version;
    final name = number == null ? '$os $release' : '$os $number ($release)';
    return variant == 'default' ? name : '$name, $variant';
  }

  /// Whether every word of [query] is in the title or an alias.
  bool matches(String query) {
    final text = [title, ...search].join(' ').toLowerCase();
    return query.toLowerCase().split(RegExp(r'\s+')).every(text.contains);
  }

  bool fits(CreateMode mode) => mode == CreateMode.vm ? vm : container;
}

final _digits = RegExp(r'^[0-9]+$');

/// The number typed as [text], or null if it isn't one from [min] to [max].
int? _whole(String text, int min, int max) {
  final digits = text.trim();
  final number = _digits.hasMatch(digits) ? int.tryParse(digits) : null;
  return number != null && number >= min && number <= max ? number : null;
}

/// Why the hub would refuse [text] as an instance's cloud-init. Never has any
/// of the text. The rules: backend/crates/server/src/cloud_init/mod.rs.
String? userDataError(String text) {
  if (utf8.encode(text).length > 64 * 1024) return 'At most 64 KiB.';
  var first = text.split('\n').first;
  if (first.endsWith('\r')) first = first.substring(0, first.length - 1);
  if (first.startsWith('#!') || first == '## template: jinja') return null;
  if (first != '#cloud-config') {
    return 'The first line must be #cloud-config, ## template: jinja or #!…';
  }
  return CloudConfig.parse(text).problem?.message;
}

/// The form of a Linux container or VM, as typed. The page has the host, the
/// name and the mode.
class LinuxForm {
  LinuxImage? _image;
  LinuxImage? get image => _image;

  /// One without a cloud-init version switches [cloudInit] off. [userData]
  /// stays.
  set image(LinuxImage? image) {
    _image = image;
    if (image != null && image.cloudAlias == null) cloudInit = false;
  }

  /// Empty limits are the profile's.
  String cpus = '';
  String memory = '';
  MemoryUnit unit = MemoryUnit.gib;

  /// In GiB.
  String disk = '';
  String profile = 'default';

  /// Null: as in the profile.
  String? network;

  /// Stays on while no image is picked.
  bool cloudInit = false;

  /// The cloud-init text. It only counts while [cloudInit] is on.
  String userData = '';

  void switchCloudInit(bool on) {
    cloudInit = on;
    if (on && userData.isEmpty) userData = emptyCloudConfig;
  }

  /// Drop what was picked and isn't on the host with [images] and [options].
  void useHost(List<LinuxImage> images, HostOptions options) {
    // The row of this host: it may fit less than the same one of another.
    image = images.where((i) => i.alias == image?.alias).firstOrNull;
    if (!options.profiles.contains(profile)) profile = 'default';
    if (!options.networks.contains(network)) network = null;
  }

  /// Drop an image that can't be of this type.
  void useMode(CreateMode mode) {
    if (image?.fits(mode) == false) image = null;
  }

  /// What the hub would refuse, by field.
  Map<String, String> errors(CreateMode mode) {
    final errors = <String, String>{};
    if (image?.fits(mode) != true) errors['image'] = 'Pick an image.';

    // The hub's ranges: backend/crates/server/src/images/create.rs.
    void limit(String field, String text, int min, int max) {
      if (text.trim().isEmpty || _whole(text, min, max) != null) return;
      errors[field] = 'A whole number from $min to $max.';
    }

    limit('cpus', cpus, 1, 256);
    switch (unit) {
      case MemoryUnit.mib:
        limit('memory', memory, 64, 1048576);
      case MemoryUnit.gib:
        limit('memory', memory, 1, 1024);
    }
    limit('disk', disk, 1, 65536);
    if (cloudInit) {
      if (userDataError(userData) case final why?) errors['user_data'] = why;
    }
    return errors;
  }

  /// Only for a form without [errors].
  CreateInstance toRequest(String name, CreateMode mode) {
    int? number(String text) => int.tryParse(text.trim());
    final amount = number(memory);
    // The header alone says nothing to cloud-init.
    final hasUserData = cloudInit && userData.trim() != emptyCloudConfig.trim();
    return CreateInstanceImage(
      kind: CreateInstanceImageKind.image,
      name: name,
      type: mode == CreateMode.vm ? ImageType.vm : ImageType.container,
      alias: cloudInit ? image!.cloudAlias! : image!.alias,
      cpus: number(cpus),
      memoryMib: amount == null || unit == MemoryUnit.mib
          ? amount
          : amount * 1024,
      diskGib: number(disk),
      profile: profile,
      network: network,
      userData: hasUserData ? userData : null,
    );
  }
}
