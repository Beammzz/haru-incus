import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' show HostSummary, InstanceSummary;
import '../../create/providers/create_provider.dart' show hostOptionsProvider;
import '../../hosts/data/host_view.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../instances/data/instance_view.dart';
import 'copy_dialog.dart';
import 'export_dialog.dart';
import 'migrate_dialog.dart';
import 'pool_dialog.dart';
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
/// [online] is false while its host is offline, [busy] true while something
/// runs on it.
List<TransferEntry> transferEntries(
  BuildContext context,
  WidgetRef ref,
  InstanceSummary instance, {
  required bool online,
  required bool busy,
}) {
  final enabled = online && !busy;
  final version = instance.previousOf != null || instance.newFor != null;
  final why = version
      ? 'Not for a kept or unfinished version'
      : instance.isStopped
      ? null
      : 'Stop it first';
  // Asked only of an online host: the menu's button is there before it opens.
  final pools = online
      ? ref
                .watch(
                  hostOptionsProvider((
                    hostId: instance.hostId,
                    project: instance.ref.project,
                  )),
                )
                .value
                ?.pools ??
            const <String>[]
      : const <String>[];
  final hasOtherOnlineHost =
      (ref.watch(hostsProvider).value ?? const <HostSummary>[]).any(
        (h) => h.id != instance.hostId && h.isOnline,
      );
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
    if (hasOtherOnlineHost)
      (
        name: 'migrate',
        icon: Icons.swap_horiz,
        label: 'Migrate to host',
        why: null,
        run: enabled
            ? () => open(
                MigrateDialog(
                  instance.ref,
                  stopped: instance.isStopped,
                  isVersion: version,
                ),
              )
            : null,
      ),
    if (pools.length > 1)
      (
        name: 'pool',
        icon: Icons.drive_file_move_outlined,
        label: 'Move to pool',
        why: why,
        run: enabled && why == null
            ? () => open(PoolDialog(instance.ref, pools))
            : null,
      ),
    (
      name: 'export',
      icon: Icons.download_outlined,
      label: 'Export',
      why: null,
      run: enabled ? () => open(ExportDialog(instance.ref)) : null,
    ),
  ];
}
