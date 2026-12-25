import 'package:material_ui/material_ui.dart';

import '../../../core/tokens.dart';

/// All that a terminal with the whole screen keeps of its page: where it is,
/// and the way back to the page's first tab, which leaves the shell open.
class TerminalBar extends StatelessWidget {
  const TerminalBar({
    super.key,
    required this.title,
    this.subtitle,
    required this.onBack,
    this.menu,
  });

  final String title;
  final String? subtitle;
  final VoidCallback onBack;
  final Widget? menu;

  static const _height = 40.0;

  /// For its buttons, which are lower than usual, not narrower.
  static final buttonStyle = IconButton.styleFrom(
    // The theme's own minimum is higher, and would win over the fixed size.
    minimumSize: const Size(48, _height),
    fixedSize: const Size(48, _height),
    padding: EdgeInsets.zero,
    tapTargetSize: MaterialTapTargetSize.shrinkWrap,
  );

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Material(
      color: theme.colorScheme.surfaceContainer,
      child: ConstrainedBox(
        constraints: const BoxConstraints(minHeight: _height),
        child: Row(
          children: [
            IconButton(
              key: const ValueKey('terminal-back'),
              tooltip: 'Overview',
              style: buttonStyle,
              icon: const Icon(Icons.arrow_back),
              onPressed: onBack,
            ),
            Expanded(
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    title,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.textTheme.titleSmall?.copyWith(height: 1.2),
                  ),
                  if (subtitle case final subtitle?)
                    Text(
                      subtitle,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.textTheme.labelSmall?.copyWith(
                        height: 1.2,
                        color: theme.colorScheme.onSurfaceVariant,
                      ),
                    ),
                ],
              ),
            ),
            menu ?? const SizedBox(width: Space.lg),
          ],
        ),
      ),
    );
  }
}
