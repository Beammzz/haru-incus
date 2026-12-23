import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/api.dart';
import '../data/create_form.dart';

InputDecoration fieldDecoration(String label, String? error) =>
    InputDecoration(labelText: label, errorText: error, errorMaxLines: 4);

/// Drops the line break that Enter adds to a field that must be multi-line. A
/// pasted text with one stays as it is, so that it is seen and refused.
class NoEnter extends TextInputFormatter {
  const NoEnter();

  @override
  TextEditingValue formatEditUpdate(
    TextEditingValue oldValue,
    TextEditingValue newValue,
  ) {
    final (before, after) = (oldValue.text, newValue.text);
    if (after.length != before.length + 1) return newValue;
    var at = 0;
    while (at < before.length && before[at] == after[at]) {
      at++;
    }
    final entered = after == before.replaceRange(at, at, '\n');
    return entered ? oldValue : newValue;
  }
}

/// A titled list of the form's rows, each with a Remove button to place, and
/// an Add button. A row is one [what]. Widget keys start with [name].
class RowList<T extends FormRow> extends StatelessWidget {
  const RowList({
    super.key,
    required this.title,
    required this.what,
    required this.name,
    required this.rows,
    required this.newRow,
    required this.onChanged,
    required this.builder,
  });

  final String title;
  final String what;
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
              tooltip: 'Remove $what',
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

/// Something the form needs couldn't be read, with a button to try again.
class LoadFailed extends StatelessWidget {
  const LoadFailed(
    this.what,
    this.error, {
    super.key,
    required this.retryKey,
    required this.onRetry,
  });

  final String what;
  final Object error;
  final String retryKey;
  final VoidCallback onRetry;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.only(bottom: 12),
    child: Row(
      children: [
        Expanded(
          child: Text(
            '$what: ${errorMessage(error)}',
            style: TextStyle(color: Theme.of(context).colorScheme.error),
          ),
        ),
        TextButton(
          key: ValueKey(retryKey),
          onPressed: onRetry,
          child: const Text('Try again'),
        ),
      ],
    ),
  );
}
