import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/form_fields.dart';
import '../../../core/tokens.dart';
import '../../create/data/create_form.dart' show defaultPool;
import '../../create/data/compute_limits.dart' show MemoryUnit;
import '../data/storage_view.dart';
import 'job_dialog.dart';

/// Creates a filesystem or block volume on one of [hosts], which have pools.
class NewVolumeDialog extends StatefulWidget {
  const NewVolumeDialog(this.hosts, {super.key});

  final List<(HostSummary, HostStorage)> hosts;

  @override
  State<NewVolumeDialog> createState() => _NewVolumeDialogState();
}

class _NewVolumeDialogState extends State<NewVolumeDialog> {
  late String _host = widget.hosts.first.$1.id;
  late String _pool = _defaultPool();
  final _name = TextEditingController();
  final _size = TextEditingController();
  var _unit = MemoryUnit.gib;
  var _kind = NewVolumeKind.filesystem;

  /// Errors show once Create was pressed.
  bool _tried = false;

  List<Pool> get _pools =>
      widget.hosts.firstWhere((h) => h.$1.id == _host).$2.pools;

  String _defaultPool() => defaultPool([for (final p in _pools) p.name])!;

  @override
  void dispose() {
    _name.dispose();
    _size.dispose();
    super.dispose();
  }

  String? get _sizeError =>
      sizeError(_size.text, _unit, needed: _kind == NewVolumeKind.block);

  @override
  Widget build(BuildContext context) => JobDialog(
    title: 'Create volume',
    action: 'Create',
    hostId: _host,
    start: () {
      setState(() => _tried = true);
      if (volumeNameError(_name.text) != null || _sizeError != null) {
        return null;
      }
      final host = _host;
      final body = CreateVolume(
        pool: _pool,
        name: _name.text.trim(),
        kind: _kind,
        sizeMib: sizeMib(_size.text, _unit),
      );
      return (storage) => storage.createVolume(host: host, body: body);
    },
    children: (enabled) => [
      DropdownButtonFormField<String>(
        key: const ValueKey('volume-host'),
        initialValue: _host,
        isExpanded: true,
        decoration: fieldDecoration('Host', null),
        items: [
          for (final (host, _) in widget.hosts)
            DropdownMenuItem(
              value: host.id,
              child: Text(host.name, overflow: TextOverflow.ellipsis),
            ),
        ],
        onChanged: enabled
            ? (id) => setState(() {
                _host = id!;
                _pool = _defaultPool();
              })
            : null,
      ),
      DropdownButtonFormField<String>(
        // Another host has other pools.
        key: ValueKey('volume-pool:$_host'),
        initialValue: _pool,
        isExpanded: true,
        decoration: fieldDecoration('Pool', null),
        items: [
          for (final pool in _pools)
            DropdownMenuItem(
              value: pool.name,
              child: Text(pool.name, overflow: TextOverflow.ellipsis),
            ),
        ],
        onChanged: enabled ? (pool) => _pool = pool! : null,
      ),
      TextField(
        key: const ValueKey('volume-name'),
        controller: _name,
        enabled: enabled,
        autocorrect: false,
        enableSuggestions: false,
        decoration: fieldDecoration(
          'Name',
          _tried ? volumeNameError(_name.text) : null,
        ),
        onChanged: (_) => setState(() {}),
      ),
      SegmentedButton<NewVolumeKind>(
        showSelectedIcon: false,
        segments: const [
          ButtonSegment(
            value: NewVolumeKind.filesystem,
            label: Text('Filesystem'),
          ),
          ButtonSegment(value: NewVolumeKind.block, label: Text('Block')),
        ],
        selected: {_kind},
        onSelectionChanged: enabled
            ? (kind) => setState(() => _kind = kind.single)
            : null,
      ),
      SizeField(
        enabled: enabled,
        controller: _size,
        unit: _unit,
        label: 'Size',
        hint: _kind == NewVolumeKind.block ? null : 'Empty is no limit.',
        error: _tried ? _sizeError : null,
        onUnit: (unit) => setState(() => _unit = unit),
        onChanged: () => setState(() {}),
      ),
    ],
  );
}

final _digits = RegExp(r'^[0-9]{1,9}$');

/// [text] in MiB; null if it is empty or not a whole number of at least 1.
int? sizeMib(String text, MemoryUnit unit) {
  final typed = text.trim();
  final number = _digits.hasMatch(typed) ? int.parse(typed) : 0;
  if (number < 1) return null;
  return unit == MemoryUnit.gib ? number * 1024 : number;
}

/// How a limit of [bytes] is prefilled: in whole MiB, rounded up, as a block
/// volume can't get less. No shifts: the web cuts them to 32 bits.
({int? mib, MemoryUnit unit, String text}) prefilledSize(int? bytes) {
  const perMib = 1048576;
  final mib = bytes == null ? null : (bytes + perMib - 1) ~/ perMib;
  final gib = mib == null || mib % 1024 == 0;
  return (
    mib: mib,
    unit: gib ? MemoryUnit.gib : MemoryUnit.mib,
    text: mib == null ? '' : '${gib ? mib ~/ 1024 : mib}',
  );
}

/// Why [text] is no size; an empty one is fine unless [needed].
String? sizeError(String text, MemoryUnit unit, {required bool needed}) {
  if (text.trim().isEmpty) {
    return needed ? 'A block volume needs a size.' : null;
  }
  return sizeMib(text, unit) == null ? 'A whole number, at least 1.' : null;
}

/// A size as a number and its unit.
class SizeField extends StatelessWidget {
  const SizeField({
    super.key,
    required this.enabled,
    required this.controller,
    required this.unit,
    required this.label,
    required this.hint,
    required this.error,
    required this.onUnit,
    required this.onChanged,
  });

  final bool enabled;
  final TextEditingController controller;
  final MemoryUnit unit;
  final String label;

  /// Under the field.
  final String? hint;
  final String? error;
  final ValueChanged<MemoryUnit> onUnit;
  final VoidCallback onChanged;

  @override
  Widget build(BuildContext context) => Row(
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: Space.sm,
    children: [
      Expanded(
        flex: 2,
        child: TextField(
          key: const ValueKey('volume-size'),
          controller: controller,
          enabled: enabled,
          keyboardType: TextInputType.number,
          autocorrect: false,
          decoration: fieldDecoration(
            label,
            error,
          ).copyWith(helperText: hint, helperMaxLines: 2),
          onChanged: (_) => onChanged(),
        ),
      ),
      Expanded(
        child: DropdownButtonFormField<MemoryUnit>(
          key: const ValueKey('volume-unit'),
          initialValue: unit,
          isExpanded: true,
          decoration: fieldDecoration('Unit', null),
          items: const [
            DropdownMenuItem(value: MemoryUnit.mib, child: Text('MiB')),
            DropdownMenuItem(value: MemoryUnit.gib, child: Text('GiB')),
          ],
          onChanged: enabled ? (unit) => onUnit(unit!) : null,
        ),
      ),
    ],
  );
}
