import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/section.dart';
import '../../../core/tokens.dart';
import '../../cloud_init/data/cloud_target.dart';
import '../../cloud_init/widgets/cloud_init_editor.dart';
import '../../cloud_init/widgets/snippet_menu.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../instances/data/instance_view.dart';
import '../data/create_form.dart';
import '../data/linux_form.dart';
import 'env_fields.dart';

/// Step 6: Environment variables (OCI) or Cloud-init (Linux container / VM from
/// image). Omitted for VMs from an ISO.
class StepSetup extends ConsumerWidget {
  const StepSetup({
    super.key,
    required this.mode,
    required this.where,
    required this.form,
    required this.linux,
    required this.errors,
    required this.onChanged,
    this.onSnippetBusy,
  });

  final CreateMode mode;
  final ProjectRef? where;
  final CreateForm form;
  final LinuxForm linux;
  final Map<String, String> errors;
  final VoidCallback onChanged;
  final ValueChanged<bool>? onSnippetBusy;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    if (mode == CreateMode.oci) {
      return Section(
        children: [
          EnvFields(rows: form.env, errors: errors, onChanged: onChanged),
        ],
      );
    }

    final image = linux.image;
    final own = linux.local;
    final canBeOn = own != null || image?.cloudAlias != null;

    return Section(
      children: [
        SwitchListTile(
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
          value: linux.cloudInit,
          onChanged: canBeOn || linux.cloudInit
              ? (on) {
                  linux.switchCloudInit(on);
                  onChanged();
                }
              : null,
        ),
        if (own != null && !own.cloudInit && linux.cloudInit)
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
        if (linux.cloudInit) ...[
          SnippetMenu(
            text: linux.userData,
            onBusyChanged: onSnippetBusy,
            onLoad: (text) {
              linux.userData = text;
              onChanged();
            },
          ),
          CloudInitEditor(
            text: linux.userData,
            error: errors['user_data'],
            target: _target(ref),
            onChanged: (text) {
              linux.userData = text;
              onChanged();
            },
          ),
        ],
      ],
    );
  }

  CloudTarget? _target(WidgetRef ref) {
    final image = linux.image;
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
}
