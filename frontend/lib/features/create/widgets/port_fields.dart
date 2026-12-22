import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../data/create_form.dart';
import 'rows.dart';

/// Host ports that lead into the container.
class PortFields extends StatelessWidget {
  const PortFields({
    super.key,
    required this.rows,
    required this.errors,
    required this.onChanged,
  });

  final List<PortRow> rows;
  final Map<String, String> errors;
  final VoidCallback onChanged;

  @override
  Widget build(BuildContext context) => RowList(
    title: 'Ports',
    name: 'ports',
    rows: rows,
    newRow: PortRow.new,
    onChanged: onChanged,
    builder: (i, row, remove) => Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        SizedBox(
          width: 100,
          child: DropdownButtonFormField<PortProtocol>(
            key: ValueKey('ports.$i.protocol'),
            initialValue: row.protocol,
            isExpanded: true,
            decoration: fieldDecoration('Protocol', null),
            items: const [
              DropdownMenuItem(value: PortProtocol.tcp, child: Text('TCP')),
              DropdownMenuItem(value: PortProtocol.udp, child: Text('UDP')),
            ],
            onChanged: (protocol) {
              row.protocol = protocol!;
              onChanged();
            },
          ),
        ),
        const SizedBox(width: 8),
        Expanded(
          child: _number('ports.$i.host', 'Host port', row.host, (text) {
            row.host = text;
          }),
        ),
        const SizedBox(width: 8),
        Expanded(
          child: _number(
            'ports.$i.container',
            'Container port',
            row.container,
            (text) => row.container = text,
          ),
        ),
        remove,
      ],
    ),
  );

  Widget _number(
    String field,
    String label,
    String value,
    ValueChanged<String> set,
  ) => TextFormField(
    key: ValueKey(field),
    initialValue: value,
    decoration: fieldDecoration(label, errors[field]),
    keyboardType: TextInputType.number,
    inputFormatters: [FilteringTextInputFormatter.digitsOnly],
    onChanged: (text) {
      set(text);
      onChanged();
    },
  );
}
