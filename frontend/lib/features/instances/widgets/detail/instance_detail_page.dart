import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart' show InstanceSummary;
import '../../../../core/api.dart';
import '../../../../core/confirm_name_dialog.dart';
import '../../../files/data/file_paths.dart';
import '../../../files/widgets/files_tab.dart';
import '../../../hosts/providers/hosts_provider.dart';
import '../../data/instance_availability.dart';
import '../../data/instance_op.dart';
import '../../data/instance_view.dart';
import '../../providers/instance_actions.dart';
import '../../providers/instance_detail_provider.dart';
import '../../providers/instances_provider.dart';
import '../../providers/update_check_provider.dart';
import '../instance_action_buttons.dart';
import '../instance_status.dart';
import '../version_note.dart';
import '../../../shell_layout/widgets/route_tabs.dart';
import 'config_tab.dart';
import 'detail_placeholder.dart';
import 'log_tab.dart';
import 'out_of_date.dart';
import 'overview_tab.dart';
import 'snapshots_tab.dart';
import 'terminal_tab.dart';

/// The tabs, by their name in the URL.
enum DetailTab implements PageTab {
  overview('Overview'),
  snapshots('Snapshots'),
  terminal('Terminal'),
  files('Files'),
  log('Log'),
  config('Config');

  const DetailTab(this.label);

  @override
  final String label;

  @override
  bool get isTerminal => this == terminal;
}

/// One instance: `/hosts/:h/instances/:n?tab=`.
class InstanceDetailPage extends ConsumerWidget {
  const InstanceDetailPage({
    super.key,
    required this.instance,
    this.tab,
    this.folder,
  });

  final InstanceRef instance;

  /// The `tab` of the URL; anything unknown is Overview.
  final String? tab;

  /// The `path` of the URL: the folder in the Files tab.
  final String? folder;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final tab = pageTab(DetailTab.values, this.tab);
    final toFirstTab = backToFirstTab(
      context,
      tab,
      first: instancePath(instance, tab: DetailTab.values.first.name),
    );
    return PageBack(
      toFirstTab:
          toFirstTab ??
          (tab == DetailTab.files ? folderUp(context, _files, folder) : null),
      list: '/instances',
      child: _page(context, ref, tab, toFirstTab),
    );
  }

  FileOwner get _files => (hostId: instance.hostId, instance: instance.name);

  /// [toFirstTab] is there while the terminal has the whole screen.
  Widget _page(
    BuildContext context,
    WidgetRef ref,
    DetailTab tab,
    VoidCallback? toFirstTab,
  ) {
    final state = ref.watch(instanceDetailProvider(instance));
    // The list knows it even when its host is offline.
    final listed = ref.watch(
      instancesProvider.select(
        (list) => list.value?.where((i) => i.ref == instance).firstOrNull,
      ),
    );
    final summary = listed ?? state.detail?.summary;
    // Once Overview has asked for it, the update check lasts as long as the
    // page: not asked again after another tab, or after a swap hid the card.
    final check = updateCheckProvider(instance);
    if (ref.read(check.exists)) ref.listen(check, (_, _) {});
    if (state.gone) return const _Gone();

    final availability = summary == null
        ? const Availability(online: true)
        : availabilityOf(summary, ref.watch(hostsByIdProvider));
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (toFirstTab == null) ...[
          _Header(
            instance: instance,
            summary: summary,
            availability: availability,
            onDelete: state.detail == null
                ? null
                : () => _delete(context, ref, state.detail!.ephemeral),
          ),
          if (state.detail != null &&
              (!availability.online || state.error != null))
            OutOfDate(
              availability.online
                  ? errorMessage(state.error!)
                  : 'the host is not online.',
              onRetry: availability.online
                  ? ref.read(instanceDetailProvider(instance).notifier).refresh
                  : null,
            ),
          RouteTabs(
            labels: [for (final tab in DetailTab.values) tab.label],
            selected: tab.index,
            onSelect: (index) => context.go(
              instancePath(instance, tab: DetailTab.values[index].name),
            ),
          ),
        ],
        Expanded(
          // The same one with and without those above: its shell stays.
          key: const ValueKey('body'),
          child: Stack(
            fit: StackFit.expand,
            children: [
              // Behind the other tabs too: its shell lives as long as the page.
              Visibility(
                visible: tab == DetailTab.terminal,
                maintainState: true,
                child: TerminalTab(
                  instance: instance,
                  summary: summary,
                  online: availability.online,
                  shown: tab == DetailTab.terminal,
                  onBack: toFirstTab,
                  error: state.error,
                  onRetry: ref
                      .read(instanceDetailProvider(instance).notifier)
                      .refresh,
                ),
              ),
              if (tab != DetailTab.terminal)
                _body(ref, tab, state, summary, availability.online),
            ],
          ),
        ),
      ],
    );
  }

  Widget _body(
    WidgetRef ref,
    DetailTab tab,
    DetailState state,
    InstanceSummary? summary,
    bool online,
  ) {
    final detail = state.detail;
    return switch (tab) {
      DetailTab.overview => OverviewTab(
        instance: instance,
        state: state,
        online: online,
      ),
      DetailTab.snapshots => SnapshotsTab(
        instance: instance,
        online: online,
        running: summary?.isRunning ?? false,
      ),
      DetailTab.terminal => const SizedBox.shrink(), // kept in the page itself
      DetailTab.files => FilesTab(
        owner: _files,
        ownerName: instance.name,
        folder: cleanFolder(folder),
        online: online,
      ),
      DetailTab.log => LogTab(instance: instance, online: online),
      DetailTab.config when detail != null => ConfigTab(detail: detail),
      DetailTab.config => DetailPlaceholder(
        what: 'Details',
        online: online,
        error: state.error,
        onRetry: ref.read(instanceDetailProvider(instance).notifier).refresh,
      ),
    };
  }

  Future<void> _delete(
    BuildContext context,
    WidgetRef ref,
    bool ephemeral,
  ) async {
    bool mustStop() =>
        (ref
                    .read(instancesProvider)
                    .value
                    ?.where((i) => i.ref == instance)
                    .firstOrNull ??
                ref.read(instanceDetailProvider(instance)).detail?.summary)
            ?.mustStopToDelete ??
        false;
    final ops = ref.read(instanceActionsProvider.notifier);
    final router = GoRouter.of(context);
    final warned = mustStop();
    final sure = await showDialog<bool>(
      context: context,
      builder: (_) => ConfirmNameDialog(
        name: instance.name,
        action: 'Delete',
        text: [
          'This deletes ${instance.name} and its snapshots. '
              "It can't be undone.",
          if (warned) "It's running and will be force-stopped first.",
        ],
      ),
    );
    if (sure != true || !context.mounted) return;
    // It may have stopped or gone while the name was typed. One that started
    // meanwhile is not force-stopped: the dialog didn't say so.
    if (ref.read(instanceDetailProvider(instance)).gone) {
      return router.go('/instances');
    }
    final running = warned && mustStop();
    final deleted = await runOp(
      context,
      InstanceOp.delete,
      instance.name,
      () => ops.delete(instance, running: running, ephemeral: ephemeral),
    );
    // Unless they went somewhere else meanwhile.
    if (deleted && context.mounted) router.go('/instances');
  }
}

class _Header extends StatelessWidget {
  const _Header({
    required this.instance,
    required this.summary,
    required this.availability,
    required this.onDelete,
  });

  final InstanceRef instance;
  final InstanceSummary? summary;
  final Availability availability;
  final VoidCallback? onDelete;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final summary = this.summary;
    return Padding(
      padding: const EdgeInsets.fromLTRB(8, 12, 16, 8),
      child: Wrap(
        alignment: WrapAlignment.spaceBetween,
        crossAxisAlignment: WrapCrossAlignment.center,
        spacing: 16,
        children: [
          Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              IconButton(
                key: const ValueKey('back'),
                tooltip: 'All instances',
                icon: const Icon(Icons.arrow_back),
                onPressed: () => context.go('/instances'),
              ),
              const SizedBox(width: 4),
              Flexible(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      instance.name,
                      style: theme.textTheme.headlineSmall,
                      overflow: TextOverflow.ellipsis,
                    ),
                    if (summary != null)
                      Text(
                        '${summary.hostName} · ${kindLabel(summary.kind)}',
                        style: TextStyle(
                          color: theme.colorScheme.onSurfaceVariant,
                        ),
                      ),
                    if (summary != null) VersionNote(summary),
                  ],
                ),
              ),
              if (summary != null) ...[
                const SizedBox(width: 20),
                Flexible(
                  child: InstanceStatus(
                    instance: summary,
                    availability: availability,
                  ),
                ),
              ],
            ],
          ),
          if (summary != null)
            InstanceActionButtons(
              instance: summary,
              enabled: availability.online,
              full: true,
              onDelete: onDelete,
            ),
        ],
      ),
    );
  }
}

class _Gone extends StatelessWidget {
  const _Gone();

  @override
  Widget build(BuildContext context) => Center(
    child: Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        const Text('This instance no longer exists.'),
        const SizedBox(height: 12),
        FilledButton.tonal(
          onPressed: () => context.go('/instances'),
          child: const Text('Back to instances'),
        ),
      ],
    ),
  );
}
