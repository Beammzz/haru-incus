import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart' show InstanceSummary;
import '../../../../core/api.dart';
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
import '../../../shell_layout/widgets/shell_layout.dart' show isWide;
import 'config_tab.dart';
import 'delete_dialog.dart';
import 'detail_placeholder.dart';
import 'log_tab.dart';
import 'out_of_date.dart';
import 'overview_tab.dart';
import 'snapshots_tab.dart';
import 'terminal_tab.dart';

/// The tabs, by their name in the URL.
enum DetailTab {
  overview('Overview'),
  snapshots('Snapshots'),
  terminal('Terminal'),
  log('Log'),
  config('Config');

  const DetailTab(this.label);

  final String label;
}

/// One instance: `/hosts/:h/instances/:n?tab=`.
class InstanceDetailPage extends ConsumerWidget {
  const InstanceDetailPage({super.key, required this.instance, this.tab});

  final InstanceRef instance;

  /// The `tab` of the URL; anything unknown is Overview.
  final String? tab;

  @override
  Widget build(BuildContext context, WidgetRef ref) => PopScope(
    // Android's Back: to the list, not out of the app.
    canPop: false,
    onPopInvokedWithResult: (popped, _) {
      if (!popped) context.go('/instances');
    },
    child: _page(context, ref),
  );

  Widget _page(BuildContext context, WidgetRef ref) {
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
    final tab = DetailTab.values.asNameMap()[this.tab] ?? DetailTab.overview;

    final availability = summary == null
        ? const Availability(online: true)
        : availabilityOf(summary, ref.watch(hostsByIdProvider));
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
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
        _Tabs(
          selected: tab,
          onSelect: (tab) => context.go(instancePath(instance, tab: tab.name)),
        ),
        Expanded(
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
      builder: (_) =>
          DeleteInstanceDialog(name: instance.name, running: warned),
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

/// The tab bar; which one is selected comes from the URL.
class _Tabs extends StatefulWidget {
  const _Tabs({required this.selected, required this.onSelect});

  final DetailTab selected;
  final ValueChanged<DetailTab> onSelect;

  @override
  State<_Tabs> createState() => _TabsState();
}

class _TabsState extends State<_Tabs> with SingleTickerProviderStateMixin {
  late final _controller = TabController(
    length: DetailTab.values.length,
    initialIndex: widget.selected.index,
    vsync: this,
  );

  @override
  void didUpdateWidget(_Tabs old) {
    super.didUpdateWidget(old);
    if (_controller.index != widget.selected.index) {
      _controller.animateTo(widget.selected.index);
    }
  }

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => TabBar(
    controller: _controller,
    isScrollable: true,
    tabAlignment: isWide(context) ? TabAlignment.start : TabAlignment.center,
    onTap: (index) => widget.onSelect(DetailTab.values[index]),
    tabs: [for (final tab in DetailTab.values) Tab(text: tab.label)],
  );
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
