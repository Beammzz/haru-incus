import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/form_fields.dart';
import '../../../core/tokens.dart';
import '../data/create_form.dart';
import 'rows.dart';

/// From this width on, a port's fields fit in one line with their labels.
const _oneLineWidth = 480.0;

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
    what: 'port',
    name: 'ports',
    rows: rows,
    newRow: PortRow.new,
    onChanged: onChanged,
    builder: (i, row, remove) {
      final ports = [
        Expanded(
          flex: 3,
          child: _number('ports.$i.host', 'Host port', row.host, (text) {
            row.host = text;
          }),
        ),
        const SizedBox(width: Space.sm),
        // The longer label.
        Expanded(
          flex: 4,
          child: _number(
            'ports.$i.container',
            'Container port',
            row.container,
            (text) => row.container = text,
          ),
        ),
      ];
      return LayoutBuilder(
        builder: (context, constraints) => constraints.maxWidth < _oneLineWidth
            ? Column(
                children: [
                  Row(
                    children: [
                      Expanded(child: _protocol(i, row)),
                      remove,
                    ],
                  ),
                  const SizedBox(height: Space.sm),
                  Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: ports,
                  ),
                ],
              )
            : Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  SizedBox(width: 100, child: _protocol(i, row)),
                  const SizedBox(width: Space.sm),
                  ...ports,
                  remove,
                ],
              ),
      );
    },
  );

  Widget _protocol(int i, PortRow row) => DropdownButtonFormField<PortProtocol>(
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
