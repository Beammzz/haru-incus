import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/form_fields.dart';
import '../../../core/tokens.dart';
import '../data/create_form.dart';
import 'rows.dart';

/// Volumes and host paths to mount. [options] is what the picked host has,
/// null while unknown.
class VolumeFields extends StatelessWidget {
  const VolumeFields({
    super.key,
    required this.rows,
    required this.options,
    required this.errors,
    required this.onChanged,
  });

  final List<VolumeRow> rows;
  final HostOptions? options;
  final Map<String, String> errors;
  final VoidCallback onChanged;

  @override
  Widget build(BuildContext context) => RowList(
    title: 'Volumes',
    what: 'volume',
    name: 'volumes',
    rows: rows,
    newRow: VolumeRow.new,
    onChanged: onChanged,
    builder: (i, row, remove) => Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            Expanded(child: _kind(i, row)),
            remove,
          ],
        ),
        const SizedBox(height: Space.sm),
        if (row.kind == VolumeKind.existing)
          _existing(i, row)
        else ...[
          if (row.kind == VolumeKind.new2) ...[
            _pool(i, row),
            const SizedBox(height: Space.sm),
          ],
          // A new field for each kind, so it shows that kind's text.
          KeyedSubtree(
            key: ValueKey(row.kind),
            child: TextFormField(
              key: ValueKey('volumes.$i.source'),
              initialValue: row.source,
              decoration: fieldDecoration(
                row.kind == VolumeKind.path
                    ? 'Path on the host'
                    : 'Volume name',
                errors['volumes.$i.source'],
              ),
              // Line breaks stay, and are refused.
              minLines: 1,
              maxLines: null,
              inputFormatters: const [NoEnter()],
              autocorrect: false,
              onChanged: (text) {
                row.source = text;
                onChanged();
              },
            ),
          ),
        ],
        const SizedBox(height: Space.sm),
        TextFormField(
          key: ValueKey('volumes.$i.path'),
          initialValue: row.path,
          decoration: fieldDecoration(
            'Path in the container',
            errors['volumes.$i.path'],
          ),
          minLines: 1,
          maxLines: null,
          inputFormatters: const [NoEnter()],
          autocorrect: false,
          onChanged: (text) {
            row.path = text;
            onChanged();
          },
        ),
      ],
    ),
  );

  Widget _kind(int i, VolumeRow row) => DropdownButtonFormField<VolumeKind>(
    key: ValueKey('volumes.$i.kind'),
    initialValue: row.kind,
    isExpanded: true,
    decoration: fieldDecoration('Type', null),
    items: const [
      DropdownMenuItem(value: VolumeKind.new2, child: Text('New volume')),
      DropdownMenuItem(
        value: VolumeKind.existing,
        child: Text('Existing volume'),
      ),
      DropdownMenuItem(value: VolumeKind.path, child: Text('Host path')),
    ],
    onChanged: (kind) {
      if (kind == row.kind) return;
      row
        ..kind = kind!
        ..source = ''
        ..pool = null;
      onChanged();
    },
  );

  Widget _pool(int i, VolumeRow row) {
    final pools = options?.pools ?? const [];
    return DropdownButtonFormField<String>(
      key: ValueKey('volumes.$i.pool'),
      initialValue: pools.contains(row.pool) ? row.pool : null,
      isExpanded: true,
      decoration: fieldDecoration('Pool', errors['volumes.$i.pool']),
      items: [
        for (final pool in pools)
          DropdownMenuItem(value: pool, child: Text(pool)),
      ],
      onChanged: (pool) {
        row.pool = pool;
        onChanged();
      },
    );
  }

  Widget _existing(int i, VolumeRow row) {
    // Pool names have no `/`, so this names one volume.
    String id(String pool, String name) => '$pool/$name';
    final volumes = {
      for (final v in options?.volumes ?? const <VolumeOption>[])
        id(v.pool, v.name): v,
    };
    final picked = volumes[id(row.pool ?? '', row.source)];
    final usedBy = picked?.usedBy;
    return DropdownButtonFormField<String>(
      key: ValueKey('volumes.$i.source'),
      initialValue: picked == null ? null : id(picked.pool, picked.name),
      isExpanded: true,
      decoration: fieldDecoration('Volume', errors['volumes.$i.source'])
          .copyWith(
            helperText: usedBy == null
                ? null
                : usedBy.isEmpty
                ? 'Not used'
                : 'Used by ${usedBy.join(', ')}',
            helperMaxLines: 3,
          ),
      items: [
        for (final MapEntry(:key, value: v) in volumes.entries)
          DropdownMenuItem(
            value: key,
            child: Text(
              '${v.name} (${v.pool})',
              overflow: TextOverflow.ellipsis,
            ),
          ),
      ],
      onChanged: (key) {
        final volume = volumes[key]!;
        row
          ..pool = volume.pool
          ..source = volume.name;
        onChanged();
      },
    );
  }
}
