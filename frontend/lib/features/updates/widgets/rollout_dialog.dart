import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/reauth.dart';
import '../data/update_view.dart';
import '../providers/updates_provider.dart';

/// "Update all": asks what to update, then starts it.
class RolloutDialog extends ConsumerStatefulWidget {
  const RolloutDialog(this.hosts, {super.key});

  final List<HostUpdateSummary> hosts;

  @override
  ConsumerState<RolloutDialog> createState() => _RolloutDialogState();
}

class _RolloutDialogState extends ConsumerState<RolloutDialog> {
  late UpdateScope _scope = _hosts(UpdateScope.incusUi).isEmpty
      ? UpdateScope.all
      : UpdateScope.incusUi;
  bool _starting = false;
  Object? _error;

  List<String> _hosts(UpdateScope scope) => [
    for (final host in widget.hosts)
      if (host.isInRollout(scope)) host.hostName,
  ];

  Future<void> _start() async {
    final updates = ref.read(updatesProvider.notifier);
    setState(() {
      _starting = true;
      _error = null;
    });
    var started = false;
    Object? failure;
    try {
      started = await withFreshCode(
        context,
        ref,
        () => updates.startRollout(_scope),
        reason: 'An update rebuilds each host and switches it over.',
      );
    } on Object catch (error) {
      failure = error;
    }
    if (!mounted) return;
    if (started) return Navigator.pop(context);
    setState(() {
      _starting = false;
      _error = failure;
    });
  }

  @override
  Widget build(BuildContext context) {
    final count = _hosts(_scope).length;
    return PopScope(
      // Else nobody hears why it didn't start.
      canPop: !_starting,
      child: AlertDialog(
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
              if (_error case final error?)
                Semantics(
                  liveRegion: true,
                  child: Text(
                    errorMessage(error),
                    style: TextStyle(
                      color: Theme.of(context).colorScheme.error,
                    ),
                  ),
                ),
            ],
          ),
        ),
        actions: [
          TextButton(
            key: const ValueKey('cancel-rollout'),
            onPressed: _starting ? null : () => Navigator.pop(context),
            child: const Text('Cancel'),
          ),
          FilledButton(
            key: const ValueKey('confirm-rollout'),
            onPressed: _starting ? null : _start,
            child: Text(count == 1 ? 'Update 1 host' : 'Update $count hosts'),
          ),
        ],
      ),
    );
  }

  Widget _option(UpdateScope scope, List<String> hosts) => RadioListTile(
    key: ValueKey('rollout-scope:${scope.value}'),
    value: scope,
    enabled: hosts.isNotEmpty && !_starting,
    contentPadding: EdgeInsets.zero,
    title: Text(scope.action),
    subtitle: Text(
      hosts.isEmpty ? 'No host has such an update.' : hosts.join(', '),
    ),
  );
}
