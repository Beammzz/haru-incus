import 'dart:async';
import 'dart:math';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/choice.dart';
import '../../../core/format.dart';
import '../../../core/section.dart';
import '../../../core/seen.dart';
import '../../../core/status_label.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../hosts/data/host_usage.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../instances/data/instance_view.dart';
import '../../instances/providers/instances_provider.dart';
import '../../instances/widgets/project_label.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../../updates/providers/updates_provider.dart';
import '../data/attention.dart';
import '../data/measure.dart';
import '../providers/dashboard_providers.dart';
import 'measure_box.dart';

/// What needs attention, and what every host uses and used.
class DashboardPage extends ConsumerStatefulWidget {
  const DashboardPage({super.key});

  /// How many hosts there is room for before only the busiest show.
  static const busiest = 4;

  @override
  ConsumerState<DashboardPage> createState() => _DashboardPageState();
}

class _DashboardPageState extends ConsumerState<DashboardPage> {
  /// The point that is looked at in every graph.
  final _at = ValueNotifier<int?>(null);
  late final Timer _tick;
  late final AppLifecycleListener _app;
  int _ticks = 0;

  static final _every = HostMetricsRange.live.readEvery;
  static const _instancesEvery = Duration(seconds: 30);

  @override
  void initState() {
    super.initState();
    _tick = Timer.periodic(_every, (_) => _read());
    // What it missed while nobody saw it.
    _app = AppLifecycleListener(onShow: () => _read(all: true));
  }

  @override
  void dispose() {
    _tick.cancel();
    _app.dispose();
    _at.dispose();
    super.dispose();
  }

  /// Reads again what has something new, while the page is seen.
  void _read({bool all = false}) {
    if (!appIsSeen) return;
    _ticks++;
    bool due(Duration every) =>
        all || _ticks % (every.inSeconds ~/ _every.inSeconds) == 0;
    final range = _range(
      ref.read(dashboardViewProvider),
      ref.read(metricsSettingsProvider).value?.keepDays,
    );
    ref.invalidate(hostMetricsProvider(HostMetricsRange.live));
    if (range != HostMetricsRange.live && due(range.readEvery)) {
      ref.invalidate(hostMetricsProvider(range));
    }
    if (due(_instancesEvery)) ref.invalidate(instanceMetricsProvider);
  }

  /// The chosen range, or the longest one of the history that is still kept.
  static HostMetricsRange _range(DashboardView view, int? keepDays) =>
      keepDays == null || view.range.days <= keepDays
      ? view.range
      : HostMetricsRange.values.lastWhere((r) => r.days <= keepDays);

  @override
  Widget build(BuildContext context) {
    final hostList = ref.watch(hostsProvider);
    final view = ref.watch(dashboardViewProvider);
    final live = ref.watch(hostMetricsProvider(HostMetricsRange.live));
    final keepDays = ref.watch(metricsSettingsProvider).value?.keepDays;
    final range = _range(view, keepDays);
    final history = ref.watch(hostMetricsProvider(range));
    // After a failed read the last values are not those of now.
    final now = live.hasError ? null : live.value;
    final edge = pageEdge(context);

    final all = [
      for (final h in hostList.value ?? const <HostSummary>[])
        // One that never connected has nothing to show.
        if (h.status is! HostStatusPending) h,
    ];
    // The chosen one may be gone.
    final chosen = all.where((h) => h.id == view.hostId).firstOrNull;
    final hosts = chosen == null ? all : [chosen];
    final shown = view.allHosts ? hosts : _busiest(hosts);
    final change = ref.read(dashboardViewProvider.notifier).change;

    if (!hostList.hasValue) {
      return Column(
        children: [
          const PageHeader(title: 'Dashboard'),
          Expanded(
            child: Center(
              child: hostList.hasError
                  ? Text(
                      "Couldn't load hosts: ${errorMessage(hostList.error!)}",
                    )
                  : const CircularProgressIndicator(),
            ),
          ),
        ],
      );
    }
    final boxes = [
      for (final measure in Measure.values)
        MeasureBox(
          measure: measure,
          hosts: shown,
          range: range,
          history: history.value,
          live: now,
          table: view.table,
          at: _at,
        ),
      _TopInstances(hostId: chosen?.id),
    ];
    return ListView(
      children: [
        const PageHeader(title: 'Dashboard'),
        Padding(
          padding: EdgeInsets.fromLTRB(edge, 0, edge, edge),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: Space.lg,
            children: [
              _NeedsAttention(live: now),
              _Batteries(hosts: hosts),
              Wrap(
                spacing: Space.sm,
                runSpacing: Space.sm,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  _Ranges(
                    value: range,
                    keepDays: keepDays,
                    onChanged: (range) {
                      _at.value = null;
                      change((v) => v.copyWith(range: range));
                    },
                  ),
                  if (all.length > 1)
                    SizedBox(
                      width: _choiceWidth,
                      child: Choice<String?>(
                        key: const ValueKey('dashboard-host'),
                        value: chosen?.id,
                        items: {
                          null: 'All hosts',
                          for (final h in all) h.id: h.name,
                        },
                        onChanged: (id) =>
                            change((v) => v.copyWith(hostId: () => id)),
                      ),
                    ),
                  OutlinedButton.icon(
                    key: const ValueKey('dashboard-table'),
                    onPressed: () {
                      _at.value = null;
                      change((v) => v.copyWith(table: !v.table));
                    },
                    icon: Icon(
                      view.table ? Icons.show_chart : Icons.table_rows_outlined,
                    ),
                    label: Text(view.table ? 'Graphs' : 'Table'),
                  ),
                ],
              ),
              if (history.error ?? live.error case final error?)
                _LoadError(error),
              LayoutBuilder(
                builder: (context, box) => box.maxWidth < _twoColumns
                    ? Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        spacing: Space.lg,
                        children: boxes,
                      )
                    : Column(
                        spacing: Space.lg,
                        children: [
                          for (var i = 0; i < boxes.length; i += 2)
                            IntrinsicHeight(
                              child: Row(
                                crossAxisAlignment: CrossAxisAlignment.stretch,
                                spacing: Space.lg,
                                children: [
                                  Expanded(child: boxes[i]),
                                  Expanded(child: boxes[i + 1]),
                                ],
                              ),
                            ),
                        ],
                      ),
              ),
              if (hosts.length > DashboardPage.busiest)
                Align(
                  alignment: Alignment.centerLeft,
                  child: OutlinedButton(
                    key: const ValueKey('dashboard-all'),
                    onPressed: () =>
                        change((v) => v.copyWith(allHosts: !v.allHosts)),
                    child: Text(
                      view.allHosts
                          ? 'Show the ${DashboardPage.busiest} busiest hosts'
                          : 'Show all ${hosts.length} hosts',
                    ),
                  ),
                ),
            ],
          ),
        ),
      ],
    );
  }

  static const _choiceWidth = 160.0;

  /// From this width on the boxes stand side by side.
  static const _twoColumns = 560.0;

  /// The busiest of [hosts] in the order they have, so that they don't jump.
  static List<HostSummary> _busiest(List<HostSummary> hosts) {
    if (hosts.length <= DashboardPage.busiest) return hosts;
    double use(HostSummary h) => max(h.cpu?.part ?? -1, h.memory?.part ?? -1);
    final top = ([...hosts]..sort((a, b) => use(b).compareTo(use(a))))
        .take(DashboardPage.busiest)
        .toSet();
    return hosts.where(top.contains).toList();
  }
}

class _LoadError extends StatelessWidget {
  const _LoadError(this.error);

  final Object error;

  @override
  Widget build(BuildContext context) => Text(
    errorCode(error) == 'not_found'
        ? 'This hub is older than the app. Update it to see graphs.'
        : "Couldn't load usage: ${errorMessage(error)}",
    style: TextStyle(color: Theme.of(context).colorScheme.error),
  );
}

class _Ranges extends StatelessWidget {
  const _Ranges({
    required this.value,
    required this.keepDays,
    required this.onChanged,
  });

  final HostMetricsRange value;

  /// Null until it is known.
  final int? keepDays;
  final ValueChanged<HostMetricsRange> onChanged;

  @override
  Widget build(BuildContext context) => SingleChildScrollView(
    // Six don't fit on a small phone with large text.
    scrollDirection: Axis.horizontal,
    child: SegmentedButton<HostMetricsRange>(
      showSelectedIcon: false,
      segments: [
        for (final range in HostMetricsRange.values)
          if (range.days <= (keepDays ?? 7))
            ButtonSegment(value: range, label: Text(range.label)),
      ],
      selected: {value},
      onSelectionChanged: (chosen) => onChanged(chosen.single),
    ),
  );
}

class _NeedsAttention extends ConsumerWidget {
  const _NeedsAttention({required this.live});

  final MetricsHistory? live;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final muted = TextStyle(
      color: Theme.of(context).colorScheme.onSurfaceVariant,
    );
    final hosts = ref.watch(hostsProvider);
    final instances = ref.watch(instancesProvider);
    final updates = ref.watch(updatesProvider);
    final all = attentionFor(
      hosts: hosts.value ?? const [],
      instances: instances.value ?? const [],
      updates: updates.value?.hosts ?? const [],
      live: live,
    );
    final lists = <AsyncValue<Object?>>[hosts, instances, updates];
    final failed = lists.where((l) => l.hasError).firstOrNull?.error;
    // No all-clear for what wasn't read.
    final unknown = failed != null
        ? "Couldn't check everything: ${errorMessage(failed)}"
        : lists.every((l) => l.hasValue)
        ? null
        : 'Checking…';
    if (all.isEmpty && unknown != null) {
      return Section(children: [Text(unknown, style: muted)]);
    }
    if (all.isEmpty) {
      return const Section(
        children: [
          StatusLabel(
            tone: StatusTone.running,
            text: 'Nothing needs attention',
          ),
        ],
      );
    }
    return Section(
      title: 'Needs attention',
      rows: true,
      children: [
        if (failed != null)
          Padding(
            padding: const EdgeInsets.symmetric(
              horizontal: Space.lg,
              vertical: Space.sm,
            ),
            child: Text(unknown!, style: muted),
          ),
        for (final one in all)
          InkWell(
            onTap: () => context.go(one.path),
            child: ConstrainedBox(
              constraints: BoxConstraints(
                minHeight: isDense(context) ? Sizes.rowDense : Sizes.row,
              ),
              child: Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: Space.lg,
                  vertical: Space.xs,
                ),
                child: Row(
                  spacing: Space.sm,
                  children: [
                    SizedBox(
                      width: Sizes.iconSmall,
                      child: Center(
                        child: switch (one.tone) {
                          final tone? => StatusMark(tone),
                          _ => Icon(
                            Icons.arrow_upward,
                            size: Sizes.iconSmall,
                            color: StatusTone.offline.color(context),
                          ),
                        },
                      ),
                    ),
                    Expanded(
                      flex: 2,
                      child: Text(
                        one.name,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: one.mono ? codeStyle : null,
                      ),
                    ),
                    Expanded(
                      flex: 3,
                      child: Text(
                        one.text,
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        style: muted,
                      ),
                    ),
                    const Icon(Icons.chevron_right, size: Sizes.iconSmall),
                  ],
                ),
              ),
            ),
          ),
      ],
    );
  }
}

/// The running instances that use the most now.
class _TopInstances extends ConsumerWidget {
  const _TopInstances({required this.hostId});

  final String? hostId;

  static const _count = 6;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final usage = ref.watch(instanceMetricsProvider);
    final byMemory = ref.watch(dashboardViewProvider.select((v) => v.byMemory));
    final hosts = ref.watch(hostsByIdProvider);
    final running = [
      if (!usage.hasError)
        for (final i in usage.value ?? const <InstanceUsage>[])
          if (hostId == null || i.hostId == hostId) i,
    ];
    double amount(InstanceUsage i) =>
        (byMemory ? i.memoryUsed : i.cpu!).toDouble();
    final top = [
      for (final i in running)
        if (byMemory || i.cpu != null) i,
    ]..sort((a, b) => amount(b).compareTo(amount(a)));
    // Memory has no common limit: the bars compare them with each other.
    final whole = byMemory && top.isNotEmpty ? max(1.0, amount(top.first)) : 1;
    return Section(
      title: 'Top instances',
      action: SegmentedButton<bool>(
        showSelectedIcon: false,
        segments: const [
          ButtonSegment(value: false, label: Text('CPU')),
          ButtonSegment(value: true, label: Text('Memory')),
        ],
        selected: {byMemory},
        onSelectionChanged: (chosen) => ref
            .read(dashboardViewProvider.notifier)
            .change((v) => v.copyWith(byMemory: chosen.single)),
      ),
      children: [
        if (usage.error case final error?)
          _LoadError(error)
        else if (top.isEmpty)
          Text(
            switch (usage) {
              AsyncValue(hasValue: true) when running.isNotEmpty =>
                'Measuring…',
              AsyncValue(hasValue: true) => 'Nothing is running.',
              _ => 'Loading…',
            },
            style: TextStyle(
              color: Theme.of(context).colorScheme.onSurfaceVariant,
            ),
          ),
        for (final i in top.take(_count))
          _TopRow(
            instance: i,
            host: hosts.length > 1 && hostId == null
                ? hosts[i.hostId]?.name
                : null,
            value: byMemory
                ? formatBytes(i.memoryUsed)
                : Measure.cpu.format(i.cpu?.toDouble()),
            part: amount(i) / whole,
          ),
      ],
    );
  }
}

class _TopRow extends StatelessWidget {
  const _TopRow({
    required this.instance,
    required this.host,
    required this.value,
    required this.part,
  });

  final InstanceUsage instance;

  /// Null if it goes without saying.
  final String? host;
  final String value;
  final double part;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final ref = (
      hostId: instance.hostId,
      project: instance.project ?? defaultProject,
      name: instance.name,
    );
    return InkWell(
      key: ValueKey('top-${ref.key}'),
      borderRadius: BorderRadius.circular(Corner.sm),
      onTap: () => context.go(instancePath(ref)),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: Space.xs,
        children: [
          Row(
            spacing: Space.sm,
            children: [
              Expanded(
                child: Row(
                  spacing: Space.sm,
                  children: [
                    Flexible(
                      flex: 2,
                      child: NameWithProject(
                        name: Text(
                          instance.name,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: codeStyle,
                        ),
                        project: instance.project,
                      ),
                    ),
                    if (host case final host?)
                      Flexible(
                        child: Text(
                          host,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: theme.textTheme.bodySmall?.copyWith(
                            color: theme.colorScheme.onSurfaceVariant,
                          ),
                        ),
                      ),
                  ],
                ),
              ),
              Text(value),
            ],
          ),
          ExcludeSemantics(
            child: LinearProgressIndicator(
              value: part.clamp(0, 1).toDouble(),
              minHeight: Sizes.bar,
            ),
          ),
        ],
      ),
    );
  }
}

class _Batteries extends StatelessWidget {
  const _Batteries({required this.hosts});

  final List<HostSummary> hosts;

  @override
  Widget build(BuildContext context) {
    final rows = [
      for (final host in hosts)
        if (host.battery case final battery?) (host, battery),
    ];
    if (rows.isEmpty) return const SizedBox.shrink();
    return Section(
      title: 'Battery',
      children: [
        for (final (host, battery) in rows) _BatteryRow(host, battery),
      ],
    );
  }
}

class _BatteryRow extends StatelessWidget {
  const _BatteryRow(this.host, this.battery);

  final HostSummary host;
  final BatteryInfo battery;

  @override
  Widget build(BuildContext context) {
    final color = battery.isDischarging && battery.percent <= 10
        ? StatusTone.error.color(context)
        : battery.isDischarging && battery.percent <= 20
        ? StatusTone.offline.color(context)
        : battery.isCharging
        ? StatusTone.running.color(context)
        : Theme.of(context).colorScheme.primary;
    final icon = battery.isCharging
        ? Icons.battery_charging_full
        : battery.percent <= 20
        ? Icons.battery_alert
        : battery.percent >= 90
        ? Icons.battery_full
        : Icons.battery_std;
    return InkWell(
      onTap: () => context.go('/hosts/${host.id}'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: Space.xs,
        children: [
          Row(
            spacing: Space.xs,
            children: [
              Icon(icon, color: color),
              Expanded(
                child: Text(
                  host.name,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
              Text(battery.text),
            ],
          ),
          LinearProgressIndicator(
            value: battery.percent / 100,
            minHeight: Sizes.bar,
            color: color,
            semanticsLabel: 'Battery of ${host.name}',
          ),
        ],
      ),
    );
  }
}
