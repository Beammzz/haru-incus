import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/section.dart';
import '../../projects/data/project_view.dart';
import '../../projects/providers/projects_provider.dart';
import '../data/create_form.dart';
import '../data/linux_form.dart';
import 'compute_fields.dart';

const _ociLimitHint = "Empty: the profile's limit, if it has one";

/// Step 3: CPU, memory and (for containers & VMs) root disk size.
class StepResources extends ConsumerWidget {
  const StepResources({
    super.key,
    required this.mode,
    required this.fromIso,
    required this.form,
    required this.linux,
    required this.errors,
    required this.onChanged,
  });

  final CreateMode mode;
  final bool fromIso;
  final CreateForm form;
  final LinuxForm linux;
  final Map<String, String> errors;
  final VoidCallback onChanged;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final oci = mode == CreateMode.oci;
    final vm = mode == CreateMode.vm;
    final hostId = form.hostId;
    final projectHint = hostId == null
        ? null
        : ref
              .watch(projectsProvider(hostId))
              .value
              ?.where((p) => p.name == form.project)
              .firstOrNull
              ?.needsText;

    String linuxHint(String ofVm) =>
        "Empty: the profile's limit, ${vm ? 'or $ofVm' : 'if it has one'}";

    return Section(
      title: 'Compute & disk',
      children: [
        if (projectHint != null)
          Text(
            projectHint,
            style: Theme.of(context).textTheme.bodySmall?.copyWith(
              color: Theme.of(context).colorScheme.onSurfaceVariant,
            ),
          ),
        ComputeFields(
          limits: oci ? form : linux,
          errors: errors,
          cpuHint: oci ? _ociLimitHint : linuxHint('1 CPU'),
          memoryHint: oci ? _ociLimitHint : linuxHint('1 GiB'),
          onChanged: onChanged,
          disk: oci
              ? null
              : NumberField(
                  field: 'disk',
                  label: 'Disk (GiB)',
                  value: linux.disk,
                  hint: fromIso
                      ? 'Required: the system is installed on it.'
                      : linuxHint('10 GiB'),
                  error: errors['disk'],
                  onChanged: (text) {
                    linux.disk = text;
                    onChanged();
                  },
                ),
        ),
      ],
    );
  }
}
