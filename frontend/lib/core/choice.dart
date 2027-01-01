import 'package:material_ui/material_ui.dart';

import 'dropdown.dart';
import 'theme.dart';
import 'tokens.dart';

/// A compact [Dropdown] without a label, as high as a button.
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
  Widget build(BuildContext context) => Dropdown<T>(
    value: value,
    style: Theme.of(context).textTheme.bodyMedium,
    iconSize: Sizes.icon,
    decoration: InputDecoration(
      contentPadding: const EdgeInsets.symmetric(horizontal: Space.sm),
      constraints: BoxConstraints.tightFor(
        height: isDense(context) ? Sizes.controlDense : Sizes.control,
      ),
    ),
    items: [
      for (final MapEntry(:key, :value) in items.entries)
        DropdownMenuItem<T>(value: key, child: Text(value)),
    ],
    onChanged: (v) => onChanged(v as T),
  );
}
