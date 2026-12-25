import 'package:material_ui/material_ui.dart';

import '../../../core/form_fields.dart';
import '../../../core/tokens.dart';
import '../data/create_form.dart';
import 'rows.dart';

/// Environment variables. [onChanged] runs after every edit of [rows].
class EnvFields extends StatelessWidget {
  const EnvFields({
    super.key,
    required this.rows,
    required this.errors,
    required this.onChanged,
  });

  final List<EnvRow> rows;
  final Map<String, String> errors;
  final VoidCallback onChanged;

  @override
  Widget build(BuildContext context) => RowList(
    title: 'Environment variables',
    what: 'variable',
    name: 'env',
    rows: rows,
    newRow: EnvRow.new,
    onChanged: onChanged,
    builder: (i, row, remove) => Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Expanded(
          child: TextFormField(
            key: ValueKey('env.$i.key'),
            initialValue: row.name,
            decoration: fieldDecoration('Variable', errors['env.$i.key']),
            autocorrect: false,
            enableSuggestions: false,
            onChanged: (text) {
              row.name = text;
              onChanged();
            },
          ),
        ),
        const SizedBox(width: Space.sm),
        Expanded(
          child: TextFormField(
            key: ValueKey('env.$i.value'),
            initialValue: row.value,
            decoration: fieldDecoration('Value', errors['env.$i.value']),
            // A single-line field would drop line breaks unseen.
            minLines: 1,
            maxLines: null,
            inputFormatters: const [NoEnter()],
            // Often a secret: keep it out of the keyboard's dictionary.
            autocorrect: false,
            enableSuggestions: false,
            onChanged: (text) {
              row.value = text;
              onChanged();
            },
          ),
        ),
        remove,
      ],
    ),
  );
}
