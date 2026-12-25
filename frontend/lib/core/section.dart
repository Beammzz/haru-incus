import 'package:material_ui/material_ui.dart';

import 'tokens.dart';

/// A box on a page: a title, what can be done about it, and what is in it.
class Section extends StatelessWidget {
  const Section({
    super.key,
    this.title,
    this.action,
    required this.children,
    this.rows = false,
  });

  final String? title;
  final Widget? action;
  final List<Widget> children;

  /// Whether the children are rows from edge to edge, with lines between them.
  final bool rows;

  @override
  Widget build(BuildContext context) {
    final head = title == null && action == null
        ? null
        : Row(
            spacing: Space.sm,
            children: [
              Expanded(
                child: title == null
                    ? const SizedBox.shrink()
                    : Semantics(
                        header: true,
                        child: Text(
                          title!,
                          style: Theme.of(context).textTheme.titleMedium,
                        ),
                      ),
              ),
              ?action,
            ],
          );
    if (!rows) {
      return Card(
        child: Padding(
          padding: const EdgeInsets.all(Space.lg),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            mainAxisSize: MainAxisSize.min,
            spacing: Space.md,
            children: [?head, ...children],
          ),
        ),
      );
    }
    return Card(
      clipBehavior: Clip.antiAlias,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          if (head != null)
            Padding(
              padding: const EdgeInsets.fromLTRB(
                Space.lg,
                Space.md,
                Space.sm,
                Space.md,
              ),
              child: head,
            ),
          for (final (i, child) in children.indexed) ...[
            if (i > 0 || head != null) const Divider(),
            child,
          ],
        ],
      ),
    );
  }
}

/// A label on the left, its value on the right.
class Fact extends StatelessWidget {
  const Fact(this.label, this.value, {super.key, this.mono = false});

  final String label;
  final String value;

  /// For names, addresses and images.
  final bool mono;

  @override
  Widget build(BuildContext context) => Row(
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: Space.lg,
    children: [
      Text(
        label,
        style: TextStyle(color: Theme.of(context).colorScheme.onSurfaceVariant),
      ),
      Expanded(
        child: Text(
          value,
          textAlign: TextAlign.end,
          style: mono ? codeStyle : null,
        ),
      ),
    ],
  );
}
