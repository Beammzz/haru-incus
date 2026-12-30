import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/form_fields.dart';
import '../../../core/section.dart';
import '../../../core/tokens.dart';
import '../../instances/data/instance_view.dart';
import '../data/create_extras.dart';
import '../data/create_form.dart';
import '../data/linux_form.dart';
import '../providers/create_provider.dart';
import 'port_fields.dart';
import 'rows.dart';

/// Step 4: ordered profiles, primary network (Linux/VM), and ports (OCI).
class StepNetwork extends ConsumerWidget {
  const StepNetwork({
    super.key,
    required this.mode,
    required this.where,
    required this.form,
    required this.linux,
    required this.extras,
    required this.options,
    required this.errors,
    required this.onChanged,
  });

  final CreateMode mode;
  final ProjectRef? where;
  final CreateForm form;
  final LinuxForm linux;
  final CreateExtras extras;
  final AsyncValue<HostOptions>? options;
  final Map<String, String> errors;
  final VoidCallback onChanged;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final oci = mode == CreateMode.oci;
    final knownProfiles = options?.value?.profiles;
    final knownNetworks = options?.value?.networks;
    final remaining = [
      for (final p in knownProfiles ?? const <String>[])
        if (!extras.profiles.contains(p)) p,
    ];

    void syncLinuxProfile() {
      if (extras.profiles.isNotEmpty) {
        linux.profile = extras.profiles.first;
      }
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Space.lg,
      children: [
        if (options?.error case final error? when !options!.isLoading)
          LoadFailed(
            "Couldn't read the host's profiles and networks",
            error,
            retryKey: 'retry-options',
            onRetry: () => ref.invalidate(hostOptionsProvider(where!)),
          ),
        Section(
          title: 'Profiles',
          children: [
            Text(
              'Profiles apply in order; later profiles override earlier ones.',
              style: theme.textTheme.bodySmall?.copyWith(
                color: scheme.onSurfaceVariant,
              ),
            ),
            if (errors['profiles'] case final err?)
              Text(err, style: TextStyle(color: scheme.error)),
            // Single-profile quick switcher when there is only one profile
            // selected, OR ordered list when multiple profiles are applied.
            if (extras.profiles.length <= 1)
              DropdownButtonFormField<String>(
                key: const ValueKey('profile'),
                initialValue: extras.profiles.isEmpty
                    ? null
                    : extras.profiles.first,
                isExpanded: true,
                decoration: fieldDecoration('Primary profile', null),
                items: [
                  for (final p in knownProfiles ?? extras.profiles)
                    DropdownMenuItem(
                      value: p,
                      child: Text(p, overflow: TextOverflow.ellipsis),
                    ),
                ],
                onChanged: knownProfiles == null
                    ? null
                    : (profile) {
                        if (profile == null) return;
                        extras.profiles
                          ..clear()
                          ..add(profile);
                        syncLinuxProfile();
                        onChanged();
                      },
              )
            else
              DecoratedBox(
                decoration: BoxDecoration(
                  border: Border.all(color: scheme.outlineVariant),
                  borderRadius: BorderRadius.circular(Corner.md),
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    for (final (i, profile) in extras.profiles.indexed) ...[
                      if (i > 0) const Divider(),
                      Padding(
                        padding: const EdgeInsets.symmetric(
                          horizontal: Space.md,
                          vertical: Space.xs,
                        ),
                        child: Row(
                          spacing: Space.sm,
                          children: [
                            Text(
                              '${i + 1}.',
                              style: theme.textTheme.bodySmall?.copyWith(
                                color: scheme.onSurfaceVariant,
                              ),
                            ),
                            Expanded(
                              child: Text(
                                profile,
                                style: codeStyle,
                                overflow: TextOverflow.ellipsis,
                              ),
                            ),
                            IconButton(
                              key: ValueKey('profile-up-$i'),
                              tooltip: 'Move up',
                              visualDensity: VisualDensity.compact,
                              iconSize: Sizes.iconSmall,
                              onPressed: i == 0
                                  ? null
                                  : () {
                                      final moved = extras.profiles.removeAt(i);
                                      extras.profiles.insert(i - 1, moved);
                                      syncLinuxProfile();
                                      onChanged();
                                    },
                              icon: const Icon(Icons.arrow_upward),
                            ),
                            IconButton(
                              key: ValueKey('profile-down-$i'),
                              tooltip: 'Move down',
                              visualDensity: VisualDensity.compact,
                              iconSize: Sizes.iconSmall,
                              onPressed: i == extras.profiles.length - 1
                                  ? null
                                  : () {
                                      final moved = extras.profiles.removeAt(i);
                                      extras.profiles.insert(i + 1, moved);
                                      syncLinuxProfile();
                                      onChanged();
                                    },
                              icon: const Icon(Icons.arrow_downward),
                            ),
                            IconButton(
                              key: ValueKey('profile-remove-$i'),
                              tooltip: 'Remove profile',
                              visualDensity: VisualDensity.compact,
                              iconSize: Sizes.iconSmall,
                              onPressed: extras.profiles.length <= 1
                                  ? null
                                  : () {
                                      extras.profiles.removeAt(i);
                                      syncLinuxProfile();
                                      onChanged();
                                    },
                              icon: const Icon(Icons.close),
                            ),
                          ],
                        ),
                      ),
                    ],
                  ],
                ),
              ),
            if (remaining.isNotEmpty)
              Align(
                alignment: Alignment.centerLeft,
                child: PopupMenuButton<String>(
                  key: const ValueKey('profile-add'),
                  onSelected: (profile) {
                    extras.profiles.add(profile);
                    syncLinuxProfile();
                    onChanged();
                  },
                  itemBuilder: (_) => [
                    for (final p in remaining)
                      PopupMenuItem(
                        value: p,
                        child: Text(p, style: codeStyle),
                      ),
                  ],
                  child: const Padding(
                    padding: EdgeInsets.symmetric(
                      vertical: Space.xs,
                      horizontal: Space.xs,
                    ),
                    child: Row(
                      mainAxisSize: MainAxisSize.min,
                      spacing: Space.xs,
                      children: [
                        Icon(Icons.add, size: Sizes.iconSmall),
                        Text('Add another profile'),
                      ],
                    ),
                  ),
                ),
              ),
          ],
        ),
        if (!oci)
          Section(
            title: 'Network',
            children: [
              DropdownButtonFormField<String?>(
                key: const ValueKey('network'),
                initialValue: linux.network,
                isExpanded: true,
                decoration: fieldDecoration('Primary network (eth0)', null),
                items: [
                  const DropdownMenuItem(child: Text('As in the profile')),
                  for (final network in knownNetworks ?? [?linux.network])
                    DropdownMenuItem(
                      value: network,
                      child: Text(network, overflow: TextOverflow.ellipsis),
                    ),
                ],
                onChanged: knownNetworks == null
                    ? null
                    : (network) {
                        linux.network = network;
                        onChanged();
                      },
              ),
            ],
          ),
        if (oci)
          Section(
            children: [
              PortFields(
                rows: form.ports,
                errors: errors,
                onChanged: onChanged,
              ),
            ],
          ),
      ],
    );
  }
}
