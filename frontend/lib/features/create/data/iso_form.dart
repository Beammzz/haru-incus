import '../../../api/incus_ui_api.dart';
import 'create_extras.dart';
import 'linux_form.dart';

/// What a VM from an ISO has beside what [LinuxForm] shares with one from an
/// image: the limits, the profile and the network.
class IsoForm {
  /// "ISO" is chosen, not "Image".
  bool picked = false;

  /// The ISO, with its pool; both null while none is picked.
  String? pool;
  String? iso;

  bool windows = false;
  bool secureBoot = true;

  /// Drop an ISO that isn't among [volumes], those of the picked host.
  void useHost(List<Volume> volumes) {
    final there = volumes.any(
      (v) => v.kind == StoredKind.iso && v.pool == pool && v.name == iso,
    );
    if (!there) pool = iso = null;
  }

  /// What the hub would refuse, by field.
  Map<String, String> errors(LinuxForm linux) => {
    if (iso == null) 'iso': 'Pick an ISO.',
    ...linux.limitErrors(),
    if (linux.disk.trim().isEmpty)
      'disk': 'A VM from an ISO needs a disk size.',
  };

  /// Only for a form without [errors].
  CreateInstanceIso toRequest(
    String name,
    LinuxForm linux, {
    CreateExtras? extras,
  }) {
    final desc = extras?.description.trim();
    final pickedProfiles = extras?.profiles;
    final firstProfile = pickedProfiles != null && pickedProfiles.isNotEmpty
        ? pickedProfiles.first
        : linux.profile;
    return CreateInstanceIso(
      kind: CreateInstanceIsoKind.iso,
      name: name,
      description: desc == null || desc.isEmpty ? null : desc,
      pool: pool!,
      iso: iso!,
      cpus: linux.cpuCount,
      memoryMib: linux.memoryMib,
      diskGib: linux.diskGib!,
      profile: firstProfile,
      profiles: pickedProfiles != null && pickedProfiles.length > 1
          ? List.of(pickedProfiles)
          : null,
      network: linux.network,
      secureBoot: secureBoot,
      windows: windows,
      extraDevices: extras?.toExtraDevices(),
      config: extras?.toConfigEntries(isVm: true, fromIso: true),
    );
  }
}
