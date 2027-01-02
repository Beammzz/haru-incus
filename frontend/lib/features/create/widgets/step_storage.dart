import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/section.dart';
import '../../../core/tag.dart';
import '../../../core/tokens.dart';
import '../../instances/data/instance_view.dart';
import '../data/create_extras.dart';
import '../data/create_form.dart';
import '../providers/create_provider.dart';
import 'extra_device_dialog.dart';
import 'rows.dart';
import 'volume_fields.dart';

/// Step 5: OCI volumes (for OCI) and extra devices (volumes, host paths, NICs,
/// port forwards, GPUs) for any instance type.
class StepStorage extends ConsumerWidget {
  const StepStorage({
    super.key,
    required this.mode,
    required this.where,
    required this.form,
    required this.extras,
    required this.options,
    required this.errors,
    required this.onChanged,
  });

  final CreateMode mode;
  final ProjectRef? where;
  final CreateForm form;
  final CreateExtras extras;
  final AsyncValue<HostOptions>? options;
  final Map<String, String> errors;
  final VoidCallback onChanged;

  String _kindLabel(ExtraDeviceKind kind) => switch (kind) {
    ExtraDeviceKind.volume => 'Volume',
    ExtraDeviceKind.hostPath => 'Host folder',
    ExtraDeviceKind.nic => 'Network',
    ExtraDeviceKind.portForward => 'Port forward',
    ExtraDeviceKind.gpu => 'GPU',
  };

  Future<void> _add(BuildContext context, ExtraDeviceKind kind) async {
    final taken = {for (final d in extras.extraDevices) d.name.trim()};
    final added = await showDialog<ExtraDeviceRow>(
      context: context,
      builder: (_) => ExtraDeviceDialog(
        kind: kind,
        options: options?.value,
        takenNames: taken,
        isVm: mode == CreateMode.vm,
      ),
    );
    if (added == null) return;
    extras.extraDevices.add(added);
    onChanged();
  }

  Future<void> _edit(BuildContext context, int index) async {
    final current = extras.extraDevices[index];
    final taken = {
      for (final (i, d) in extras.extraDevices.indexed)
        if (i != index) d.name.trim(),
    };
    final updated = await showDialog<ExtraDeviceRow>(
      context: context,
      builder: (_) => ExtraDeviceDialog(
        kind: current.kind,
        options: options?.value,
        takenNames: taken,
        isVm: mode == CreateMode.vm,
        existing: current,
      ),
    );
    if (updated == null) return;
    extras.extraDevices[index] = updated;
    onChanged();
  }

  String? _deviceError(int index) {
    final prefix = 'extra_devices.$index.';
    for (final MapEntry(:key, :value) in errors.entries) {
      if (key.startsWith(prefix)) return value;
    }
    return null;
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final oci = mode == CreateMode.oci;
    final noteStyle = theme.textTheme.bodySmall?.copyWith(
      color: scheme.onSurfaceVariant,
    );

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Space.lg,
      children: [
        if (options?.error case final error? when !options!.isLoading)
          LoadFailed(
            "Couldn't read the host's volumes",
            error,
            retryKey: 'retry-options',
            onRetry: () => ref.invalidate(hostOptionsProvider(where!)),
          ),
        if (oci)
          Section(
            children: [
              VolumeFields(
                rows: form.volumes,
                options: options?.value,
                errors: errors,
                onChanged: onChanged,
              ),
              Text(
                "Data outside a volume doesn't move to the new version when "
                'you update.',
                style: noteStyle,
              ),
            ],
          ),
        Section(
          title: 'Extra devices',
          action: PopupMenuButton<ExtraDeviceKind>(
            key: const ValueKey('extra-device-add'),
            onSelected: (kind) => _add(context, kind),
            itemBuilder: (_) => [
              if (!oci)
                const PopupMenuItem(
                  key: ValueKey('add-extra-volume'),
                  value: ExtraDeviceKind.volume,
                  child: Text('Existing volume'),
                ),
              const PopupMenuItem(
                key: ValueKey('add-extra-host-path'),
                value: ExtraDeviceKind.hostPath,
                child: Text('Host folder'),
              ),
              const PopupMenuItem(
                key: ValueKey('add-extra-nic'),
                value: ExtraDeviceKind.nic,
                child: Text('Network card'),
              ),
              if (!oci)
                const PopupMenuItem(
                  key: ValueKey('add-extra-port'),
                  value: ExtraDeviceKind.portForward,
                  child: Text('Port forward'),
                ),
              const PopupMenuItem(
                key: ValueKey('add-extra-gpu'),
                value: ExtraDeviceKind.gpu,
                child: Text('GPU'),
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
                  Text('Add device'),
                ],
              ),
            ),
          ),
          children: [
            if (extras.extraDevices.isEmpty)
              Text(
                oci
                    ? 'Optional: attach extra network cards, host folders or GPUs.'
                    : 'Optional: attach existing volumes, host folders, extra '
                          'network cards, port forwards or GPUs.',
                style: noteStyle,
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
                    for (final (i, dev) in extras.extraDevices.indexed) ...[
                      if (i > 0) const Divider(),
                      Padding(
                        key: dev.id,
                        padding: const EdgeInsets.symmetric(
                          horizontal: Space.md,
                          vertical: Space.sm,
                        ),
                        child: Row(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          spacing: Space.sm,
                          children: [
                            Expanded(
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                spacing: Space.xs,
                                children: [
                                  Wrap(
                                    spacing: Space.sm,
                                    runSpacing: Space.xs,
                                    crossAxisAlignment:
                                        WrapCrossAlignment.center,
                                    children: [
                                      Text(dev.name, style: codeStyle),
                                      Tag(_kindLabel(dev.kind)),
                                      if (dev.opensHost)
                                        const Tag(
                                          'Host access',
                                          tone: TagTone.accent,
                                        ),
                                    ],
                                  ),
                                  Text(dev.summary(), style: noteStyle),
                                  if (_deviceError(i) case final err?)
                                    Text(
                                      err,
                                      style: theme.textTheme.bodySmall
                                          ?.copyWith(color: scheme.error),
                                    ),
                                ],
                              ),
                            ),
                            IconButton(
                              key: ValueKey('extra-device.$i.edit'),
                              tooltip: 'Edit device',
                              visualDensity: VisualDensity.compact,
                              iconSize: Sizes.iconSmall,
                              onPressed: () => _edit(context, i),
                              icon: const Icon(Icons.edit_outlined),
                            ),
                            IconButton(
                              key: ValueKey('extra-device.$i.remove'),
                              tooltip: 'Remove device',
                              visualDensity: VisualDensity.compact,
                              iconSize: Sizes.iconSmall,
                              onPressed: () {
                                extras.extraDevices.removeAt(i);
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
          ],
        ),
      ],
    );
  }
}
