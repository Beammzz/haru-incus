import 'dart:math';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/app_name.dart';
import '../../../core/device_store.dart';
import '../../../core/events.dart';
import '../../../core/format.dart';
import '../../../core/status_label.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../../core/usage_bar.dart';
import '../../hosts/data/host_usage.dart';
import '../../hosts/data/host_view.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../instances/data/instance_availability.dart';
import '../../instances/data/instance_view.dart';
import '../../instances/providers/instances_provider.dart';
import '../../instances/providers/pins_provider.dart';
import '../../instances/widgets/project_label.dart';
import '../../updates/data/update_view.dart';
import '../../updates/providers/updates_provider.dart';
import '../data/destinations.dart';

/// The wide layout's left side: the main pages, every host with its use, and
/// the pinned instances.
class Sidebar extends ConsumerWidget {
  const Sidebar({super.key, required this.location, this.project});

  /// The path of the page that shows.
  final String location;

  /// The project in the URL of an instance's page.
  final String? project;

  static const width = 204.0;

  /// With more hosts than this, each is a single line.
  static const _roomForBars = 4;

  /// Below this height, with text of the usual size, even the pages scroll: a
  /// phone on its side with its keyboard open.
  static const _roomForPages = 530.0;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final hosts = ref.watch(hostsProvider).value ?? const <HostSummary>[];
    final byId = ref.watch(hostsByIdProvider);
    final instances =
        ref.watch(instancesProvider).value ?? const <InstanceSummary>[];
    final updates = ref.watch(updatesProvider).value?.hosts ?? const [];
    final updateCount = ref.watch(updatesAvailableCountProvider);
    final pins = ref.watch(pinnedInstancesProvider);
    final theme = Theme.of(context);

    bool runs(InstanceSummary i) =>
        i.isRunning && !i.stale && availabilityOf(i, byId).online;
    final running = instances.where(runs).length;
    final online = hosts.where((h) => h.isOnline).length;
    final selected = Destination.of(location);

    Widget page(Destination d, {Widget? end}) => _Row(
      key: ValueKey('nav-${d.name}'),
      selected: d == selected,
      onTap: () => context.go(d.path),
      child: Row(
        spacing: Space.sm,
        children: [
          Icon(
            d == selected ? d.selectedIcon : d.icon,
            size: Sizes.iconSmall,
            color: d == selected ? theme.colorScheme.primary : null,
          ),
          Expanded(child: _OneLine(d.label, strong: true)),
          ?end,
        ],
      ),
    );
    Widget count(int part, int all, String what) => all == 0
        ? const SizedBox.shrink()
        : _Note('$part/$all', label: '$part $what of $all');

    final pages = [
      Padding(
        padding: const EdgeInsets.fromLTRB(Space.sm, 0, Space.sm, Space.md),
        child: AppName(size: Sizes.icon, style: theme.textTheme.titleMedium),
      ),
      page(
        Destination.instances,
        end: count(running, instances.length, 'running'),
      ),
      page(Destination.hosts, end: count(online, hosts.length, 'online')),
      page(Destination.storage),
      page(Destination.networks),
      page(Destination.profiles),
      page(Destination.images),
      page(Destination.projects),
      page(Destination.dashboard),
      page(
        Destination.updates,
        end: updateCount == 0
            ? null
            : Badge(
                label: Text(
                  '$updateCount',
                  semanticsLabel: '$updateCount available',
                ),
              ),
      ),
    ];
    final lists = [
      _Part(
        name: 'hosts',
        title: 'Hosts',
        note: hosts.length > _roomForBars ? '${hosts.length}' : null,
        children: [
          for (final host in hosts)
            _HostEntry(
              host,
              selected: location == hostPath(host.id),
              small: hosts.length > _roomForBars,
              running: instances
                  .where((i) => i.hostId == host.id && runs(i))
                  .length,
              run: updates
                  .where((u) => u.hostId == host.id)
                  .firstOrNull
                  ?.activeRun,
            ),
        ],
      ),
      _Part(
        name: 'pins',
        title: 'Pinned',
        children: [
          for (final pin in pins)
            _Pin(
              pin,
              availability: availabilityOf(pin, byId),
              selected:
                  location ==
                      instancePath((
                        hostId: pin.hostId,
                        project: defaultProject,
                        name: pin.name,
                      )) &&
                  pin.inProject == (project ?? defaultProject),
            ),
          if (pins.isEmpty)
            const Padding(
              padding: EdgeInsets.symmetric(horizontal: Space.sm),
              child: _Note('Pin an instance from its menu to keep it here.'),
            ),
        ],
      ),
    ];
    final foot = [
      page(Destination.settings),
      const Padding(
        padding: EdgeInsets.fromLTRB(Space.sm, Space.xs, Space.sm, 0),
        child: _Connection(),
      ),
    ];

    const sides = EdgeInsets.symmetric(horizontal: Space.sm);
    Widget column(List<Widget> children) => Padding(
      padding: sides,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: children,
      ),
    );
    return Semantics(
      container: true,
      explicitChildNodes: true,
      child: SizedBox(
        width: width,
        child: Padding(
          padding: const EdgeInsets.symmetric(vertical: Space.md),
          child: LayoutBuilder(
            builder: (context, box) {
              final text = MediaQuery.textScalerOf(context).scale(1);
              if (box.maxHeight < _roomForPages * max(1, text)) {
                return ListView(
                  padding: sides,
                  children: [...pages, ...lists, ...foot],
                );
              }
              return Column(
                children: [
                  column(pages),
                  const SizedBox(height: Space.sm),
                  const Divider(),
                  Expanded(
                    child: ListView(padding: sides, children: lists),
                  ),
                  const Divider(),
                  const SizedBox(height: Space.sm),
                  column(foot),
                ],
              );
            },
          ),
        ),
      ),
    );
  }
}

/// Whether the app gets the hub's events.
class _Connection extends ConsumerWidget {
  const _Connection();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final (tone, text) = switch (ref.watch(eventsProvider)) {
      EventsStatus.connected => (StatusTone.running, 'Hub connected'),
      EventsStatus.connecting => (StatusTone.stopped, 'Connecting…'),
      EventsStatus.reconnecting => (StatusTone.offline, 'Reconnecting…'),
    };
    return Semantics(
      liveRegion: true,
      child: Row(
        spacing: Space.sm,
        children: [
          StatusMark(tone),
          Expanded(child: _Note(text)),
        ],
      ),
    );
  }
}

/// A list that folds. Whether it is open is kept on the device.
class _Part extends ConsumerWidget {
  const _Part({
    required this.name,
    required this.title,
    this.note,
    required this.children,
  });

  final String name;
  final String title;
  final String? note;
  final List<Widget> children;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final open = ref.watch(openPartProvider(name));
    final muted = Theme.of(context).colorScheme.onSurfaceVariant;
    return Padding(
      padding: const EdgeInsets.only(top: Space.sm),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Semantics(
            expanded: open,
            child: _Row(
              key: ValueKey('fold-$name'),
              onTap: ref.read(openPartProvider(name).notifier).toggle,
              child: Row(
                spacing: Space.sm,
                children: [
                  _Note(title, strong: true),
                  Expanded(child: _Note(note ?? '')),
                  Icon(
                    open ? Icons.expand_more : Icons.chevron_right,
                    size: Sizes.iconSmall,
                    color: muted,
                  ),
                ],
              ),
            ),
          ),
          if (open) ...children,
        ],
      ),
    );
  }
}

class _HostEntry extends StatelessWidget {
  const _HostEntry(
    this.host, {
    required this.selected,
    required this.small,
    required this.running,
    required this.run,
  });

  final HostSummary host;
  final bool selected;

  /// A single line, with the highest use instead of bars.
  final bool small;
  final int running;

  /// The update or roll back that runs on it.
  final UpdateRunSummary? run;

  @override
  Widget build(BuildContext context) {
    final amounts = host.usage;
    final top = amounts.isEmpty
        ? null
        : amounts.reduce((a, b) => b.part > a.part ? b : a);
    final seen = host.lastContact;
    final (String note, bool high) = switch (host.status) {
      _ when run != null && run!.isActive => (
        run!.kind == UpdateRunKind.rollback ? 'Rolling back' : 'Updating',
        false,
      ),
      HostStatusOnline() when small && top != null => (
        '${_short(top)} ${top.percent}',
        isHigh(top.part),
      ),
      HostStatusOnline() => ('$running running', false),
      HostStatusOffline() when seen != null => (ago(seen), false),
      _ => (host.statusText, false),
    };
    return _Row(
      key: ValueKey('side-host-${host.id}'),
      selected: selected,
      onTap: () => context.go(hostPath(host.id)),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        spacing: Space.xs,
        children: [
          Row(
            spacing: Space.sm,
            children: [
              StatusMark(host.statusTone, label: host.statusText),
              Expanded(child: _OneLine(host.name, mono: true)),
              ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: Sidebar.width / 2),
                child: _Note(note, high: high, oneLine: true),
              ),
            ],
          ),
          if (!small && amounts.isNotEmpty)
            Row(
              crossAxisAlignment: CrossAxisAlignment.end,
              spacing: Space.sm,
              children: [
                for (final amount in amounts)
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        // Three fit but for a percent or two.
                        FittedBox(
                          fit: BoxFit.scaleDown,
                          child: _Note(
                            '${_short(amount)} ${amount.percent}',
                            high: isHigh(amount.part),
                          ),
                        ),
                        UsageBar(
                          amount.part,
                          label: '${amount.label} of ${host.name}',
                          height: Space.xs,
                        ),
                      ],
                    ),
                  ),
              ],
            ),
        ],
      ),
    );
  }

  static String _short(Amount amount) =>
      amount.label == 'Memory' ? 'Mem' : amount.label;
}

class _Pin extends StatelessWidget {
  const _Pin(
    this.instance, {
    required this.availability,
    required this.selected,
  });

  final InstanceSummary instance;
  final Availability availability;
  final bool selected;

  @override
  Widget build(BuildContext context) {
    final live = availability.online && !instance.stale;
    return Row(
      children: [
        Expanded(
          child: _Row(
            key: ValueKey('pin-${instance.key}'),
            selected: selected,
            onTap: () => context.go(instancePath(instance.ref)),
            child: Row(
              spacing: Space.sm,
              children: [
                StatusMark(
                  live ? instance.statusTone : StatusTone.offline,
                  label: live ? instance.statusName : 'Host offline',
                ),
                Expanded(child: _OneLine(instance.name, mono: true)),
                ProjectLabel(instance.project),
              ],
            ),
          ),
        ),
        IconButton(
          key: ValueKey('pin-terminal-${instance.key}'),
          tooltip: 'Terminal of ${instance.name}',
          iconSize: Sizes.iconSmall,
          icon: const Icon(Icons.terminal),
          onPressed: live && instance.isRunning
              ? () => context.go(instancePath(instance.ref, tab: 'terminal'))
              : null,
        ),
      ],
    );
  }
}

/// Something to press, as wide as the sidebar.
class _Row extends StatelessWidget {
  const _Row({
    super.key,
    this.selected = false,
    required this.onTap,
    required this.child,
  });

  final bool selected;
  final VoidCallback onTap;
  final Widget child;

  @override
  Widget build(BuildContext context) => Semantics(
    selected: selected,
    button: true,
    child: Material(
      color: selected
          ? Theme.of(context).colorScheme.surfaceContainerHighest
          : Colors.transparent,
      borderRadius: BorderRadius.circular(Corner.md),
      clipBehavior: Clip.antiAlias,
      child: InkWell(
        onTap: onTap,
        child: ConstrainedBox(
          constraints: BoxConstraints(
            minHeight: isDense(context) ? Sizes.controlDense : Sizes.control,
          ),
          child: Padding(
            padding: const EdgeInsets.symmetric(
              horizontal: Space.sm,
              vertical: Space.xs,
            ),
            child: Align(
              alignment: Alignment.centerLeft,
              heightFactor: 1,
              child: child,
            ),
          ),
        ),
      ),
    ),
  );
}

class _OneLine extends StatelessWidget {
  const _OneLine(this.text, {this.mono = false, this.strong = false});

  final String text;
  final bool mono;
  final bool strong;

  @override
  Widget build(BuildContext context) => Text(
    text,
    maxLines: 1,
    softWrap: false,
    overflow: TextOverflow.ellipsis,
    style: mono
        ? codeStyle
        : strong
        ? const TextStyle(fontWeight: Weights.strong)
        : null,
  );
}

/// Small and grey, or as clear as the rest when it is [high].
class _Note extends StatelessWidget {
  const _Note(
    this.text, {
    this.label,
    this.strong = false,
    this.high = false,
    this.oneLine = false,
  });

  final String text;

  /// What a screen reader says instead.
  final String? label;
  final bool strong;
  final bool high;
  final bool oneLine;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Text(
      text,
      semanticsLabel: label,
      maxLines: oneLine ? 1 : null,
      overflow: oneLine ? TextOverflow.ellipsis : null,
      style: theme.textTheme.bodySmall?.copyWith(
        color: high
            ? theme.colorScheme.onSurface
            : theme.colorScheme.onSurfaceVariant,
        fontWeight: strong ? Weights.strong : null,
      ),
    );
  }
}
