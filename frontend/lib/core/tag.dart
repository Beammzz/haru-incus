import 'package:material_ui/material_ui.dart';

import 'tokens.dart';

enum TagTone { plain, accent, error }

/// A word or two about a thing, in a thin border.
class Tag extends StatelessWidget {
  const Tag(this.text, {super.key, this.tone = TagTone.plain});

  final String text;
  final TagTone tone;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final (color, line) = switch (tone) {
      TagTone.plain => (scheme.onSurfaceVariant, scheme.outlineVariant),
      TagTone.accent => (scheme.primary, scheme.primary),
      TagTone.error => (scheme.error, scheme.error),
    };
    return DecoratedBox(
      decoration: BoxDecoration(
        border: Border.all(color: line),
        borderRadius: BorderRadius.circular(Corner.sm),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: Space.xs),
        child: Text(
          text,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: theme.textTheme.bodySmall?.copyWith(color: color),
        ),
      ),
    );
  }
}
