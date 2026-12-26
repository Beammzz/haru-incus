import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/form_fields.dart';
import '../../../core/tokens.dart';
import '../../cloud_init/data/cloud_target.dart';
import '../../cloud_init/widgets/cloud_init_editor.dart';
import '../../cloud_init/widgets/snippet_menu.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../instances/data/instance_view.dart';
import '../data/create_form.dart';
import '../data/linux_form.dart';
import '../providers/create_provider.dart';
import 'image_picker.dart';
import 'rows.dart';

/// From this width on, the limits fit in one line with their hints.
const _oneLineWidth = 560.0;

/// The fields of a Linux container or VM. [images] and [options] are null
/// without a host.
class LinuxFields extends ConsumerWidget {
  const LinuxFields({
    super.key,
    required this.form,
    required this.mode,
    required this.where,
    required this.images,
    required this.options,
    required this.errors,
    required this.onChanged,
    this.onSnippetBusy,
    this.source,
    this.extras,
  });

  final LinuxForm form;
  final CreateMode mode;
  final ProjectRef? where;
  final AsyncValue<List<LinuxImage>>? images;
  final AsyncValue<HostOptions>? options;
  final Map<String, String> errors;
  final VoidCallback onChanged;
  final ValueChanged<bool>? onSnippetBusy;

  /// For a VM from an ISO: in place of the image list, and of cloud-init,
  /// which an installer ignores.
  final Widget? source;
  final Widget? extras;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    const gap = SizedBox(height: Space.lg);
    final reading = images?.isLoading ?? false;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        ?source,
        // Not while it is tried again, which can take 20 s.
        if (images?.error case final error? when !reading && source == null)
          LoadFailed(
            "Couldn't read the image list",
            error,
            retryKey: 'retry-images',
            onRetry: () => ref.invalidate(linuxImagesProvider(where!.hostId)),
          ),
        if (source == null)
          ImagePicker(
            key: const ValueKey('linux-image'),
            images: images?.value,
            mode: mode,
            selected: form.image,
            hint: where == null
                ? 'Pick a host first.'
                : reading
                ? 'Reading the image list…'
                : null,
            error: errors['image'],
            onPicked: (image) {
              form.image = image;
              onChanged();
            },
          ),
        gap,
        _limits(),
        gap,
        if (options?.error case final error? when !options!.isLoading)
          LoadFailed(
            "Couldn't read the host's profiles and networks",
            error,
            retryKey: 'retry-options',
            onRetry: () => ref.invalidate(hostOptionsProvider(where!)),
          ),
        _profile(),
        gap,
        _network(),
        const SizedBox(height: Space.sm),
        ?extras,
        if (extras == null) _cloudInit(),
        if (extras == null && form.cloudInit) ...[
          const SizedBox(height: Space.sm),
          SnippetMenu(
            text: form.userData,
            onBusyChanged: onSnippetBusy,
            onLoad: (text) {
              form.userData = text;
              onChanged();
            },
          ),
          const SizedBox(height: Space.sm),
          CloudInitEditor(
            text: form.userData,
            error: errors['user_data'],
            target: _target(ref),
            onChanged: (text) {
              form.userData = text;
              onChanged();
            },
          ),
        ],
      ],
    );
  }

  /// The architecture is empty until the host's agent has told it.
  CloudTarget? _target(WidgetRef ref) {
    final image = form.image;
    if (image == null) return null;
    final hosts = ref.watch(hostsProvider).value ?? const <HostSummary>[];
    final host = hosts.where((host) => host.id == where?.hostId).firstOrNull;
    return (
      os: image.os,
      release: image.release,
      version: image.version,
      arch: host?.arch ?? '',
    );
  }

  Widget _cloudInit() {
    final image = form.image;
    final canBeOn = image?.cloudAlias != null;
    return SwitchListTile(
      key: const ValueKey('cloud-init'),
      contentPadding: EdgeInsets.zero,
      title: const Text('Cloud-init'),
      subtitle: Text(
        image == null
            ? 'Pick an image first.'
            : canBeOn
            ? 'Sets up users, SSH keys and packages on the first start.'
            : 'This image has no version with cloud-init.',
      ),
      value: form.cloudInit,
      onChanged: canBeOn || form.cloudInit
          ? (on) {
              form.switchCloudInit(on);
              onChanged();
            }
          : null,
    );
  }

  Widget _limits() {
    final vm = mode == CreateMode.vm;
    // Of the profile, else what Incus gives a VM without a limit.
    String hint(String ofVm) =>
        "Empty: the profile's limit, ${vm ? 'or $ofVm' : 'if it has one'}";
    final cpus = _number(
      'cpus',
      'CPUs',
      form.cpus,
      hint('1 CPU'),
      (text) => form.cpus = text,
    );
    final memory = Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Expanded(
          child: _number(
            'memory',
            'Memory',
            form.memory,
            hint('1 GiB'),
            (text) => form.memory = text,
          ),
        ),
        const SizedBox(width: Space.sm),
        SizedBox(width: 112, child: _unit()),
      ],
    );
    final disk = _number(
      'disk',
      'Disk (GiB)',
      form.disk,
      source == null
          ? hint('10 GiB')
          : 'Required: the system is installed on it.',
      (text) => form.disk = text,
    );
    return LayoutBuilder(
      builder: (context, constraints) => constraints.maxWidth < _oneLineWidth
          ? Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: Space.lg,
              children: [cpus, memory, disk],
            )
          : Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: Space.sm,
              children: [
                Expanded(flex: 3, child: cpus),
                Expanded(flex: 5, child: memory),
                Expanded(flex: 3, child: disk),
              ],
            ),
    );
  }

  Widget _number(
    String field,
    String label,
    String value,
    String hint,
    ValueChanged<String> set,
  ) => TextFormField(
    key: ValueKey(field),
    initialValue: value,
    decoration: fieldDecoration(
      label,
      errors[field],
    ).copyWith(helperText: hint, helperMaxLines: 4),
    // Not only digits: 1.5 would become 15.
    keyboardType: TextInputType.number,
    autocorrect: false,
    onChanged: (text) {
      set(text);
      onChanged();
    },
  );

  Widget _unit() => DropdownButtonFormField<MemoryUnit>(
    key: const ValueKey('memory-unit'),
    initialValue: form.unit,
    isExpanded: true,
    decoration: fieldDecoration('Unit', null),
    items: const [
      DropdownMenuItem(value: MemoryUnit.mib, child: Text('MiB')),
      DropdownMenuItem(value: MemoryUnit.gib, child: Text('GiB')),
    ],
    onChanged: (unit) {
      form.unit = unit!;
      onChanged();
    },
  );

  /// Until the host's are known, only the picked one, and off.
  Widget _profile() {
    final known = options?.value?.profiles;
    return DropdownButtonFormField<String>(
      key: const ValueKey('profile'),
      initialValue: form.profile,
      isExpanded: true,
      decoration: fieldDecoration('Profile', null),
      items: [
        for (final profile in known ?? [form.profile])
          DropdownMenuItem(
            value: profile,
            child: Text(profile, overflow: TextOverflow.ellipsis),
          ),
      ],
      onChanged: known == null
          ? null
          : (profile) {
              form.profile = profile!;
              onChanged();
            },
    );
  }

  Widget _network() {
    final known = options?.value?.networks;
    return DropdownButtonFormField<String?>(
      key: const ValueKey('network'),
      initialValue: form.network,
      isExpanded: true,
      decoration: fieldDecoration('Network', null),
      items: [
        const DropdownMenuItem(child: Text('As in the profile')),
        for (final network in known ?? [?form.network])
          DropdownMenuItem(
            value: network,
            child: Text(network, overflow: TextOverflow.ellipsis),
          ),
      ],
      onChanged: known == null
          ? null
          : (network) {
              form.network = network;
              onChanged();
            },
    );
  }
}
