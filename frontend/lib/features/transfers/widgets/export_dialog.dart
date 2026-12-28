import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/reauth.dart';
import '../../../core/tokens.dart';
import '../../files/data/device_files.dart';
import '../../files/data/hub_files.dart';
import '../../files/widgets/transfer_dialog.dart';
import '../../instances/data/instance_view.dart';
import '../../updates/widgets/start_from_dialog.dart' show Problem;
import '../data/transfer_form.dart';

/// Saves [instance] as a file on this device.
class ExportDialog extends ConsumerStatefulWidget {
  const ExportDialog(this.instance, {super.key});

  final InstanceRef instance;

  @override
  ConsumerState<ExportDialog> createState() => _ExportDialogState();
}

class _ExportDialogState extends ConsumerState<ExportDialog> {
  bool _snapshots = false;
  bool _busy = false;
  Object? _problem;

  Future<void> _export() async {
    if (_busy) return;
    final device = ref.read(deviceFilesProvider);
    final messenger = ScaffoldMessenger.of(context);
    final route = ModalRoute.of(context)!;
    final name = widget.instance.name;
    final endpoint = exportEndpoint(widget.instance, snapshots: _snapshots);
    final file = exportName(name, DateTime.now());
    setState(() {
      _busy = true;
      _problem = null;
    });
    try {
      final fresh = await ensureFresh(
        context,
        ref,
        reason:
            'The file holds every file and setting, so exporting needs a code.',
      );
      if (!fresh || !mounted) return;
      // Null: the browser's own download, or no place was chosen.
      final transfer = await device.save(
        endpoint,
        file,
        answer: HubFiles.exportTimeout,
      );
      if (transfer == null || !mounted) return;
      if (!await runTransfer(context, 'Exporting $name', transfer)) return;
      messenger.showSnackBar(SnackBar(content: Text('Saved $file.')));
      if (route.isActive) route.navigator!.removeRoute(route);
    } on Object catch (error) {
      if (mounted) setState(() => _problem = error);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) => PopScope(
    canPop: !_busy,
    child: AlertDialog(
      title: Text('Export ${widget.instance.name}'),
      scrollable: true,
      content: SizedBox(
        width: Widths.dialog,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: Space.md,
          children: [
            const Text(
              "Attached volumes aren't in it. The file holds all files and "
              'settings, passwords too. Its size is not known beforehand.',
            ),
            CheckboxListTile(
              key: const ValueKey('export-snapshots'),
              contentPadding: EdgeInsets.zero,
              title: const Text('With snapshots'),
              value: _snapshots,
              onChanged: _busy
                  ? null
                  : (value) => setState(() => _snapshots = value!),
            ),
            if (_problem case final problem?) Problem(problem),
            if (_busy) const LinearProgressIndicator(),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: _busy ? null : () => Navigator.pop(context),
          child: const Text('Close'),
        ),
        FilledButton(
          key: const ValueKey('confirm'),
          onPressed: _busy ? null : _export,
          child: const Text('Export'),
        ),
      ],
    ),
  );
}
