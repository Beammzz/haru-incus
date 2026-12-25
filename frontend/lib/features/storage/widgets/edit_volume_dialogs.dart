import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/form_fields.dart';
import '../../../core/format.dart';
import '../../create/data/linux_form.dart' show MemoryUnit;
import '../data/storage_view.dart';
import 'job_dialog.dart';
import 'new_volume_dialog.dart';

const _mib = 1048576;

/// Changes the size limit: a filesystem's up, down or away, a block volume's
/// only up.
class ResizeVolumeDialog extends StatefulWidget {
  const ResizeVolumeDialog({
    super.key,
    required this.hostId,
    required this.volume,
  });

  final String hostId;
  final Volume volume;

  @override
  State<ResizeVolumeDialog> createState() => _ResizeVolumeDialogState();
}

class _ResizeVolumeDialogState extends State<ResizeVolumeDialog> {
  late final TextEditingController _size;
  late MemoryUnit _unit;

  /// The size as prefilled; saved like that, nothing is sent.
  int? _before;
  bool _tried = false;

  bool get _block => widget.volume.kind == StoredKind.block;

  @override
  void initState() {
    super.initState();
    // In whole MiB, rounded up: a block volume can't get less. No shifts:
    // the web cuts them to 32 bits.
    final bytes = widget.volume.size;
    final mib = bytes == null ? null : (bytes + _mib - 1) ~/ _mib;
    _before = mib;
    final gib = mib == null || mib % 1024 == 0;
    _unit = gib ? MemoryUnit.gib : MemoryUnit.mib;
    _size = TextEditingController(
      text: mib == null ? '' : '${gib ? mib ~/ 1024 : mib}',
    );
  }

  @override
  void dispose() {
    _size.dispose();
    super.dispose();
  }

  String? get _error {
    final error = sizeError(_size.text, _unit, needed: _block);
    final now = widget.volume.size;
    final next = sizeMib(_size.text, _unit);
    if (error != null || !_block || now == null || next == null) return error;
    return next * _mib < now
        ? 'A block volume can only grow. It has ${formatBytes(now)}.'
        : null;
  }

  @override
  Widget build(BuildContext context) => JobDialog(
    title: 'Change size of ${widget.volume.name}',
    action: 'Change size',
    hostId: widget.hostId,
    start: () {
      setState(() => _tried = true);
      if (_error != null) return null;
      final next = sizeMib(_size.text, _unit);
      if (next == _before) {
        Navigator.pop(context);
        return null;
      }
      final (host, pool, name) = (
        widget.hostId,
        widget.volume.pool,
        widget.volume.name,
      );
      // 0 takes the limit away.
      final body = UpdateVolume(sizeMib: next ?? 0);
      return (storage) =>
          storage.updateVolume(host: host, pool: pool, name: name, body: body);
    },
    children: (enabled) => [
      SizeField(
        enabled: enabled,
        controller: _size,
        unit: _unit,
        label: _block ? 'Size' : 'Size limit',
        hint: _block ? 'It can only grow.' : 'Empty is no limit.',
        error: _tried ? _error : null,
        onUnit: (unit) => setState(() => _unit = unit),
        onChanged: () => setState(() {}),
      ),
    ],
  );
}

/// Gives a volume another name.
class RenameVolumeDialog extends StatefulWidget {
  const RenameVolumeDialog({
    super.key,
    required this.hostId,
    required this.volume,
  });

  final String hostId;
  final Volume volume;

  @override
  State<RenameVolumeDialog> createState() => _RenameVolumeDialogState();
}

class _RenameVolumeDialogState extends State<RenameVolumeDialog> {
  late final _name = TextEditingController(text: widget.volume.name);
  bool _tried = false;

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  String? get _error => _name.text.trim() == widget.volume.name
      ? 'Type another name.'
      : volumeNameError(_name.text);

  @override
  Widget build(BuildContext context) => JobDialog(
    title: 'Rename ${widget.volume.name}',
    action: 'Rename',
    hostId: widget.hostId,
    start: () {
      setState(() => _tried = true);
      if (_error != null) return null;
      final (host, pool, name) = (
        widget.hostId,
        widget.volume.pool,
        widget.volume.name,
      );
      final body = UpdateVolume(name: _name.text.trim());
      return (storage) =>
          storage.updateVolume(host: host, pool: pool, name: name, body: body);
    },
    children: (enabled) => [
      TextField(
        key: const ValueKey('volume-name'),
        controller: _name,
        enabled: enabled,
        autofocus: true,
        autocorrect: false,
        enableSuggestions: false,
        decoration: fieldDecoration('New name', _tried ? _error : null),
        onChanged: (_) => setState(() {}),
      ),
    ],
  );
}
