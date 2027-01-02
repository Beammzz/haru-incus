import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/ansi.dart';
import '../../../core/api.dart';
import '../../../core/format.dart';
import '../../../core/section.dart';
import '../../../core/tokens.dart';
import '../../instances/widgets/detail/out_of_date.dart';
import '../providers/cleanup_provider.dart';
import '../providers/generations_provider.dart';
import '../providers/updates_provider.dart';
import 'log_box.dart';
import 'start_from_dialog.dart';

/// Frees space on a host: its old generations, and what nothing uses in its
/// Nix store.
class HostCleanupSection extends ConsumerStatefulWidget {
  const HostCleanupSection({
    super.key,
    required this.host,
    required this.blocked,
  });

  final HostUpdateSummary host;

  /// Whether an update runs on it or "Update all" does.
  final bool blocked;

  @override
  ConsumerState<HostCleanupSection> createState() => _HostCleanupSectionState();
}

class _HostCleanupSectionState extends ConsumerState<HostCleanupSection> {
  bool _log = false;

  @override
  Widget build(BuildContext context) {
    final hostId = widget.host.hostId;
    final provider = cleanupProvider(hostId);
    ref.listen(provider, (was, now) {
      final before = was?.value?.last;
      final last = now.value?.last;
      if (was?.value == null || last == null) return;
      if (last.state != CleanupState.running &&
          (before?.state != last.state ||
              before?.startedAt != last.startedAt)) {
        ref.invalidate(generationsProvider(hostId));
      }
    });
    final read = ref.watch(provider);
    final error = read.error;
    // A hub from before cleanups.
    if (error != null && errorCode(error) == 'not_found') {
      return const SizedBox.shrink();
    }
    return Section(
      key: const ValueKey('cleanup'),
      title: 'Cleanup',
      children: _content(read),
    );
  }

  List<Widget> _content(AsyncValue<HostCleanup> read) {
    final provider = cleanupProvider(widget.host.hostId);
    final error = read.error;
    if (error != null && errorCode(error) == 'agent_too_old') {
      return const [Text('Update HaruIncus on this host to clean it up here.')];
    }
    final cleanup = read.value;
    if (cleanup == null) {
      return [
        if (error == null)
          const LinearProgressIndicator()
        else ...[
          Text("Couldn't load the cleanup: ${errorMessage(error)}"),
          Center(
            child: TextButton(
              onPressed: () => ref.invalidate(provider),
              child: const Text('Try again'),
            ),
          ),
        ],
      ];
    }
    final theme = Theme.of(context);
    final last = cleanup.last;
    final running = last?.state == CleanupState.running;
    final log = last == null ? '' : stripAnsi(last.log).trimRight();
    return [
      if (error != null)
        OutOfDate(errorMessage(error), onRetry: () => ref.invalidate(provider)),
      Text(
        'Deletes old generations, and what nothing uses in the Nix store. '
        '${_kept(cleanup.keep)} '
        '${cleanup.automatic ? 'The host also does this by itself once a week.' : 'The host doesn\'t do this by itself.'}',
        style: TextStyle(color: theme.colorScheme.onSurfaceVariant),
      ),
      if (running) ...[
        const Text('Cleaning up…'),
        const LinearProgressIndicator(),
      ] else if (last != null)
        Text(
          _ended(last),
          key: const ValueKey('last-cleanup'),
          style: last.state == CleanupState.failed
              ? TextStyle(color: theme.colorScheme.error)
              : null,
        ),
      Wrap(
        spacing: Space.md,
        runSpacing: Space.sm,
        children: [
          OutlinedButton(
            key: const ValueKey('clean-up'),
            onPressed: running || widget.blocked
                ? null
                : () => showDialog<void>(
                    context: context,
                    builder: (_) =>
                        CleanupDialog(host: widget.host, cleanup: cleanup),
                  ),
            child: const Text('Clean up'),
          ),
          if (log.isNotEmpty)
            TextButton(
              key: const ValueKey('cleanup-log'),
              onPressed: () => setState(() => _log = !_log),
              child: Text(_log ? 'Hide log' : 'Show log'),
            ),
        ],
      ),
      if (_log && log.isNotEmpty) LogBox(log),
    ];
  }

  static String _ended(CleanupRun run) {
    final when = formatDate(run.finishedAt ?? run.startedAt);
    final by = run.automatic ? ', by itself' : '';
    if (run.state == CleanupState.failed) {
      return 'The last cleanup ($when$by) failed: ${run.error ?? 'see its log'}';
    }
    final done = [
      if (run.freed case final freed?) '$freed freed',
      '${_generations(run.deleted.length)} deleted',
    ].join(', ');
    return 'Last cleanup ($when$by): $done.';
  }
}

String _generations(int count) =>
    count == 1 ? '1 generation' : '$count generations';

String _kept(int keep) => keep == 1
    ? 'The newest generation stays, as do the current and the booted one.'
    : 'The newest $keep generations stay, as do the current and the booted '
          'one.';

/// Asks before [host] is cleaned, and starts it. Only what it names goes.
class CleanupDialog extends ConsumerStatefulWidget {
  const CleanupDialog({super.key, required this.host, required this.cleanup});

  final HostUpdateSummary host;
  final HostCleanup cleanup;

  @override
  ConsumerState<CleanupDialog> createState() => _CleanupDialogState();
}

class _CleanupDialogState extends ConsumerState<CleanupDialog>
    with StartFromDialog {
  Future<void> _start() {
    final host = widget.host;
    final updates = ref.read(updatesProvider.notifier);
    return startAndClose(
      () => updates.cleanUp(host.hostId, widget.cleanup.removable),
      reason: 'A cleanup deletes old systems of ${host.hostName} for good.',
    );
  }

  @override
  Widget build(BuildContext context) {
    final old = widget.cleanup.removable;
    return holdWhileStarting(
      AlertDialog(
        title: Text('Clean up ${widget.host.hostName}?'),
        scrollable: true,
        content: SizedBox(
          width: Widths.dialog,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: Space.md,
            children: [
              Text(
                old.isEmpty
                    ? 'There are no old generations to delete. What nothing '
                          'uses in the Nix store goes.'
                    : 'This deletes ${_generations(old.length)} for good: '
                          '${old.join(', ')}. You can\'t roll back to '
                          '${old.length == 1 ? 'it' : 'them'} any more. What '
                          'nothing uses in the Nix store goes too.',
              ),
              const Text(
                'Instances, images and volumes stay. The next update may have '
                'to download or build more.',
              ),
              if (startError case final error?) Problem(error),
            ],
          ),
        ),
        actions: [
          TextButton(
            key: const ValueKey('cancel-cleanup'),
            onPressed: starting ? null : () => Navigator.pop(context),
            child: const Text('Cancel'),
          ),
          FilledButton(
            key: const ValueKey('confirm-cleanup'),
            onPressed: starting ? null : _start,
            child: const Text('Clean up'),
          ),
        ],
      ),
    );
  }
}
