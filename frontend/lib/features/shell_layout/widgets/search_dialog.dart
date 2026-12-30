import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/tokens.dart';
import 'shell_layout.dart' show isWide;

/// A search field above a list. On phones it fills the screen.
class SearchDialog extends StatelessWidget {
  const SearchDialog({
    super.key,
    required this.name,
    required this.title,
    required this.searchLabel,
    required this.noneFound,
    required this.rows,
    required this.onSearch,
    required this.onSubmitted,
    required this.onDown,
    this.showHeader = false,
    this.countText,
    this.filters,
    this.width = 480,
    this.height = 560,
  });

  /// Starts the keys of the search field and the close button.
  final String name;

  /// Shown in the header when [showHeader] is true, and always read by screen
  /// readers.
  final String title;
  final String searchLabel;

  /// Shows when there are no [rows].
  final String noneFound;
  final List<Widget> rows;
  final ValueChanged<String> onSearch;
  final VoidCallback onSubmitted;

  /// Goes from the search field to the list. Null if nothing there can have the
  /// focus: it would jump to the next one that shows, in the middle of typing.
  final VoidCallback? onDown;

  /// Shows a title bar above the search field (omitted on very short screens so
  /// the list keeps enough room).
  final bool showHeader;

  /// Optional subtle count next to [title] when [showHeader] is true.
  final String? countText;

  /// Optional filter controls shown above the search field.
  final Widget? filters;

  /// Desktop dialog dimensions.
  final double width;
  final double height;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final size = MediaQuery.sizeOf(context);
    // A phone on its side can be as wide as a desktop window.
    final phone = !isWide(context) || size.shortestSide < 600;
    final compactHeight = size.height < 520;
    final useHeader = showHeader && !compactHeight;

    final closeButton = IconButton(
      key: ValueKey('$name-close'),
      tooltip: 'Close',
      icon: const Icon(Icons.close),
      onPressed: () => Navigator.pop(context),
    );

    final searchField = CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.arrowDown): ?onDown,
      },
      child: TextField(
        key: ValueKey('$name-search'),
        autofocus: true,
        decoration: InputDecoration(
          labelText: searchLabel,
          prefixIcon: showHeader ? const Icon(Icons.search) : null,
        ),
        textInputAction: TextInputAction.search,
        autocorrect: false,
        enableSuggestions: false,
        onChanged: onSearch,
        onSubmitted: (_) => onSubmitted(),
      ),
    );

    final content = Semantics(
      scopesRoute: true,
      explicitChildNodes: true,
      namesRoute: true,
      label: title,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (useHeader) ...[
            Padding(
              padding: const EdgeInsets.fromLTRB(
                Space.lg,
                Space.md,
                Space.sm,
                Space.xs,
              ),
              child: Row(
                children: [
                  Expanded(
                    child: Row(
                      spacing: Space.sm,
                      children: [
                        Flexible(
                          child: Text(
                            title,
                            style: theme.textTheme.titleMedium,
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                        if (countText case final count?)
                          Text(
                            count,
                            style: theme.textTheme.bodySmall?.copyWith(
                              color: theme.colorScheme.onSurfaceVariant,
                            ),
                          ),
                      ],
                    ),
                  ),
                  closeButton,
                ],
              ),
            ),
            if (filters case final bar?)
              Padding(
                padding: const EdgeInsets.fromLTRB(
                  Space.lg,
                  Space.xs,
                  Space.lg,
                  Space.sm,
                ),
                child: bar,
              ),
            Padding(
              padding: const EdgeInsets.fromLTRB(
                Space.lg,
                0,
                Space.lg,
                Space.md,
              ),
              child: searchField,
            ),
            const Divider(height: 1),
          ] else
            Padding(
              padding: const EdgeInsets.fromLTRB(
                Space.sm,
                Space.md,
                Space.lg,
                Space.sm,
              ),
              child: Row(
                children: [
                  closeButton,
                  const SizedBox(width: Space.sm),
                  Expanded(child: searchField),
                ],
              ),
            ),
          Expanded(
            child: rows.isEmpty
                ? Align(
                    alignment: Alignment.topCenter,
                    child: Padding(
                      padding: const EdgeInsets.all(Space.lg),
                      child: Semantics(
                        liveRegion: true,
                        child: Text(noneFound),
                      ),
                    ),
                  )
                // Not built lazily, so that it can open at any row.
                : SingleChildScrollView(child: Column(children: rows)),
          ),
        ],
      ),
    );
    return phone
        ? Dialog.fullscreen(child: SafeArea(child: content))
        : Dialog(
            clipBehavior: Clip.antiAlias,
            child: SizedBox(width: width, height: height, child: content),
          );
  }
}
