import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../data/update_view.dart';
import '../providers/updates_provider.dart';
import 'start_from_dialog.dart';

/// "Update all": asks what to update, then starts it.
class RolloutDialog extends ConsumerStatefulWidget {
  const RolloutDialog(this.hosts, {super.key});

  final List<HostUpdateSummary> hosts;

  @override
  ConsumerState<RolloutDialog> createState() => _RolloutDialogState();
}

class _RolloutDialogState extends ConsumerState<RolloutDialog>
    with StartFromDialog {
  late UpdateScope _scope = _hosts(UpdateScope.incusUi).isEmpty
      ? UpdateScope.all
      : UpdateScope.incusUi;
  List<String> _hosts(UpdateScope scope) => [
    for (final host in widget.hosts)
      if (host.isInRollout(scope)) host.hostName,
  ];

  Future<void> _start() {
    final updates = ref.read(updatesProvider.notifier);
    return startAndClose(
      () => updates.startRollout(_scope),
      reason: 'An update rebuilds each host and switches it over.',
    );
  }

  @override
  Widget build(BuildContext context) {
    final count = _hosts(_scope).length;
    return holdWhileStarting(
      AlertDialog(
        title: const Text('Update all hosts?'),
        scrollable: true,
        content: SizedBox(
          width: 400,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 12,
            children: [
              RadioGroup<UpdateScope>(
                groupValue: _scope,
                onChanged: (scope) => setState(() => _scope = scope ?? _scope),
                child: Column(
                  children: [
                    for (final scope in UpdateScope.values)
                      _option(scope, _hosts(scope)),
                  ],
                ),
              ),
              const Text(
                'One host at a time. It stops at the first one that fails.',
              ),
              if (startError case final error?) Problem(error),
            ],
          ),
        ),
        actions: [
          TextButton(
            key: const ValueKey('cancel-rollout'),
            onPressed: starting ? null : () => Navigator.pop(context),
            child: const Text('Cancel'),
          ),
          FilledButton(
            key: const ValueKey('confirm-rollout'),
            onPressed: starting ? null : _start,
            child: Text(count == 1 ? 'Update 1 host' : 'Update $count hosts'),
          ),
        ],
      ),
    );
  }

  Widget _option(UpdateScope scope, List<String> hosts) => RadioListTile(
    key: ValueKey('rollout-scope:${scope.value}'),
    value: scope,
    enabled: hosts.isNotEmpty && !starting,
    contentPadding: EdgeInsets.zero,
    title: Text(scope.action),
    subtitle: Text(
      hosts.isEmpty ? 'No host has such an update.' : hosts.join(', '),
    ),
  );
}
