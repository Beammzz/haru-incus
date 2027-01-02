import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart' show InstanceDetail;
import '../../../../core/format.dart';
import '../../../../core/section.dart';
import '../../../../core/seen.dart';
import '../../../../core/theme.dart';
import '../../../../core/tokens.dart';
import '../../../../core/usage_bar.dart';
import '../../../projects/widgets/limits_card.dart';
import '../../../projects/widgets/project_card.dart';
import '../../../shell_layout/widgets/shell_layout.dart' show isWide;
import '../../data/instance_view.dart';
import '../../providers/instance_detail_provider.dart';
import 'detail_placeholder.dart';
import 'image_card.dart';
import 'network_card.dart';
import 'previous_card.dart';
import 'swap.dart';
import 'volumes_card.dart';

/// Usage and facts. While it is on screen and the instance runs, it reads the
/// usage again every [pollEvery]: Incus has no events for that. So it does
/// after a failed read.
class OverviewTab extends ConsumerStatefulWidget {
  const OverviewTab({
    super.key,
    required this.instance,
    required this.state,
    required this.online,
  });

  final InstanceRef instance;
  final DetailState state;

  /// Whether the host is.
  final bool online;

  static const pollEvery = Duration(seconds: 5);

  @override
  ConsumerState<OverviewTab> createState() => _OverviewTabState();
}

class _OverviewTabState extends ConsumerState<OverviewTab> {
  late final Timer _poll = Timer.periodic(
    OverviewTab.pollEvery,
    (_) => _tick(),
  );

  @override
  void initState() {
    super.initState();
    _poll; // start it
  }

  @override
  void dispose() {
    _poll.cancel();
    super.dispose();
  }

  void _tick() {
    if (!appIsSeen) return;
    final detail = widget.state.detail;
    // After a failed read: try again.
    if (widget.online &&
        (detail == null ||
            detail.running != null ||
            widget.state.error != null)) {
      ref.read(instanceDetailProvider(widget.instance).notifier).refresh();
    }
  }

  @override
  Widget build(BuildContext context) {
    final detail = widget.state.detail;
    if (detail == null) {
      return DetailPlaceholder(
        what: 'Details',
        online: widget.online,
        error: widget.state.error,
        onRetry: ref
            .read(instanceDetailProvider(widget.instance).notifier)
            .refresh,
      );
    }
    final usage = Section(title: 'Usage', children: _usage(detail));
    final image = detail.ociImage == null
        ? null
        : ImageCard(
            instance: widget.instance,
            detail: detail,
            online: widget.online,
            current: widget.state.error == null,
          );
    final summary = detail.summary;
    final swap = watchSwap(
      ref,
      summary,
      online: widget.online,
      current: widget.state.error == null,
    );
    final previous = PreviousCard.isNeeded(summary, swap)
        ? PreviousCard(instance: summary, state: swap)
        : null;
    final network = NetworkCard(detail);
    final volumes = volumeDevices(detail).isEmpty
        ? null
        : VolumesCard(
            instance: widget.instance,
            detail: detail,
            online: widget.online,
          );
    // An older hub doesn't say.
    final project = detail.summary.project == null
        ? null
        : ProjectCard(summary: detail.summary, online: widget.online);
    final isVersion =
        detail.summary.previousOf != null || detail.summary.newFor != null;
    // A kept version gets those of its container when it is brought back.
    final limits = project == null || isVersion
        ? null
        : LimitsCard(detail: detail, online: widget.online);
    final facts = Section(title: 'Details', children: _facts(detail));
    Widget column(List<Widget> children) => Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Space.lg,
      children: children,
    );
    return SingleChildScrollView(
      padding: EdgeInsets.all(pageEdge(context)),
      child: isWide(context)
          ? Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: Space.lg,
              children: [
                Expanded(flex: 3, child: column([usage, ?image, ?previous])),
                Expanded(
                  flex: 2,
                  child: column([network, ?volumes, ?limits, ?project, facts]),
                ),
              ],
            )
          : column([
              usage,
              ?image,
              ?previous,
              network,
              ?volumes,
              ?limits,
              ?project,
              facts,
            ]),
    );
  }

  List<Widget> _usage(InstanceDetail detail) {
    final running = detail.running;
    final cpu = widget.state.cpuPercent;
    return [
      if (running != null) ...[
        UsageRow(
          label: 'CPU',
          value: cpu == null ? 'measuring…' : '${cpu.round()}%',
          part: cpu == null ? 0 : cpu / 100,
        ),
        _bytes('Memory', running.memoryUsed, running.memoryTotal),
      ],
      for (final disk in detail.disks)
        _bytes('Disk ${disk.name}', disk.used, disk.total),
      if (running != null) ...[
        if (running.processes != null)
          Fact('Processes', '${running.processes}'),
        if (running.startedAt != null)
          Fact(
            'Uptime',
            formatDuration(
              DateTime.now().difference(
                DateTime.fromMillisecondsSinceEpoch(running.startedAt! * 1000),
              ),
            ),
          ),
      ],
      if (running == null && detail.disks.isEmpty)
        const Text('Nothing to show while it is stopped.'),
    ];
  }

  List<Widget> _facts(InstanceDetail detail) => [
    if (detail.ephemeral) const Fact('Ephemeral', 'deleted when it stops'),
    if (detail.description.isNotEmpty) Fact('Description', detail.description),
    Fact('Image', detail.summary.image ?? '—', mono: true),
    Fact('Architecture', detail.architecture),
    Fact(
      'Profiles',
      detail.profiles.isEmpty ? '—' : detail.profiles.join(', '),
    ),
    if (detail.createdAt != null)
      Fact('Created', formatDate(detail.createdAt!)),
  ];
}

UsageRow _bytes(String label, int used, int? total) => UsageRow(
  label: label,
  value: total == null
      ? formatBytes(used)
      : '${formatBytes(used)} of ${formatBytes(total)}',
  part: total == null || total == 0 ? null : used / total,
);
