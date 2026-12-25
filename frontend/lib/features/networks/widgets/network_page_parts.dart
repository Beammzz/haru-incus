import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/app_messenger.dart';
import '../../../core/confirm_name_dialog.dart';
import '../../../core/format.dart';
import '../../shell_layout/widgets/host_list_page.dart';
import '../../storage/providers/storage_provider.dart';
import '../../storage/providers/volume_actions.dart';
import 'network_dialog.dart';

const networkColumns = [
  (title: 'Name', mono: true),
  (title: 'Host', mono: false),
  (title: 'Type', mono: false),
  (title: 'IPv4', mono: true),
  (title: 'IPv6', mono: true),
  (title: 'Managed', mono: false),
  (title: 'Used by', mono: true),
];

List<ListedRow> networkRows(List<(HostSummary, Network)> networks) => [
  for (final (host, n) in networks)
    (
      id: 'network:${host.id}/${n.name}',
      cells: [
        n.name,
        host.name,
        n.kind,
        // Incus doesn't say how one that it doesn't manage is set up.
        (n.managed ? n.ipv4.address : null) ?? '—',
        (n.managed ? n.ipv6.address : null) ?? '—',
        n.managed ? 'Yes' : 'No',
        usedBy(n.instances, n.profiles),
      ],
    ),
];

/// What can be done with one network: nothing with one that Incus doesn't
/// manage.
class NetworkMenu extends ConsumerWidget {
  const NetworkMenu({super.key, required this.host, required this.network});

  final HostSummary host;
  final Network network;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    if (!network.managed) {
      return Text(
        'Not managed by Incus',
        style: Theme.of(context).textTheme.bodySmall,
      );
    }
    final used = [...network.instances, ...network.profiles].isNotEmpty;
    return PopupMenuButton<VoidCallback>(
      key: ValueKey('more-network:${host.id}/${network.name}'),
      tooltip: 'Actions for ${network.name}',
      // Over the sidebar too: a press there closes it.
      useRootNavigator: true,
      onSelected: (run) => run(),
      itemBuilder: (_) => [
        rowAction(
          context,
          'edit-network',
          'Edit',
          () => showDialog<void>(
            context: context,
            builder: (_) => NetworkDialog.edit(host, network),
          ),
          off: network.kind == 'bridge'
              ? null
              : 'Only a bridge can be changed here',
        ),
        rowAction(
          context,
          'delete-network',
          'Delete',
          () => _delete(context, ref),
          off: used
              ? 'Used by ${usedBy(network.instances, network.profiles)}'
              : null,
        ),
      ],
    );
  }

  Future<void> _delete(BuildContext context, WidgetRef ref) async {
    // The row may be gone before the job ends.
    final actions = ref.read(volumeActionsProvider);
    final api = ref.read(apiProvider).networks;
    final say = failureSayer(context);
    final (hostId, on, name) = (host.id, host.name, network.name);
    final sure = await showDialog<bool>(
      context: context,
      builder: (_) => Consumer(
        builder: (context, ref, _) {
          final storage = ref.watch(storageProvider(hostId));
          final s3 = storage.value?.s3;
          return ConfirmNameDialog(
            name: name,
            action: 'Delete',
            text: [
              "This deletes the network $name on $on. It can't be undone.",
              if (s3 == null)
                s3Unknown(storage)
              else if (s3.mode == S3Mode.bridge && s3.network == name)
                'S3 is on this bridge: it is turned off, and stays off.',
            ],
          );
        },
      ),
    );
    if (sure != true) return;
    try {
      // The hub looks again whether something has taken it meanwhile.
      await actions.run(
        hostId,
        (_) => api.deleteNetwork(host: hostId, name: name),
      );
    } on Object catch (error) {
      say("Couldn't delete $name: ${errorMessage(error)}");
    }
  }
}
