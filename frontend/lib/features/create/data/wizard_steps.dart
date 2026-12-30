import '../../images/data/image_view.dart';
import 'compute_limits.dart';
import 'create_extras.dart';
import 'create_form.dart';
import 'iso_form.dart';
import 'linux_form.dart';

/// Ordered sections of the `/create` wizard.
enum CreateStep {
  basics('basics', 'Basics'),
  source('source', 'Source'),
  resources('resources', 'Resources'),
  network('network', 'Profiles & network'),
  storage('storage', 'Storage & devices'),
  setup('setup', 'Setup'),
  advanced('advanced', 'Advanced'),
  review('review', 'Review');

  const CreateStep(this.id, this.defaultTitle);

  final String id;
  final String defaultTitle;

  String title(CreateMode mode) => switch (this) {
    CreateStep.setup => mode == CreateMode.oci ? 'Environment' : 'Cloud-init',
    _ => defaultTitle,
  };

  String subtitle(CreateMode mode, {required bool fromIso}) => switch (this) {
    CreateStep.basics => 'Instance type, host, project and name.',
    CreateStep.source => switch (mode) {
      CreateMode.oci => 'Container registry, repository, tag and entrypoint.',
      CreateMode.container =>
        'Pick an image from this host or the image server.',
      CreateMode.vm =>
        fromIso
            ? 'Install from an ISO image with Secure Boot and Windows options.'
            : 'Pick a VM image or switch to installing from an ISO.',
    },
    CreateStep.resources =>
      fromIso
          ? 'CPU, memory and required root disk size.'
          : 'Optional CPU, memory and disk limits.',
    CreateStep.network =>
      mode == CreateMode.oci
          ? 'Ordered profiles and host port forwards.'
          : 'Ordered profiles and primary network override.',
    CreateStep.storage =>
      mode == CreateMode.oci
          ? 'Persistent volumes and extra devices.'
          : 'Attach extra volumes, host folders, NICs, ports or GPUs.',
    CreateStep.setup =>
      mode == CreateMode.oci
          ? 'Environment variables passed into the container.'
          : 'First-boot users, SSH keys, packages and custom YAML.',
    CreateStep.advanced => 'Boot behaviour, security options and raw config.',
    CreateStep.review => 'Review your configuration before creating.',
  };
}

/// The steps shown for [mode] and [fromIso]. VM from ISO omits Cloud-init
/// because the installer ignores it.
List<CreateStep> stepsFor(CreateMode mode, {required bool fromIso}) => [
  CreateStep.basics,
  CreateStep.source,
  CreateStep.resources,
  CreateStep.network,
  CreateStep.storage,
  if (!(mode == CreateMode.vm && fromIso)) CreateStep.setup,
  CreateStep.advanced,
  CreateStep.review,
];

/// Which step owns a validation error key from `CreateForm`, `LinuxForm`,
/// `IsoForm` or `CreateExtras`.
CreateStep stepForErrorKey(String key, CreateMode mode) {
  if (key == 'host' || key == 'name' || key == 'description') {
    return CreateStep.basics;
  }
  if (key == 'registry' ||
      key == 'image' ||
      key == 'tag' ||
      key == 'entrypoint' ||
      key == 'iso') {
    return CreateStep.source;
  }
  if (key == 'cpus' || key == 'memory' || key == 'disk') {
    return CreateStep.resources;
  }
  if (key == 'profiles' || key.startsWith('ports')) {
    return CreateStep.network;
  }
  if (key.startsWith('volumes') || key.startsWith('extra_devices')) {
    return CreateStep.storage;
  }
  if (key.startsWith('env') || key == 'user_data') {
    return CreateStep.setup;
  }
  if (key.startsWith('config') || key.startsWith('autostart')) {
    return CreateStep.advanced;
  }
  return CreateStep.basics;
}

/// Concise 1-line summary shown under each step in the step rail.
String stepSummary(
  CreateStep step, {
  required CreateMode mode,
  required bool fromIso,
  required CreateForm form,
  required LinuxForm linux,
  required IsoForm iso,
  required CreateExtras extras,
  required String? hostName,
  required bool readyToCreate,
}) {
  final oci = mode == CreateMode.oci;
  final isVm = mode == CreateMode.vm;
  switch (step) {
    case CreateStep.basics:
      final parts = [
        if (form.name.trim().isNotEmpty) form.name.trim(),
        ?hostName,
      ];
      return parts.isEmpty ? 'Pick host and name' : parts.join(' · ');
    case CreateStep.source:
      if (oci) {
        if (form.image.trim().isEmpty) return 'Pick an image';
        final tag = form.tag.trim();
        return tag.isEmpty ? form.image.trim() : '${form.image.trim()}:$tag';
      }
      if (fromIso) {
        if (iso.iso == null) return 'Pick an ISO';
        return iso.windows ? '${iso.iso!} · Windows' : iso.iso!;
      }
      return linux.local?.label ?? linux.image?.title ?? 'Pick an image';
    case CreateStep.resources:
      final limits = oci ? form : linux;
      final parts = <String>[
        if (limits.cpus.trim().isNotEmpty) '${limits.cpus.trim()} CPU',
        if (limits.memory.trim().isNotEmpty)
          '${limits.memory.trim()} ${limits.unit == MemoryUnit.gib ? 'GiB' : 'MiB'}',
        if (!oci && linux.disk.trim().isNotEmpty)
          '${linux.disk.trim()} GiB disk',
      ];
      if (parts.isEmpty) {
        return fromIso ? 'Disk size required' : 'Profile defaults';
      }
      return parts.join(' · ');
    case CreateStep.network:
      final parts = <String>[
        if (extras.profiles.isNotEmpty) extras.profiles.join(', '),
        if (oci)
          if (form.ports.where((p) => !p.isBlank).isNotEmpty)
            '${form.ports.where((p) => !p.isBlank).length} '
                '${form.ports.where((p) => !p.isBlank).length == 1 ? 'port' : 'ports'}',
        if (!oci && linux.network != null) linux.network!,
      ];
      return parts.isEmpty ? 'Default' : parts.join(' · ');
    case CreateStep.storage:
      final parts = <String>[];
      if (oci) {
        final vCount = form.volumes.where((v) => !v.isBlank).length;
        if (vCount > 0) {
          parts.add('$vCount ${vCount == 1 ? 'volume' : 'volumes'}');
        }
      }
      final dCount = extras.extraDevices.length;
      if (dCount > 0) {
        parts.add('$dCount ${dCount == 1 ? 'device' : 'devices'}');
      }
      return parts.isEmpty ? 'None' : parts.join(' · ');
    case CreateStep.setup:
      if (oci) {
        final count = form.env.where((e) => !e.isBlank).length;
        return count == 0
            ? 'None'
            : '$count ${count == 1 ? 'variable' : 'variables'}';
      }
      return linux.cloudInit ? 'On' : 'Off';
    case CreateStep.advanced:
      final items = extras.advancedHighlights(isVm: isVm, fromIso: fromIso);
      return items.isEmpty ? 'Default' : items.join(', ');
    case CreateStep.review:
      return readyToCreate ? 'Ready to create' : 'Needs required fields';
  }
}

/// Mode display label used in Basics and Review.
String modeLabel(CreateMode mode, {bool fromIso = false}) => switch (mode) {
  CreateMode.oci => 'App image (OCI)',
  CreateMode.container => 'Linux container',
  CreateMode.vm => fromIso ? 'Virtual machine (ISO)' : 'Virtual machine',
};
