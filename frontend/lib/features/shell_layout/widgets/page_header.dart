import 'package:material_ui/material_ui.dart';

import '../../../core/theme.dart';
import '../../../core/tokens.dart';

/// A page's title with its actions on the right, and before it the way [back].
class PageHeader extends StatelessWidget {
  const PageHeader({
    super.key,
    required this.title,
    this.mono = false,
    this.note,
    this.back,
    this.beside = const [],
    this.below = const [],
    this.actions = const [],
  });

  final String title;

  /// For the name of a host or an instance.
  final bool mono;

  /// After the title, in grey: how many there are.
  final String? note;
  final Widget? back;

  /// After the title, such as a status.
  final List<Widget> beside;

  /// Under the title.
  final List<Widget> below;
  final List<Widget> actions;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final edge = pageEdge(context);
    return Padding(
      padding: EdgeInsets.fromLTRB(
        back == null ? edge : edge - Space.sm,
        Space.md,
        edge,
        Space.md,
      ),
      child: ConstrainedBox(
        // As high without buttons as with them.
        constraints: BoxConstraints(
          minHeight: isDense(context) ? Sizes.controlDense : Sizes.control,
        ),
        child: Row(
          spacing: Space.sm,
          children: [
            ?back,
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Row(
                    spacing: Space.md,
                    children: [
                      Flexible(
                        child: Semantics(
                          header: true,
                          child: Text(
                            title,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: theme.textTheme.headlineSmall?.copyWith(
                              fontFamily: mono ? monoFont : null,
                            ),
                          ),
                        ),
                      ),
                      if (note case final note?)
                        Text(
                          note,
                          style: TextStyle(
                            color: theme.colorScheme.onSurfaceVariant,
                          ),
                        ),
                      for (final widget in beside) Flexible(child: widget),
                    ],
                  ),
                  ...below,
                ],
              ),
            ),
            ...actions,
          ],
        ),
      ),
    );
  }
}
