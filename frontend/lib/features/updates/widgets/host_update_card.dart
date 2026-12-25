import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/confirm.dart';
import '../../../core/format.dart';
import '../../../core/jobs.dart';
import '../../../core/reauth.dart';
import '../../../core/status_label.dart';
import '../../../core/tag.dart';
import '../../../core/tokens.dart';
import '../../hosts/data/host_view.dart' show hostPath;
import '../../shell_layout/widgets/shell_layout.dart' show isWide;
import '../data/update_view.dart';
import '../providers/updates_provider.dart';
import 'input_changes.dart';
import 'update_log_viewer.dart';
import 'update_preview_dialog.dart';

/// What can be updated on one host, the buttons for it, and its last run with
/// the log.
class HostUpdateCard extends ConsumerStatefulWidget {
  const HostUpdateCard(this.host, {super.key});

  final HostUpdateSummary host;

  @override
  ConsumerState<HostUpdateCard> createState() => _HostUpdateCardState();
}

class _HostUpdateCardState extends ConsumerState<HostUpdateCard> {
  bool _rebooting = false;

  /// The run whose log is open. A new run opens its own, and the log stays
  /// when the run ends.
  String? _logOf;
  String? _lastActive;

  HostUpdateSummary get _host => widget.host;

  UpdateRunSummary? get _run => _host.activeRun ?? _host.lastRun;

  @override
  void initState() {
    super.initState();
    _openNewLog();
  }

  @override
  void didUpdateWidget(HostUpdateCard old) {
    super.didUpdateWidget(old);
    _openNewLog();
  }

  void _openNewLog() {
    final active = _host.activeRun?.id;
    if (active == null || active == _lastActive) return;
    _logOf = _lastActive = active;
  }

  Future<void> _check() async {
    final messenger = ScaffoldMessenger.of(context);
    try {
      await ref.read(updatesProvider.notifier).check(hostId: _host.hostId);
    } on Object catch (error) {
      messenger.showSnackBar(
        SnackBar(
          content: Text('Check ${_host.hostName}: ${errorMessage(error)}'),
        ),
      );
    }
  }

  Future<void> _reboot() async {
    final name = _host.hostName;
    final sure = await confirm(
      context,
      title: 'Reboot $name?',
      text: 'Everything on it is down until it is back.',
      action: 'Reboot',
    );
    if (!sure || !mounted) return;
    final messenger = ScaffoldMessenger.of(context);
    final updates = ref.read(updatesProvider.notifier);
    final jobs = ref.read(jobsProvider.notifier);
    setState(() => _rebooting = true);
    String? said;
    try {
      String? job;
      await withFreshCode(
        context,
        ref,
        () async => job = await updates.reboot(_host.hostId),
        reason: 'A reboot stops everything on $name.',
      );
      if (job case final job?) {
        await jobs.follow(job);
        said = '$name is rebooting.';
      }
    } on ActionOutcomeUnknown {
      // The hub went down with its own host, or was away meanwhile.
      said = 'Reboot $name: sent, result unknown';
    } on ActionFailed catch (error) {
      said = 'Reboot $name: $error';
    } on Object catch (error) {
      said = 'Reboot $name: ${errorMessage(error)}';
    }
    if (said != null) {
      messenger.showSnackBar(SnackBar(content: Text(said)));
    }
    if (mounted) setState(() => _rebooting = false);
  }

  @override
  Widget build(BuildContext context) {
    final host = _host;
    final rollout = ref.watch(
      updatesProvider.select((u) => u.value?.activeRollout != null),
    );
    final enabled =
        host.online && host.activeRun == null && !rollout && !_rebooting;
    final muted = TextStyle(
      color: Theme.of(context).colorScheme.onSurfaceVariant,
    );
    return Card(
      key: ValueKey('updates:${host.hostId}'),
      child: Padding(
        padding: const EdgeInsets.all(Space.lg),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: Space.md,
          children: [
            if (!host.agentTooOld && host.configured && isWide(context))
              Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: Space.md,
                children: [
                  Expanded(child: _Title(host)),
                  Flexible(flex: 2, child: _buttons(enabled)),
                ],
              )
            else
              _Title(host),
            if (host.agentTooOld)
              const _Hint(
                'Agent too old for updates',
                'Update incus-ui-agent on this host by hand once.',
              )
            else if (!host.configured)
              host.online
                  ? const _Hint(
                      'Updates not configured',
                      'To update it from here, set '
                          'services.incus-ui-agent.update.enable = true in '
                          'its NixOS configuration.',
                    )
                  : Text(
                      'What can be updated shows when it is online.',
                      style: muted,
                    )
            else ...[
              _Available(host, onRetry: host.online ? _check : null),
              if (host.rebootNeeded)
                _RebootNeeded(
                  host,
                  busy: _rebooting,
                  onReboot: enabled ? _reboot : null,
                ),
              if (!isWide(context)) _buttons(enabled),
              if (!host.online)
                Text('The host is not online.', style: muted)
              else if (rollout)
                Text('Wait until “Update all” is done.', style: muted),
            ],
            // Also on a host that can't be updated any more.
            if (_run case final run?) ..._lastRun(run),
          ],
        ),
      ),
    );
  }

  Widget _buttons(bool enabled) {
    final host = _host;
    return Wrap(
      alignment: isWide(context) ? WrapAlignment.end : WrapAlignment.start,
      spacing: Space.sm,
      runSpacing: Space.sm,
      children: [
        // Without something new too: an update that failed late has the new
        // inputs already, and can only be tried again this way.
        for (final (scope, isNew) in [
          (UpdateScope.incusUi, host.incusUiUpdate),
          (UpdateScope.all, host.anyUpdate),
        ])
          _button(
            filled: isNew,
            key: ValueKey('update-${scope.value}:${host.hostId}'),
            onPressed: enabled
                ? () => showUpdatePreviewDialog(context, ref, host, scope)
                : null,
            child: Text(scope.action),
          ),
        MenuAnchor(
          menuChildren: [
            for (final scope in UpdateScope.values)
              MenuItemButton(
                key: ValueKey('preview-${scope.value}:${host.hostId}'),
                onPressed: enabled
                    ? () => showUpdatePreviewDialog(
                        context,
                        ref,
                        host,
                        scope,
                        previewOnly: true,
                      )
                    : null,
                child: Text('Preview ${scope.what}'),
              ),
          ],
          builder: (_, menu, _) {
            final key = ValueKey('preview:${host.hostId}');
            final onPressed = enabled
                ? () => menu.isOpen ? menu.close() : menu.open()
                : null;
            return isWide(context)
                ? TextButton(
                    key: key,
                    onPressed: onPressed,
                    child: const Text('Preview'),
                  )
                : IconButton(
                    key: key,
                    tooltip: 'Preview',
                    onPressed: onPressed,
                    icon: const Icon(Icons.visibility_outlined),
                  );
          },
        ),
      ],
    );
  }

  static Widget _button({
    required bool filled,
    required Key key,
    required VoidCallback? onPressed,
    required Widget child,
  }) => filled
      ? FilledButton(key: key, onPressed: onPressed, child: child)
      : OutlinedButton(key: key, onPressed: onPressed, child: child);

  List<Widget> _lastRun(UpdateRunSummary run) {
    final open = _logOf == run.id;
    final failed = run.state == UpdateRunState.failed;
    return [
      const Divider(),
      Row(
        spacing: Space.md,
        children: [
          if (run.isActive)
            const SizedBox.square(
              dimension: Sizes.iconSmall,
              child: CircularProgressIndicator(strokeWidth: 2),
            ),
          Expanded(child: Text(run.isActive ? run.progress : run.outcome)),
          TextButton(
            key: ValueKey('log-toggle:${_host.hostId}'),
            onPressed: () => setState(() => _logOf = open ? null : run.id),
            child: Text(open ? 'Hide log' : 'Show log'),
          ),
        ],
      ),
      if (run.message case final message? when failed)
        SelectableText(
          message,
          style: TextStyle(color: Theme.of(context).colorScheme.error),
        ),
      if (open)
        UpdateLogViewer(
          runId: run.id,
          hostId: _host.hostId,
          live: run.isActive,
        ),
    ];
  }
}

class _Title extends StatelessWidget {
  const _Title(this.host);

  final HostUpdateSummary host;

  @override
  Widget build(BuildContext context) => Wrap(
    spacing: Space.lg,
    runSpacing: Space.xs,
    crossAxisAlignment: WrapCrossAlignment.center,
    children: [
      Semantics(
        link: true,
        child: InkWell(
          borderRadius: BorderRadius.circular(Corner.sm),
          onTap: () => context.go(hostPath(host.hostId, tab: 'updates')),
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: Space.xs),
            child: Text(
              host.hostName,
              style: codeStyle.copyWith(
                fontSize: FontSizes.body,
                fontWeight: Weights.heading,
              ),
            ),
          ),
        ),
      ),
      host.online
          ? const StatusLabel(tone: StatusTone.running, text: 'Online')
          : const StatusLabel(tone: StatusTone.offline, text: 'Offline'),
      if (host.isHubHost)
        const Tooltip(message: 'The hub runs on this host', child: Tag('Hub')),
    ],
  );
}

/// Why a host can't be updated from here, and what helps.
class _Hint extends StatelessWidget {
  const _Hint(this.what, this.hint);

  final String what;
  final String hint;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: Space.xs,
    children: [
      Text(what),
      SelectableText(
        hint,
        style: TextStyle(color: Theme.of(context).colorScheme.onSurfaceVariant),
      ),
    ],
  );
}

/// What the last check found, or why it failed.
class _Available extends StatelessWidget {
  const _Available(this.host, {required this.onRetry});

  final HostUpdateSummary host;

  /// Null while the host can't be asked.
  final VoidCallback? onRetry;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    final incusUi = host.incusUiChange;
    final system = host.systemChanges;
    final checked = host.checkedAt;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: Space.sm,
      children: [
        if (host.checkError case final error? when !host.checking)
          Wrap(
            spacing: Space.sm,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(
                'Check failed: $error',
                style: TextStyle(color: colors.error),
              ),
              TextButton(
                key: ValueKey('retry-check:${host.hostId}'),
                onPressed: onRetry,
                child: const Text('Retry'),
              ),
            ],
          ),
        if (host.incusUiUpdate)
          Wrap(
            spacing: Space.sm,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              const NoticeLabel('incus-ui update available'),
              if (incusUi != null) InputChange(incusUi),
            ],
          ),
        if (system.isNotEmpty)
          ExpansionTile(
            title: Text(
              'System updates available '
              '(${system.length} ${system.length == 1 ? 'input' : 'inputs'})',
              style: Theme.of(context).textTheme.bodyMedium,
            ),
            dense: true,
            tilePadding: EdgeInsets.zero,
            childrenPadding: const EdgeInsets.only(bottom: Space.sm),
            expandedAlignment: Alignment.centerLeft,
            shape: const Border(),
            children: [InputChanges(system)],
          ),
        // An old result under a failed check could be wrong by now.
        if (!host.anyUpdate && checked != null && host.checkError == null)
          const Text('Up to date'),
        Text(
          host.checking
              ? 'Checking…'
              : checked == null
              ? 'Not checked yet'
              : 'Checked ${ago(checked)}',
          style: TextStyle(color: colors.onSurfaceVariant),
        ),
      ],
    );
  }
}

class _RebootNeeded extends StatelessWidget {
  const _RebootNeeded(this.host, {required this.busy, required this.onReboot});

  final HostUpdateSummary host;
  final bool busy;

  /// Null while it can't be done.
  final VoidCallback? onReboot;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    final note = host.rebootNote;
    return Container(
      padding: const EdgeInsets.symmetric(
        horizontal: Space.md,
        vertical: Space.sm,
      ),
      decoration: BoxDecoration(
        color: colors.surfaceContainerHighest,
        borderRadius: BorderRadius.circular(Corner.md),
      ),
      child: Row(
        spacing: Space.md,
        children: [
          Icon(
            Icons.restart_alt,
            size: Sizes.icon,
            color: StatusTone.offline.color(context),
          ),
          Expanded(
            child: host.allowReboot
                ? const Text('Reboot needed to run the new kernel')
                : note == null
                ? const Text('Reboot needed: update boot image manually')
                : Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      const Text('Reboot needed'),
                      SelectableText(note),
                    ],
                  ),
          ),
          if (host.allowReboot)
            OutlinedButton(
              key: ValueKey('reboot:${host.hostId}'),
              onPressed: onReboot,
              child: Text(busy ? 'Rebooting…' : 'Reboot'),
            ),
        ],
      ),
    );
  }
}
