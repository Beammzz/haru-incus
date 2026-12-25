import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';

/// What was found out about the packages of a text, for the image's [system].
typedef PackageMarks = ({String system, Map<String, PackageCheck> checks});

/// The mark of the package [name], or null: not answered, or it couldn't be
/// checked, which [CantCheck] says once for all.
Widget? packageMark(PackageMarks? marks, String name) =>
    switch (marks?.checks[name]) {
      PackageCheck(state: PackageState.found, :final version) => _Mark(
        icon: Icons.check,
        label: 'Found',
        text: version ?? '',
      ),
      PackageCheck(state: PackageState.missing) => _Mark(
        icon: Icons.warning_amber,
        isWarning: true,
        text:
            'Not found in ${marks!.system}. '
            'It may still work if another package provides it.',
      ),
      _ => null,
    };

/// Under a list of packages, if one of [names] couldn't be checked.
class CantCheck extends StatelessWidget {
  const CantCheck(this.marks, this.names, {super.key});

  final PackageMarks? marks;
  final Iterable<String> names;

  @override
  Widget build(BuildContext context) =>
      names.any((name) => marks?.checks[name]?.state == PackageState.unknown)
      ? const _Mark(
          icon: Icons.help_outline,
          text: "Can't check for this system",
        )
      : const SizedBox();
}

class _Mark extends StatelessWidget {
  const _Mark({
    required this.icon,
    required this.text,
    this.label,
    this.isWarning = false,
  });

  final IconData icon;
  final String text;

  /// What the icon says, if the text doesn't.
  final String? label;
  final bool isWarning;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final color = theme.colorScheme.onSurfaceVariant;
    return Padding(
      padding: const EdgeInsets.only(top: Space.xs),
      child: MergeSemantics(
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: Space.xs,
          children: [
            Icon(
              icon,
              size: MediaQuery.textScalerOf(context).scale(16),
              color: isWarning
                  ? theme.extension<StatusColors>()?.offline
                  : color,
              semanticLabel: label,
            ),
            Expanded(
              child: Text(
                text,
                style: theme.textTheme.bodySmall?.copyWith(color: color),
              ),
            ),
          ],
        ),
      ),
    );
  }
}
