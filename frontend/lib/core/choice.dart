import 'package:material_ui/material_ui.dart';

import 'theme.dart';
import 'tokens.dart';

/// A compact outlined dropdown.
class Choice<T> extends StatelessWidget {
  const Choice({
    super.key,
    required this.value,
    required this.items,
    required this.onChanged,
  });

  final T value;
  final Map<T, String> items;
  final ValueChanged<T> onChanged;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: scheme.surfaceContainer,
        border: Border.all(color: scheme.outline),
        borderRadius: BorderRadius.circular(Corner.md),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: Space.sm),
        child: SizedBox(
          height: isDense(context) ? Sizes.controlDense : Sizes.control,
          child: DropdownButtonHideUnderline(
            child: DropdownButton<T>(
              value: value,
              isExpanded: true,
              isDense: true,
              iconSize: Sizes.icon,
              style: Theme.of(context).textTheme.bodyMedium,
              items: [
                for (final entry in items.entries)
                  DropdownMenuItem<T>(
                    value: entry.key,
                    child: Text(
                      entry.value,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
              ],
              onChanged: (v) => onChanged(v as T),
            ),
          ),
        ),
      ),
    );
  }
}
