import 'package:material_ui/material_ui.dart';

import '../data/create_form.dart';

InputDecoration fieldDecoration(String label, String? error) =>
    InputDecoration(labelText: label, errorText: error, errorMaxLines: 4);

/// A titled list of the form's rows, each with a Remove button to place, and
/// an Add button. Widget keys start with [name].
class RowList<T extends FormRow> extends StatelessWidget {
  const RowList({
    super.key,
    required this.title,
    required this.name,
    required this.rows,
    required this.newRow,
    required this.onChanged,
    required this.builder,
  });

  final String title;
  final String name;
  final List<T> rows;
  final T Function() newRow;
  final VoidCallback onChanged;
  final Widget Function(int index, T row, Widget remove) builder;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      Text(title, style: Theme.of(context).textTheme.titleMedium),
      const SizedBox(height: 8),
      for (final (i, row) in rows.indexed)
        Padding(
          key: row.id,
          padding: const EdgeInsets.only(bottom: 12),
          child: builder(
            i,
            row,
            IconButton(
              key: ValueKey('$name.$i.remove'),
              tooltip: 'Remove',
              icon: const Icon(Icons.close),
              onPressed: () {
                rows.remove(row);
                onChanged();
              },
            ),
          ),
        ),
      Align(
        alignment: Alignment.centerLeft,
        child: TextButton.icon(
          key: ValueKey('$name-add'),
          icon: const Icon(Icons.add),
          label: const Text('Add'),
          onPressed: () {
            rows.add(newRow());
            onChanged();
          },
        ),
      ),
    ],
  );
}
