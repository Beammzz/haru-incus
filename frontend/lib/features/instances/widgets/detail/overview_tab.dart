import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart' show InstanceDetail;
import '../../../../core/format.dart';
import '../../../shell_layout/widgets/shell_layout.dart' show isWide;
import '../../data/instance_view.dart';
import '../../providers/instance_detail_provider.dart';
import 'detail_placeholder.dart';
import 'image_card.dart';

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
    final lifecycle = WidgetsBinding.instance.lifecycleState;
    if (lifecycle != null && lifecycle != AppLifecycleState.resumed) return;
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
    final usage = _Section('Usage', _usage(detail));
    final facts = _Section('Details', _facts(detail));
    return SingleChildScrollView(
      padding: const EdgeInsets.fromLTRB(16, 8, 16, 24),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 12,
        children: [
          if (detail.ociImage != null)
            ImageCard(
              instance: widget.instance,
              detail: detail,
              online: widget.online,
              current: widget.state.error == null,
            ),
          if (isWide(context))
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 16,
              children: [
                Expanded(child: usage),
                Expanded(child: facts),
              ],
            )
          else ...[
            usage,
            facts,
          ],
        ],
      ),
    );
  }

  List<Widget> _usage(InstanceDetail detail) {
    final running = detail.running;
    final cpu = widget.state.cpuPercent;
    return [
      if (running != null) ...[
        _Usage(
          label: 'CPU',
          value: cpu == null ? 'measuring…' : '${cpu.round()}%',
          part: cpu == null ? 0 : cpu / 100,
        ),
        _Usage.bytes('Memory', running.memoryUsed, running.memoryTotal),
      ],
      for (final disk in detail.disks)
        _Usage.bytes('Disk ${disk.name}', disk.used, disk.total),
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
    Fact(
      'Addresses',
      detail.addresses.isEmpty
          ? '—'
          : detail.addresses.map((a) => a.address).join('\n'),
    ),
    Fact('Image', detail.summary.image ?? '—'),
    Fact('Architecture', detail.architecture),
    Fact(
      'Profiles',
      detail.profiles.isEmpty ? '—' : detail.profiles.join(', '),
    ),
    if (detail.createdAt != null)
      Fact('Created', formatDate(detail.createdAt!)),
  ];
}

class _Section extends StatelessWidget {
  const _Section(this.title, this.children);

  final String title;
  final List<Widget> children;

  @override
  Widget build(BuildContext context) => Card(
    child: Padding(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 12,
        children: [
          Text(title, style: Theme.of(context).textTheme.titleMedium),
          ...children,
        ],
      ),
    ),
  );
}

/// A label with its value, and a bar when the limit is known.
class _Usage extends StatelessWidget {
  const _Usage({required this.label, required this.value, this.part});

  factory _Usage.bytes(String label, int used, int? total) => _Usage(
    label: label,
    value: total == null
        ? formatBytes(used)
        : '${formatBytes(used)} of ${formatBytes(total)}',
    part: total == null ? null : (used / total).clamp(0, 1).toDouble(),
  );

  final String label;
  final String value;

  /// 0 to 1.
  final double? part;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      Fact(label, value),
      if (part != null) ...[
        const SizedBox(height: 6),
        LinearProgressIndicator(
          value: part,
          minHeight: 6,
          borderRadius: BorderRadius.circular(3),
          semanticsLabel: label,
        ),
      ],
    ],
  );
}

/// A label on the left, its value on the right.
class Fact extends StatelessWidget {
  const Fact(this.label, this.value, {super.key});

  final String label;
  final String value;

  @override
  Widget build(BuildContext context) => Row(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Text(
        label,
        style: TextStyle(color: Theme.of(context).colorScheme.onSurfaceVariant),
      ),
      const SizedBox(width: 16),
      Expanded(child: Text(value, textAlign: TextAlign.end)),
    ],
  );
}
