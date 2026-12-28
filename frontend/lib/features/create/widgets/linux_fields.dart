import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/form_fields.dart';
import '../../../core/tokens.dart';
import '../../cloud_init/data/cloud_target.dart';
import '../../cloud_init/widgets/cloud_init_editor.dart';
import '../../cloud_init/widgets/snippet_menu.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../images/providers/images_provider.dart';
import '../../instances/data/instance_view.dart';
import '../data/create_form.dart';
import '../data/linux_form.dart';
import 'compute_fields.dart';
import '../providers/create_provider.dart';
import 'image_picker.dart';
import 'rows.dart';

/// The fields of a Linux container or VM. [images] and [options] are null
/// without a host.
class LinuxFields extends ConsumerWidget {
  const LinuxFields({
    super.key,
    required this.form,
    required this.mode,
    required this.where,
    required this.images,
    required this.local,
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

  /// The images that the host keeps for the project.
  final AsyncValue<List<LocalImage>>? local;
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
        // An older hub has no such list: there is nothing to offer then.
        if (local?.error case final error?
            when !local!.isLoading &&
                errorCode(error) != 'hub_too_old' &&
                source == null)
          LoadFailed(
            "Couldn't read the images on this host",
            error,
            retryKey: 'retry-local-images',
            onRetry: () => ref.invalidate(imagesProvider(where!.hostId)),
          ),
        if (source == null)
          ImagePicker(
            key: const ValueKey('linux-image'),
            images: images?.value,
            local: local?.value ?? const [],
            mode: mode,
            selected: form.image,
            selectedLocal: form.local,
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
            onPickedLocal: (image) {
              form.local = image;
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
    final own = form.local;
    // One of the host's can be tried, whatever it says.
    final canBeOn = own != null || image?.cloudAlias != null;
    final toggle = SwitchListTile(
      key: const ValueKey('cloud-init'),
      contentPadding: EdgeInsets.zero,
      title: const Text('Cloud-init'),
      subtitle: Text(
        image == null && own == null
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
    if (own == null || own.cloudInit || !form.cloudInit) return toggle;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        toggle,
        const Row(
          spacing: Space.sm,
          children: [
            Icon(Icons.warning_amber_outlined, size: Sizes.icon),
            Expanded(
              child: Text(
                "This image doesn't say that it has cloud-init. Without it, "
                'the text does nothing.',
              ),
            ),
          ],
        ),
      ],
    );
  }

  Widget _limits() {
    final vm = mode == CreateMode.vm;
    // Of the profile, else what Incus gives a VM without a limit.
    String hint(String ofVm) =>
        "Empty: the profile's limit, ${vm ? 'or $ofVm' : 'if it has one'}";
    return ComputeFields(
      limits: form,
      errors: errors,
      cpuHint: hint('1 CPU'),
      memoryHint: hint('1 GiB'),
      onChanged: onChanged,
      disk: NumberField(
        field: 'disk',
        label: 'Disk (GiB)',
        value: form.disk,
        hint: source == null
            ? hint('10 GiB')
            : 'Required: the system is installed on it.',
        error: errors['disk'],
        onChanged: (text) {
          form.disk = text;
          onChanged();
        },
      ),
    );
  }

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
