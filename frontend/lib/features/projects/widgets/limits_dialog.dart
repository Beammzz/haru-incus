import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/form_fields.dart';
import '../../../core/tokens.dart';
import '../../instances/data/instance_view.dart';
import '../../storage/widgets/job_dialog.dart';
import '../data/limits_form.dart';
import '../providers/projects_provider.dart';

/// The limits of a project with those of its instances, or with [instance] of
/// that one only.
class LimitsDialog extends ConsumerStatefulWidget {
  const LimitsDialog(
    this.project, {
    super.key,
    this.instance,
    this.onDone,
    this.onFailed,
  });

  final ProjectRef project;
  final String? instance;

  /// The limits were changed.
  final VoidCallback? onDone;

  /// The save was refused or its job failed.
  final VoidCallback? onFailed;

  @override
  ConsumerState<LimitsDialog> createState() => _LimitsDialogState();
}

class _LimitsDialogState extends ConsumerState<LimitsDialog> {
  /// From the first read on.
  LimitsForm? _form;

  bool _isReady(LimitsForm form) {
    final name = widget.instance;
    if (name == null) return form.isValid;
    return form.was.instances.any((i) => i.name == name) &&
        form.isValidOf(name) &&
        [Limit.memory, Limit.cpus].every((l) => form.capError(l) == null);
  }

  @override
  Widget build(BuildContext context) {
    final (:hostId, :project) = widget.project;
    final read = ref.watch(projectLimitsProvider(widget.project));
    // What is typed stays, whatever is read again.
    final form = _form ??= switch (read.value) {
      null => null,
      final limits => LimitsForm(limits),
    };
    final instance = widget.instance;
    return JobDialog(
      title: 'Limits of ${instance ?? project}',
      action: 'Save',
      hostId: hostId,
      onDone: widget.onDone,
      onFailed: widget.onFailed,
      ready: form != null && _isReady(form),
      start: () {
        final api = ref.read(apiProvider).projects;
        if (instance != null) {
          final body = form!.toInstance(instance);
          return (_) => api.setInstanceLimits(
            host: hostId,
            name: instance,
            project: widget.project.queryProject,
            body: body,
          );
        }
        final body = form!.toProject();
        return (_) =>
            api.setProjectLimits(host: hostId, project: project, body: body);
      },
      children: (enabled) => [
        if (form == null)
          read.hasError
              ? Text(
                  "Couldn't load the limits: ${errorMessage(read.error!)}",
                  style: TextStyle(color: Theme.of(context).colorScheme.error),
                )
              : const LinearProgressIndicator()
        else if (instance != null)
          ..._ofInstance(context, form, instance, enabled)
        else
          ..._ofProject(context, form, enabled),
      ],
    );
  }

  List<Widget> _ofProject(
    BuildContext context,
    LimitsForm form,
    bool enabled,
  ) => [
    const Text(
      'A limit of the project is what its instances can be given in all. '
      "What one doesn't use, another can't have. Empty is no limit.",
    ),
    for (final limit in Limit.values)
      TextFormField(
        key: ValueKey('cap:${limit.name}'),
        initialValue: form.cap(limit),
        enabled: enabled,
        keyboardType: TextInputType.number,
        autocorrect: false,
        decoration: fieldDecoration(
          limit.label,
          form.capError(limit),
        ).copyWith(helperText: form.given(limit), helperMaxLines: 4),
        onChanged: (text) => setState(() => form.setCap(limit, text)),
      ),
    for (final InstanceLimits(:name) in form.was.instances) ...[
      Text(
        name,
        style: Theme.of(context).textTheme.titleSmall,
        overflow: TextOverflow.ellipsis,
      ),
      _row(form, name, Limit.values, enabled),
    ],
  ];

  List<Widget> _ofInstance(
    BuildContext context,
    LimitsForm form,
    String name,
    bool enabled,
  ) {
    if (!form.was.instances.any((i) => i.name == name)) {
      return const [Text('It is gone.')];
    }
    final scheme = Theme.of(context).colorScheme;
    const limits = [Limit.memory, Limit.cpus];
    return [
      const Text("Empty is no limit, or the profile's if it has one."),
      _row(form, name, limits, enabled),
      for (final limit in limits)
        if (form.cap(limit).isNotEmpty)
          Text(
            'Project ${widget.project.project}: '
            '${form.capError(limit) ?? form.given(limit)}',
            style: form.capError(limit) == null
                ? null
                : TextStyle(color: scheme.error),
          ),
    ];
  }

  Widget _row(LimitsForm form, String name, List<Limit> limits, bool enabled) =>
      Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: Space.sm,
        children: [
          for (final limit in limits)
            Expanded(
              child: TextFormField(
                key: ValueKey('limit:$name/${limit.name}'),
                initialValue: form.limit(name, limit),
                enabled: enabled,
                keyboardType: TextInputType.number,
                autocorrect: false,
                // The label stays small: three of them share the line.
                decoration: fieldDecoration(
                  limit.label,
                  form.limitError(name, limit),
                ).copyWith(floatingLabelBehavior: FloatingLabelBehavior.always),
                onChanged: (text) =>
                    setState(() => form.setLimit(name, limit, text)),
              ),
            ),
        ],
      );
}
