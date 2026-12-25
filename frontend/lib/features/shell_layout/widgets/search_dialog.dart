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
  });

  /// Starts the keys of the search field and the close button.
  final String name;

  /// Only a screen reader says it.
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

  @override
  Widget build(BuildContext context) {
    final content = Semantics(
      scopesRoute: true,
      explicitChildNodes: true,
      namesRoute: true,
      label: title,
      child: Column(
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(
              Space.sm,
              Space.md,
              Space.lg,
              Space.sm,
            ),
            child: Row(
              children: [
                IconButton(
                  key: ValueKey('$name-close'),
                  tooltip: 'Close',
                  icon: const Icon(Icons.close),
                  onPressed: () => Navigator.pop(context),
                ),
                const SizedBox(width: Space.sm),
                Expanded(
                  child: CallbackShortcuts(
                    bindings: {
                      const SingleActivator(LogicalKeyboardKey.arrowDown):
                          ?onDown,
                    },
                    child: TextField(
                      key: ValueKey('$name-search'),
                      autofocus: true,
                      decoration: InputDecoration(labelText: searchLabel),
                      textInputAction: TextInputAction.search,
                      autocorrect: false,
                      enableSuggestions: false,
                      onChanged: onSearch,
                      onSubmitted: (_) => onSubmitted(),
                    ),
                  ),
                ),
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
    // A phone on its side can be as wide as a desktop window.
    final phone =
        !isWide(context) || MediaQuery.sizeOf(context).shortestSide < 600;
    return phone
        ? Dialog.fullscreen(child: SafeArea(child: content))
        : Dialog(
            clipBehavior: Clip.antiAlias,
            child: SizedBox(width: 480, height: 560, child: content),
          );
  }
}
