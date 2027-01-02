import '../../../api/incus_ui_api.dart';

String? _image(InstanceDetail detail, String property) => detail.config
    .where((entry) => entry.key == 'image.$property')
    .firstOrNull
    ?.value;

/// The variant of an image that [image] is with cloud-init: the last part of
/// its `cloud_alias`, as in `debian/trixie/cloud`.
String? _cloudVariant(LinuxImage image) => image.cloudAlias?.split('/').last;

/// The one of [images] that the instance was made from, by what Incus copied
/// from its image.
LinuxImage? madeFrom(InstanceDetail detail, List<LinuxImage> images) {
  final os = _image(detail, 'os')?.toLowerCase();
  final release = _image(detail, 'release');
  final variant = _image(detail, 'variant');
  return images
      .where(
        (image) =>
            image.os.toLowerCase() == os &&
            image.release == release &&
            (image.variant == variant || _cloudVariant(image) == variant),
      )
      .firstOrNull;
}

/// Whether anything is set that only cloud-init reads.
bool hasCloudInitSettings(InstanceDetail detail) => detail.config.any(
  (entry) =>
      entry.key.startsWith('cloud-init.') ||
      const {
        'user.user-data',
        'user.vendor-data',
        'user.network-config',
      }.contains(entry.key),
);

/// Which alias of [image] to rebuild from: the one with cloud-init if the
/// instance has settings for it or was made from one.
String rebuildAlias(InstanceDetail detail, LinuxImage image) {
  final cloud =
      hasCloudInitSettings(detail) ||
      (_image(detail, 'variant')?.startsWith('cloud') ?? false);
  return (cloud ? image.cloudAlias : null) ?? image.alias;
}
