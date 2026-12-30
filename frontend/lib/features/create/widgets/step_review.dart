import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/section.dart';
import '../../../core/tokens.dart';
import '../../images/data/image_view.dart';
import '../data/compute_limits.dart';
import '../data/create_extras.dart';
import '../data/create_form.dart';
import '../data/iso_form.dart';
import '../data/linux_form.dart';
import '../data/wizard_steps.dart';

/// Step 8: full summary of everything configured across the wizard, with Edit
/// shortcuts back to any section and a host-access notice when a fresh TOTP
/// will be requested.
class StepReview extends StatelessWidget {
  const StepReview({
    super.key,
    required this.mode,
    required this.fromIso,
    required this.form,
    required this.linux,
    required this.iso,
    required this.extras,
    required this.hostName,
    required this.errors,
    required this.onJump,
  });

  final CreateMode mode;
  final bool fromIso;
  final CreateForm form;
  final LinuxForm linux;
  final IsoForm iso;
  final CreateExtras extras;
  final String? hostName;
  final Map<String, String> errors;
  final ValueChanged<CreateStep> onJump;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final oci = mode == CreateMode.oci;
    final isVm = mode == CreateMode.vm;
    final limits = oci ? form : linux;
    final envCount = form.env.where((e) => !e.isBlank).length;
    final portRows = form.ports.where((p) => !p.isBlank).toList();
    final volumeRows = form.volumes.where((v) => !v.isBlank).toList();
    final advancedItems = extras.advancedHighlights(
      isVm: isVm,
      fromIso: fromIso,
    );
    final opensHost =
        (oci && form.volumes.any((v) => v.kind == VolumeKind.path)) ||
        extras.needsHostAccess(isVm: isVm, fromIso: fromIso);

    Widget editAction(CreateStep step) => TextButton(
      key: ValueKey('review-edit-${step.id}'),
      onPressed: () => onJump(step),
      child: const Text('Edit'),
    );

    final errorSteps = <CreateStep>{
      for (final key in errors.keys) stepForErrorKey(key, mode),
    };

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Space.lg,
      children: [
        if (errorSteps.isNotEmpty)
          Section(
            children: [
              Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: Space.sm,
                children: [
                  Icon(
                    Icons.error_outline,
                    size: Sizes.icon,
                    color: scheme.error,
                  ),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: Space.xs,
                      children: [
                        Text(
                          'Some steps need attention before creating:',
                          style: TextStyle(
                            color: scheme.error,
                            fontWeight: Weights.heading,
                          ),
                        ),
                        Wrap(
                          spacing: Space.sm,
                          runSpacing: Space.xs,
                          children: [
                            for (final step in errorSteps)
                              OutlinedButton(
                                key: ValueKey('review-fix-${step.id}'),
                                onPressed: () => onJump(step),
                                child: Text('Fix ${step.title(mode)}'),
                              ),
                          ],
                        ),
                      ],
                    ),
                  ),
                ],
              ),
            ],
          ),
        if (opensHost)
          Section(
            children: [
              Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: Space.sm,
                children: [
                  Icon(
                    Icons.verified_user_outlined,
                    size: Sizes.icon,
                    color: scheme.primary,
                  ),
                  const Expanded(
                    child: Text(
                      'This configuration gives access to the host. Creating '
                      'it will ask for a fresh 6-digit code.',
                    ),
                  ),
                ],
              ),
            ],
          ),
        Section(
          title: 'Basics',
          action: editAction(CreateStep.basics),
          children: [
            Fact('Type', modeLabel(mode, fromIso: fromIso)),
            Fact('Host', hostName ?? 'Not selected'),
            if (form.project != 'default')
              Fact('Project', form.project, mono: true),
            Fact(
              'Name',
              form.name.trim().isEmpty ? 'Not set' : form.name.trim(),
              mono: form.name.trim().isNotEmpty,
            ),
            if (extras.description.trim().isNotEmpty)
              Fact('Description', extras.description.trim()),
          ],
        ),
        Section(
          title: 'Source',
          action: editAction(CreateStep.source),
          children: [
            if (oci) ...[
              Fact(
                'Image',
                form.image.trim().isEmpty
                    ? 'Not set'
                    : '${form.registry ?? ''}/${form.image.trim()}:${form.tag.trim()}',
                mono: form.image.trim().isNotEmpty,
              ),
              if (form.entrypoint.trim().isNotEmpty)
                Fact('Entrypoint', form.entrypoint.trim(), mono: true),
            ] else if (fromIso) ...[
              Fact(
                'ISO',
                iso.iso == null ? 'Not selected' : '${iso.pool}/${iso.iso}',
                mono: iso.iso != null,
              ),
              Fact('Secure Boot', iso.secureBoot ? 'On' : 'Off'),
              Fact('Windows', iso.windows ? 'On (adds TPM)' : 'Off'),
            ] else ...[
              Fact(
                'Image',
                linux.local?.label ?? linux.image?.title ?? 'Not selected',
                mono:
                    linux.local != null &&
                    linux.local!.aliases.isEmpty &&
                    linux.local!.description.trim().isEmpty,
              ),
              if (linux.local != null) const Fact('Origin', 'On this host'),
            ],
          ],
        ),
        Section(
          title: 'Resources',
          action: editAction(CreateStep.resources),
          children: [
            Fact(
              'CPUs',
              limits.cpus.trim().isEmpty
                  ? (isVm ? 'Profile default (or 1 CPU)' : 'Profile default')
                  : limits.cpus.trim(),
            ),
            Fact(
              'Memory',
              limits.memory.trim().isEmpty
                  ? (isVm ? 'Profile default (or 1 GiB)' : 'Profile default')
                  : '${limits.memory.trim()} '
                        '${limits.unit == MemoryUnit.gib ? 'GiB' : 'MiB'}',
            ),
            if (!oci)
              Fact(
                'Root disk',
                linux.disk.trim().isEmpty
                    ? (fromIso
                          ? 'Required'
                          : isVm
                          ? 'Profile default (or 10 GiB)'
                          : 'Profile default')
                    : '${linux.disk.trim()} GiB',
              ),
          ],
        ),
        Section(
          title: 'Profiles & network',
          action: editAction(CreateStep.network),
          children: [
            Fact(
              'Profiles',
              extras.profiles.isEmpty ? 'None' : extras.profiles.join(', '),
              mono: extras.profiles.isNotEmpty,
            ),
            if (!oci)
              Fact(
                'Network',
                linux.network ?? 'As in the profile',
                mono: linux.network != null,
              ),
            if (oci)
              Fact(
                'Ports',
                portRows.isEmpty
                    ? 'None'
                    : portRows
                          .map(
                            (p) =>
                                '${p.protocol.name.toUpperCase()} ${p.host}→${p.container}',
                          )
                          .join(', '),
                mono: portRows.isNotEmpty,
              ),
          ],
        ),
        Section(
          title: 'Storage & devices',
          action: editAction(CreateStep.storage),
          children: [
            if (oci)
              Fact(
                'Volumes',
                volumeRows.isEmpty
                    ? 'None'
                    : volumeRows
                          .map((v) => '${v.source.trim()} → ${v.path.trim()}')
                          .join(', '),
                mono: volumeRows.isNotEmpty,
              ),
            Fact(
              'Extra devices',
              extras.extraDevices.isEmpty
                  ? 'None'
                  : extras.extraDevices
                        .map((d) => '${d.name} (${d.summary()})')
                        .join(', '),
              mono: extras.extraDevices.isNotEmpty,
            ),
          ],
        ),
        if (!fromIso)
          Section(
            title: CreateStep.setup.title(mode),
            action: editAction(CreateStep.setup),
            children: [
              if (oci)
                Fact(
                  'Variables',
                  envCount == 0
                      ? 'None'
                      : '$envCount ${envCount == 1 ? 'variable' : 'variables'}',
                )
              else
                Fact('Cloud-init', linux.cloudInit ? 'On' : 'Off'),
            ],
          ),
        Section(
          title: 'Advanced',
          action: editAction(CreateStep.advanced),
          children: [
            Fact(
              'Options',
              advancedItems.isEmpty
                  ? 'Profile defaults'
                  : advancedItems.join(' · '),
            ),
          ],
        ),
      ],
    );
  }
}
