import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' show InstanceSummary;
import '../../instances/data/instance_view.dart';
import 'copy_dialog.dart';
import 'rename_dialog.dart';

/// An entry of the menu of an instance's page. [why] says why it is off.
typedef TransferEntry = ({
  String name,
  IconData icon,
  String label,
  String? why,
  VoidCallback? run,
});

/// Rename, copy, move and export of [instance], as its page's menu has them.
/// [enabled] is false while its host is offline or something runs on it.
List<TransferEntry> transferEntries(
  BuildContext context,
  WidgetRef ref,
  InstanceSummary instance, {
  required bool enabled,
}) {
  final version = instance.previousOf != null || instance.newFor != null;
  final why = version
      ? 'Not for a kept or unfinished version'
      : instance.isStopped
      ? null
      : 'Stop it first';
  void open(Widget dialog) =>
      showDialog<void>(context: context, builder: (_) => dialog);
  return [
    (
      name: 'rename',
      icon: Icons.drive_file_rename_outline,
      label: 'Rename',
      why: why,
      run: enabled && why == null
          ? () => open(RenameDialog(instance.ref))
          : null,
    ),
    (
      name: 'copy',
      icon: Icons.copy_outlined,
      label: 'Copy',
      why: null,
      run: enabled ? () => open(CopyDialog(instance.ref)) : null,
    ),
  ];
}
