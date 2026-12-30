import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/form_fields.dart';
import '../../../core/section.dart';
import '../../../core/tokens.dart';
import '../../hosts/data/host_view.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../projects/data/project_view.dart';
import '../../projects/providers/projects_provider.dart';
import '../data/create_extras.dart';
import '../data/create_form.dart';
import 'rows.dart';

/// Step 1: instance type (OCI / Linux container / VM), host, project, name and
/// optional description.
class StepBasics extends ConsumerWidget {
  const StepBasics({
    super.key,
    required this.mode,
    required this.form,
    required this.extras,
    required this.hosts,
    required this.projects,
    required this.options,
    required this.modeChanged,
    required this.errors,
    required this.onPickMode,
    required this.onPickHost,
    required this.onChanged,
  });

  final CreateMode mode;
  final CreateForm form;
  final CreateExtras extras;
  final AsyncValue<List<HostSummary>> hosts;
  final Set<String> projects;
  final HostOptions? options;
  final String? modeChanged;
  final Map<String, String> errors;
  final ValueChanged<CreateMode> onPickMode;
  final ValueChanged<String> onPickHost;
  final VoidCallback onChanged;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final theme = Theme.of(context);
    final all = hosts.value ?? const <HostSummary>[];
    final noVms = options?.vms == false;
    final hostId = form.hostId;
    final projectHint = hostId == null
        ? null
        : ref
              .watch(projectsProvider(hostId))
              .value
              ?.where((p) => p.name == form.project)
              .firstOrNull
              ?.needsText;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Space.lg,
      children: [
        Section(
          title: 'Instance type',
          children: [
            _ModePicker(
              mode: mode,
              noVms: noVms,
              noVmsReason: options?.noVmsReason,
              modeChanged: modeChanged,
              onPick: onPickMode,
            ),
          ],
        ),
        Section(
          title: 'Location & identity',
          children: [
            if (hosts.error case final error?)
              LoadFailed(
                "Couldn't load hosts",
                error,
                retryKey: 'retry-hosts',
                onRetry: () => ref.invalidate(hostsProvider),
              ),
            LayoutBuilder(
              builder: (context, box) {
                final hostField = _hostField(all, errors['host']);
                final nameField = _nameField(errors['name']);
                if (box.maxWidth >= Widths.dialogWide) {
                  return Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    spacing: Space.md,
                    children: [
                      Expanded(child: hostField),
                      Expanded(child: nameField),
                    ],
                  );
                }
                return Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  spacing: Space.md,
                  children: [hostField, nameField],
                );
              },
            ),
            if (projects.length > 1)
              DropdownButtonFormField<String>(
                key: const ValueKey('project'),
                initialValue: form.project,
                isExpanded: true,
                decoration: fieldDecoration(
                  'Project',
                  null,
                ).copyWith(helperText: projectHint, helperMaxLines: 4),
                items: [
                  for (final name in projects)
                    DropdownMenuItem(value: name, child: Text(name)),
                ],
                onChanged: (name) {
                  form.useProject(name!);
                  onChanged();
                },
              ),
            TextFormField(
              key: const ValueKey('description'),
              initialValue: extras.description,
              decoration: fieldDecoration(
                'Description (optional)',
                errors['description'],
              ),
              minLines: 1,
              maxLines: 3,
              onChanged: (text) {
                extras.description = text;
                onChanged();
              },
            ),
            if (all.isEmpty && !hosts.isLoading && hosts.error == null)
              Text(
                'No hosts connected yet.',
                style: theme.textTheme.bodySmall?.copyWith(
                  color: theme.colorScheme.onSurfaceVariant,
                ),
              ),
          ],
        ),
      ],
    );
  }

  Widget _hostField(List<HostSummary> all, String? error) =>
      DropdownButtonFormField<String>(
        key: const ValueKey('host'),
        initialValue: form.hostId,
        isExpanded: true,
        decoration: fieldDecoration('Host', error),
        items: [
          for (final h in all)
            if (h.isOnline || h.id == form.hostId)
              DropdownMenuItem(
                value: h.id,
                child: Text(h.isOnline ? h.name : '${h.name} (offline)'),
              ),
        ],
        onChanged: (id) {
          if (id != null) onPickHost(id);
        },
      );

  Widget _nameField(String? error) => TextFormField(
    key: const ValueKey('name'),
    initialValue: form.name,
    decoration: fieldDecoration('Name', error),
    autocorrect: false,
    onChanged: (text) {
      form.name = text;
      onChanged();
    },
  );
}

class _ModePicker extends StatelessWidget {
  const _ModePicker({
    required this.mode,
    required this.noVms,
    required this.noVmsReason,
    required this.modeChanged,
    required this.onPick,
  });

  final CreateMode mode;
  final bool noVms;
  final String? noVmsReason;
  final String? modeChanged;
  final ValueChanged<CreateMode> onPick;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final noteStyle = theme.textTheme.bodySmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );
    final cards = [
      (
        mode: CreateMode.oci,
        key: 'mode-oci',
        icon: Icons.layers_outlined,
        title: 'App image (OCI)',
        detail: 'Container from Docker Hub, GHCR or another registry.',
        enabled: true,
      ),
      (
        mode: CreateMode.container,
        key: 'mode-container',
        icon: Icons.inventory_2_outlined,
        title: 'Linux container',
        detail: 'System container from the image server or this host.',
        enabled: true,
      ),
      (
        mode: CreateMode.vm,
        key: 'mode-vm',
        icon: Icons.computer_outlined,
        title: 'Virtual machine',
        detail: 'Full VM from a Linux image or an ISO installer.',
        enabled: !noVms,
      ),
    ];

    return Column(
      key: const ValueKey('mode'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Space.sm,
      children: [
        LayoutBuilder(
          builder: (context, box) {
            final tiles = [
              for (final item in cards)
                _ModeCard(
                  key: ValueKey(item.key),
                  icon: item.icon,
                  title: item.title,
                  detail: item.detail,
                  selected: mode == item.mode,
                  enabled: item.enabled,
                  onTap: () => onPick(item.mode),
                ),
            ];
            if (box.maxWidth >= Widths.dialogWide) {
              return IntrinsicHeight(
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  spacing: Space.sm,
                  children: [for (final tile in tiles) Expanded(child: tile)],
                ),
              );
            }
            return Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: Space.sm,
              children: tiles,
            );
          },
        ),
        if (modeChanged case final why?)
          Semantics(liveRegion: true, child: Text(why)),
        if (noVms)
          Text(
            'Virtual machine is off: '
            "${noVmsReason ?? "This host can't run VMs"}",
            style: noteStyle,
          ),
      ],
    );
  }
}

class _ModeCard extends StatelessWidget {
  const _ModeCard({
    super.key,
    required this.icon,
    required this.title,
    required this.detail,
    required this.selected,
    required this.enabled,
    required this.onTap,
  });

  final IconData icon;
  final String title;
  final String detail;
  final bool selected;
  final bool enabled;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final border = selected ? scheme.primary : scheme.outlineVariant;
    final bg = selected
        ? scheme.surfaceContainerHighest
        : scheme.surfaceContainer;

    return Semantics(
      button: true,
      selected: selected,
      enabled: enabled,
      child: Opacity(
        opacity: enabled ? 1.0 : offlineOpacity,
        child: Material(
          color: bg,
          shape: RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(Corner.md),
            side: BorderSide(color: border),
          ),
          child: InkWell(
            borderRadius: BorderRadius.circular(Corner.md),
            onTap: enabled ? onTap : null,
            child: Padding(
              padding: const EdgeInsets.all(Space.md),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: Space.xs,
                children: [
                  Row(
                    spacing: Space.sm,
                    children: [
                      Icon(
                        icon,
                        size: Sizes.icon,
                        color: selected
                            ? scheme.primary
                            : scheme.onSurfaceVariant,
                      ),
                      Expanded(
                        child: Text(
                          title,
                          style: theme.textTheme.bodyMedium?.copyWith(
                            fontWeight: Weights.heading,
                            color: scheme.onSurface,
                          ),
                        ),
                      ),
                    ],
                  ),
                  Text(
                    detail,
                    style: theme.textTheme.bodySmall?.copyWith(
                      color: scheme.onSurfaceVariant,
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}
