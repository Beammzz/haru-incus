import 'package:material_ui/material_ui.dart';

import '../../../core/tag.dart';
import '../../../core/tokens.dart';
import '../data/instance_view.dart';

/// The Incus project of an instance. Nothing for `default`, which goes without
/// saying.
class ProjectLabel extends StatelessWidget {
  const ProjectLabel(this.project, {super.key});

  final String? project;

  /// A name can be long.
  static const _width = 120.0;

  @override
  Widget build(BuildContext context) => switch (project) {
    null || defaultProject => const SizedBox.shrink(),
    final name => Semantics(
      label: 'Project $name',
      excludeSemantics: true,
      child: Tooltip(
        message: 'Project $name',
        excludeFromSemantics: true,
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: _width),
          child: Tag(name),
        ),
      ),
    ),
  };
}

/// [name] with the label after it.
class NameWithProject extends StatelessWidget {
  const NameWithProject({super.key, required this.name, required this.project});

  final Widget name;
  final String? project;

  @override
  Widget build(BuildContext context) =>
      project == null || project == defaultProject
      ? name
      : Row(
          mainAxisSize: MainAxisSize.min,
          spacing: Space.sm,
          children: [
            Flexible(child: name),
            ProjectLabel(project),
          ],
        );
}
