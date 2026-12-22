import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' show HostSummary, InstanceSummary;
import '../../../core/api.dart';
import '../../../core/reauth.dart';
import '../../instances/data/instance_availability.dart';
import '../../instances/data/instance_view.dart';
import '../../instances/providers/instances_provider.dart';
import '../../instances/widgets/detail/overview_tab.dart' show Fact;
import '../../instances/widgets/instance_status.dart';
import '../../instances/widgets/version_note.dart';
import '../../shell_layout/widgets/route_tabs.dart';
import '../../shell_layout/widgets/shell_layout.dart';
import '../../terminal/data/shell_target.dart';
import '../../terminal/widgets/terminal_bar.dart';
import '../../terminal/widgets/terminal_pane.dart';
import '../data/host_view.dart';
import '../providers/hosts_provider.dart';
import 'host_status.dart';

/// The tabs, by their name in the URL.
enum HostTab {
  overview('Overview'),
  shell('Shell');

  const HostTab(this.label);

  final String label;
}

/// One host: `/hosts/:h?tab=`.
class HostPage extends ConsumerWidget {
  const HostPage({super.key, required this.hostId, this.tab});

  final String hostId;

  /// The `tab` of the URL; anything unknown is Overview.
  final String? tab;

  @override
  Widget build(BuildContext context, WidgetRef ref) => PopScope(
    // Android's Back: to the list, not out of the app. From a terminal with
    // the whole screen it does what the arrow there does.
    canPop: false,
    onPopInvokedWithResult: (popped, _) {
      if (popped) return;
      _fills(context) ? _toFirstTab(context) : context.go('/hosts');
    },
    child: _page(context, ref),
  );

  HostTab get _tab => HostTab.values.asNameMap()[tab] ?? HostTab.values.first;

  /// Whether the terminal is shown, and has the whole screen.
  bool _fills(BuildContext context) =>
      _tab == HostTab.shell && terminalFillsScreen(context);

  void _toFirstTab(BuildContext context) =>
      context.go(hostPath(hostId, tab: HostTab.values.first.name));

  Widget _page(BuildContext context, WidgetRef ref) {
    final fills = _fills(context);
    final hosts = ref.watch(hostsProvider);
    final list = hosts.value;
    if (list == null) {
      return Column(
        children: [
          if (fills)
            TerminalBar(title: 'Host', onBack: () => _toFirstTab(context)),
          Expanded(
            child: Center(
              child: hosts.hasError
                  ? Text("Couldn't load hosts: ${errorMessage(hosts.error!)}")
                  : const CircularProgressIndicator(),
            ),
          ),
        ],
      );
    }
    final host = list.where((h) => h.id == hostId).firstOrNull;
    if (host == null) return const _Gone();
    final tab = _tab;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (!fills) ...[
          _Header(host),
          RouteTabs(
            labels: [for (final tab in HostTab.values) tab.label],
            selected: tab.index,
            onSelect: (index) =>
                context.go(hostPath(hostId, tab: HostTab.values[index].name)),
          ),
        ],
        Expanded(
          // The same one with and without those above: its shell stays.
          key: const ValueKey('body'),
          child: Stack(
            fit: StackFit.expand,
            children: [
              // Behind Overview too: its shell lives as long as the page.
              Visibility(
                visible: tab == HostTab.shell,
                maintainState: true,
                child: _ShellTab(
                  host: host,
                  shown: tab == HostTab.shell,
                  onBack: fills ? () => _toFirstTab(context) : null,
                ),
              ),
              if (tab == HostTab.overview) _Overview(host),
            ],
          ),
        ),
      ],
    );
  }
}

class _Header extends StatelessWidget {
  const _Header(this.host);

  final HostSummary host;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.fromLTRB(8, 12, 16, 8),
    child: LayoutBuilder(
      builder: (context, box) => Row(
        children: [
          IconButton(
            key: const ValueKey('back'),
            tooltip: 'All hosts',
            icon: const Icon(Icons.arrow_back),
            onPressed: () => context.go('/hosts'),
          ),
          const SizedBox(width: 4),
          // Gets all that the status leaves.
          Flexible(
            child: Text(
              host.name,
              style: Theme.of(context).textTheme.headlineSmall,
              overflow: TextOverflow.ellipsis,
            ),
          ),
          const SizedBox(width: 20),
          ConstrainedBox(
            // An error's reason can be long.
            constraints: BoxConstraints(maxWidth: box.maxWidth / 2),
            child: HostStatusLabel(host),
          ),
        ],
      ),
    ),
  );
}

/// What the Hosts page says about it, and its instances.
class _Overview extends ConsumerWidget {
  const _Overview(this.host);

  final HostSummary host;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final theme = Theme.of(context);
    final instances = ref.watch(instancesProvider);
    final mine = instances.value?.where((i) => i.hostId == host.id).toList();
    return ListView(
      padding: const EdgeInsets.fromLTRB(16, 8, 16, 24),
      children: [
        Card(
          child: Padding(
            padding: const EdgeInsets.all(16),
            child: Column(
              spacing: 12,
              children: [
                Fact('Architecture', host.arch ?? '—'),
                Fact('Incus', host.incusVersion ?? '—'),
                Fact('Agent', host.agentVersion ?? '—'),
                Fact('Last seen', hostLastSeen(host)),
              ],
            ),
          ),
        ),
        const SizedBox(height: 12),
        Card(
          clipBehavior: Clip.antiAlias,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 16, 16, 8),
                child: Text('Instances', style: theme.textTheme.titleMedium),
              ),
              if (mine != null && mine.isNotEmpty)
                for (final instance in mine) _InstanceLink(instance)
              else
                Padding(
                  padding: const EdgeInsets.fromLTRB(16, 0, 16, 16),
                  child: mine != null
                      ? const Text('No instances on this host.')
                      : instances.hasError
                      ? Text(
                          "Couldn't load instances: "
                          '${errorMessage(instances.error!)}',
                        )
                      : const LinearProgressIndicator(),
                ),
            ],
          ),
        ),
      ],
    );
  }
}

class _InstanceLink extends ConsumerWidget {
  const _InstanceLink(this.instance);

  final InstanceSummary instance;

  @override
  Widget build(BuildContext context, WidgetRef ref) => ListTile(
    key: ValueKey('open:${instance.key}'),
    title: Text(instance.name),
    subtitle: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [Text(kindLabel(instance.kind)), VersionNote(instance)],
    ),
    trailing: InstanceStatus(
      instance: instance,
      availability: availabilityOf(instance, ref.watch(hostsByIdProvider)),
    ),
    onTap: () => context.go(instancePath(instance.ref)),
  );
}

/// A shell on the host itself. It opens only from the button, and then stays:
/// behind Overview, and with what it said after the host has gone offline.
class _ShellTab extends ConsumerStatefulWidget {
  const _ShellTab({required this.host, required this.shown, this.onBack});

  final HostSummary host;

  /// Whether this is the selected tab.
  final bool shown;

  /// Set when the tab has the whole screen: it then has its own bar, with this
  /// as the way back.
  final VoidCallback? onBack;

  @override
  ConsumerState<_ShellTab> createState() => _ShellTabState();
}

class _ShellTabState extends ConsumerState<_ShellTab> {
  /// Whether the tab has been on screen: no terminal is made before that.
  late bool _seen = widget.shown;

  /// Whether there is output to keep.
  bool _opened = false;

  @override
  void didUpdateWidget(_ShellTab old) {
    super.didUpdateWidget(old);
    _seen = _seen || widget.shown;
  }

  /// Runs [open], after asking for a code if the hub wants a fresh one.
  Future<bool> _guard(Future<void> Function() open) => withFreshCode(
    context,
    ref,
    open,
    reason: 'A host shell gives full control of ${widget.host.name}.',
  );

  @override
  Widget build(BuildContext context) {
    if (!_seen) return const SizedBox.shrink();
    final available = widget.host.isOnline || _opened;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (widget.onBack case final onBack?)
          TerminalBar(
            title: widget.host.name,
            subtitle: 'Shell on the host itself',
            onBack: onBack,
          )
        else if (available)
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 8, 16, 8),
            child: Text(
              'A shell on ${widget.host.name} itself, as its shell user.',
              style: TextStyle(
                color: Theme.of(context).colorScheme.onSurfaceVariant,
              ),
            ),
          ),
        Expanded(
          child: available
              ? TerminalPane(
                  target: ShellTarget.host(widget.host.id),
                  autoStart: false,
                  guard: _guard,
                  onOpened: () => _opened = true,
                )
              : const Center(child: Text('The host is offline.')),
        ),
      ],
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
        const Text('This host no longer exists.'),
        const SizedBox(height: 12),
        FilledButton.tonal(
          onPressed: () => context.go('/hosts'),
          child: const Text('Back to hosts'),
        ),
      ],
    ),
  );
}
