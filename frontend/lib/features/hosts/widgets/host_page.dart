import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' show HostSummary, InstanceSummary;
import '../../../core/api.dart';
import '../../../core/confirm_name_dialog.dart';
import '../../../core/reauth.dart';
import '../../../core/format.dart';
import '../../../core/section.dart';
import '../../../core/status_label.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../../core/usage_bar.dart';
import '../../files/data/file_paths.dart';
import '../../files/widgets/files_tab.dart';
import '../../images/data/image_view.dart' show imagesPath;
import '../../instances/data/instance_availability.dart';
import '../../instances/data/instance_view.dart';
import '../../instances/providers/instances_provider.dart';
import '../../instances/widgets/instance_status.dart';
import '../../instances/widgets/project_label.dart';
import '../../instances/widgets/version_note.dart';
import '../../networks/providers/networks_provider.dart' show networksPath;
import '../../profiles/providers/profiles_provider.dart' show profilesPath;
import '../../projects/providers/projects_provider.dart' show projectsPath;
import '../../shell_layout/data/destinations.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../../shell_layout/widgets/route_tabs.dart';
import '../../shell_layout/widgets/shell_layout.dart' show isWide;
import '../../storage/data/storage_view.dart';
import '../../terminal/data/popout.dart';
import '../../terminal/data/shell_target.dart';
import '../../terminal/widgets/terminal_bar.dart';
import '../../terminal/widgets/terminal_pane.dart';
import '../../updates/providers/updates_provider.dart';
import '../../updates/widgets/host_power_actions.dart';
import '../../updates/widgets/host_updates_tab.dart';
import '../data/host_usage.dart';
import '../data/host_view.dart';
import '../providers/hosts_provider.dart';
import 'host_status.dart';

/// The tabs, by their name in the URL.
enum HostTab implements PageTab {
  overview('Overview'),
  shell('Shell'),
  files('Files'),
  updates('Updates');

  const HostTab(this.label);

  @override
  final String label;

  @override
  bool get isTerminal => this == shell;
}

/// One host: `/hosts/:h?tab=`.
class HostPage extends ConsumerWidget {
  const HostPage({super.key, required this.hostId, this.tab, this.folder});

  final String hostId;

  /// The `tab` of the URL; anything unknown is Overview.
  final String? tab;

  /// The `path` of the URL: the folder in the Files tab.
  final String? folder;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final tab = pageTab(HostTab.values, this.tab);
    final toFirstTab = backToFirstTab(
      context,
      tab,
      first: hostPath(hostId, tab: HostTab.values.first.name),
    );
    return PageBack(
      toFirstTab:
          toFirstTab ??
          (tab == HostTab.files ? folderUp(context, _files, folder) : null),
      list: '/hosts',
      child: _page(context, ref, tab, toFirstTab),
    );
  }

  FileOwner get _files => (hostId: hostId, project: null, instance: null);

  /// [toFirstTab] is there while the terminal has the whole screen.
  Widget _page(
    BuildContext context,
    WidgetRef ref,
    HostTab tab,
    VoidCallback? toFirstTab,
  ) {
    final hosts = ref.watch(hostsProvider);
    final list = hosts.value;
    if (list == null) {
      return Column(
        children: [
          if (toFirstTab != null)
            TerminalBar(title: 'Host', onBack: toFirstTab),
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
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (toFirstTab == null) ...[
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
                  onBack: toFirstTab,
                ),
              ),
              if (tab == HostTab.overview)
                _Overview(host, onRemove: () => _remove(context, ref, host)),
              if (tab == HostTab.files)
                FilesTab(
                  owner: _files,
                  ownerName: host.name,
                  folder: cleanFolder(folder),
                  online: host.isOnline,
                ),
              if (tab == HostTab.updates)
                HostUpdatesTab(key: ValueKey(host.id), host: host),
            ],
          ),
        ),
      ],
    );
  }

  Future<void> _remove(
    BuildContext context,
    WidgetRef ref,
    HostSummary host,
  ) async {
    final messenger = ScaffoldMessenger.of(context);
    final router = GoRouter.of(context);
    final hosts = ref.read(hostsProvider.notifier);
    final sure = await showDialog<bool>(
      context: context,
      builder: (_) => ConfirmNameDialog(
        name: host.name,
        action: 'Remove',
        text: [
          'This removes ${host.name} from HaruIncus, and its agent can no '
              'longer connect.',
          'Its instances stay as they are. To have it here again, add it as '
              'a new host.',
        ],
      ),
    );
    if (sure != true || !context.mounted) return;
    try {
      final removed = await withFreshCode(
        context,
        ref,
        () => hosts.remove(host.id),
        reason: 'Removing ${host.name} needs a new code.',
      );
      // Unless they went somewhere else meanwhile.
      if (removed && context.mounted) router.go('/hosts');
    } on Object catch (error) {
      messenger.showSnackBar(
        SnackBar(
          content: Text("Couldn't remove ${host.name}: ${errorMessage(error)}"),
        ),
      );
    }
  }
}

class _Header extends StatelessWidget {
  const _Header(this.host);

  final HostSummary host;

  @override
  Widget build(BuildContext context) => PageHeader(
    title: host.name,
    mono: true,
    back: IconButton(
      key: const ValueKey('back'),
      tooltip: 'All hosts',
      icon: const Icon(Icons.arrow_back),
      onPressed: () => context.go('/hosts'),
    ),
    beside: [if (isWide(context)) HostStatusLabel(host)],
    below: [if (!isWide(context)) HostStatusLabel(host)],
  );
}

/// Its instances, how much of it is used, and what the Hosts page says.
class _Overview extends StatelessWidget {
  const _Overview(this.host, {required this.onRemove});

  final HostSummary host;
  final VoidCallback onRemove;

  @override
  Widget build(BuildContext context) {
    final instances = _Instances(host);
    final load = host.load;
    final uptime = host.uptime;
    final amounts = host.usage;
    final facts = Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Space.lg,
      children: [
        if (amounts.isNotEmpty || load != null)
          Section(
            title: 'Usage',
            children: [
              for (final amount in amounts)
                UsageRow(
                  label: amount.label,
                  value: amount.text,
                  part: amount.part,
                ),
              if (load != null) Fact('CPU load', load.toStringAsFixed(2)),
            ],
          ),
        Section(
          title: 'Details',
          children: [
            Fact('Architecture', host.arch ?? '—'),
            Fact('Incus', host.incusVersion ?? '—'),
            Fact('Agent', host.agentVersion ?? '—'),
            if (uptime != null)
              Fact('Uptime', formatDuration(Duration(seconds: uptime))),
            Fact('Last seen', hostLastSeen(host)),
          ],
        ),
        _PowerControls(host),
        Align(
          alignment: Alignment.centerLeft,
          child: OutlinedButton.icon(
            key: const ValueKey('remove-host'),
            style: OutlinedButton.styleFrom(
              foregroundColor: Theme.of(context).colorScheme.error,
            ),
            onPressed: onRemove,
            icon: const Icon(Icons.delete_outline),
            label: const Text('Remove host'),
          ),
        ),
      ],
    );
    return SingleChildScrollView(
      padding: EdgeInsets.all(pageEdge(context)),
      child: isWide(context)
          ? Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: Space.lg,
              children: [
                Expanded(flex: 3, child: instances),
                Expanded(flex: 2, child: facts),
              ],
            )
          : Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: Space.lg,
              children: [instances, _Elsewhere(host), facts],
            ),
    );
  }
}

class _PowerControls extends ConsumerStatefulWidget {
  const _PowerControls(this.host);

  final HostSummary host;

  @override
  ConsumerState<_PowerControls> createState() => _PowerControlsState();
}

class _PowerControlsState extends ConsumerState<_PowerControls> {
  bool _busy = false;

  Future<void> _run(
    Future<void> Function(
      BuildContext context,
      WidgetRef ref, {
      required String hostId,
      required String hostName,
    })
    action,
  ) async {
    setState(() => _busy = true);
    await action(
      context,
      ref,
      hostId: widget.host.id,
      hostName: widget.host.name,
    );
    if (mounted) setState(() => _busy = false);
  }

  @override
  Widget build(BuildContext context) {
    final host = widget.host;
    final updates = ref.watch(updatesProvider).value;
    final info = updates?.hosts.where((h) => h.hostId == host.id).firstOrNull;
    final rollout = updates?.activeRollout != null;
    final enabled =
        host.isOnline &&
        info != null &&
        !info.agentTooOld &&
        info.configured &&
        info.allowReboot &&
        info.activeRun == null &&
        !rollout &&
        !_busy;
    final String? note = switch ((host.isOnline, info)) {
      (false, _) => 'The host is offline.',
      (_, null) => null,
      (_, final u?) when u.agentTooOld =>
        'Agent too old for remote power controls.',
      (_, final u?) when !u.configured =>
        'Updates are off on this host, so reboot and shut down are disabled.',
      (_, final u?) when !u.allowReboot =>
        u.rebootNote ?? 'Reboot and shut down are disabled on this host.',
      (_, final u?) when u.activeRun != null =>
        'Wait until the update on this host is done.',
      _ when rollout => 'Wait until “Update all” is done.',
      _ => null,
    };
    final error = Theme.of(context).colorScheme.error;
    return Section(
      title: 'Power',
      children: [
        Padding(
          padding: const EdgeInsets.all(Space.lg),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: Space.sm,
            children: [
              Wrap(
                spacing: Space.sm,
                runSpacing: Space.sm,
                children: [
                  OutlinedButton.icon(
                    key: const ValueKey('reboot-host'),
                    onPressed: enabled
                        ? () => _run(confirmAndRebootHost)
                        : null,
                    icon: const Icon(Icons.restart_alt),
                    label: const Text('Reboot'),
                  ),
                  OutlinedButton.icon(
                    key: const ValueKey('shutdown-host'),
                    style: OutlinedButton.styleFrom(foregroundColor: error),
                    onPressed: enabled
                        ? () => _run(confirmAndShutdownHost)
                        : null,
                    icon: const Icon(Icons.power_settings_new),
                    label: const Text('Shut down'),
                  ),
                ],
              ),
              if (note != null)
                Text(
                  note,
                  style: TextStyle(
                    color: Theme.of(context).colorScheme.onSurfaceVariant,
                  ),
                ),
            ],
          ),
        ),
      ],
    );
  }
}

/// The way to what the bottom bar has no place for, with this host picked.
class _Elsewhere extends StatelessWidget {
  const _Elsewhere(this.host);

  final HostSummary host;

  @override
  Widget build(BuildContext context) {
    Widget row(Destination to, String path) => InkWell(
      key: ValueKey('to-${to.name}'),
      onTap: () => context.go(path),
      child: ConstrainedBox(
        constraints: const BoxConstraints(minHeight: Sizes.row),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: Space.lg),
          child: Row(
            spacing: Space.md,
            children: [
              Icon(to.icon, size: Sizes.icon),
              Expanded(child: Text(to.label)),
              const Icon(Icons.chevron_right, size: Sizes.icon),
            ],
          ),
        ),
      ),
    );
    return Section(
      rows: true,
      children: [
        row(Destination.storage, storagePath(host: host.id)),
        row(Destination.networks, networksPath(host: host.id)),
        row(Destination.profiles, profilesPath(host: host.id)),
        row(Destination.images, imagesPath(host: host.id)),
        row(Destination.projects, projectsPath(host: host.id)),
      ],
    );
  }
}

class _Instances extends ConsumerWidget {
  const _Instances(this.host);

  final HostSummary host;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final instances = ref.watch(instancesProvider);
    final mine = instances.value?.where((i) => i.hostId == host.id);
    return Section(
      title: 'Instances',
      rows: true,
      children: mine != null && mine.isNotEmpty
          ? [
              for (final instance in sortInstances(mine, InstanceSort.name))
                _InstanceLink(instance),
            ]
          : [
              Padding(
                padding: const EdgeInsets.all(Space.lg),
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
    );
  }
}

class _InstanceLink extends ConsumerWidget {
  const _InstanceLink(this.instance);

  final InstanceSummary instance;

  @override
  Widget build(BuildContext context, WidgetRef ref) => InkWell(
    key: ValueKey('open:${instance.key}'),
    onTap: () => context.go(instancePath(instance.ref)),
    child: Padding(
      padding: const EdgeInsets.symmetric(
        horizontal: Space.lg,
        vertical: Space.sm,
      ),
      child: Row(
        spacing: Space.md,
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                NameWithProject(
                  name: Text(
                    instance.name,
                    style: codeStyle.copyWith(fontWeight: Weights.strong),
                  ),
                  project: instance.project,
                ),
                Text(
                  kindLabel(instance.kind),
                  style: TextStyle(
                    color: Theme.of(context).colorScheme.onSurfaceVariant,
                  ),
                ),
                VersionNote(instance),
              ],
            ),
          ),
          EndOfRow(
            InstanceStatus(
              instance: instance,
              availability: availabilityOf(
                instance,
                ref.watch(hostsByIdProvider),
              ),
            ),
          ),
        ],
      ),
    ),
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
            padding: EdgeInsets.symmetric(
              horizontal: pageEdge(context),
              vertical: Space.sm,
            ),
            child: Wrap(
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: Space.lg,
              runSpacing: Space.sm,
              children: [
                Text(
                  'A shell on ${widget.host.name} itself, as its shell user.',
                  style: TextStyle(
                    color: Theme.of(context).colorScheme.onSurfaceVariant,
                  ),
                ),
                if (ref.watch(openPopoutProvider) case final openPopout?)
                  OutlinedButton.icon(
                    key: const ValueKey('pop-out'),
                    onPressed: () => popOut(
                      context,
                      openPopout,
                      hostPopoutPath(widget.host.id),
                      'incus-host-${widget.host.id}-shell',
                    ),
                    icon: const Icon(Icons.open_in_new, size: Sizes.iconSmall),
                    label: const Text('Pop out'),
                  ),
              ],
            ),
          ),
        Expanded(
          child: available
              ? TerminalPane(
                  target: ShellTarget.host(widget.host.id),
                  title: widget.host.name,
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
        const SizedBox(height: Space.md),
        OutlinedButton(
          onPressed: () => context.go('/hosts'),
          child: const Text('Back to hosts'),
        ),
      ],
    ),
  );
}
