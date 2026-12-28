import 'dart:math';

import 'package:flutter/services.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/section.dart';
import '../../../core/tokens.dart';
import '../../hosts/data/host_usage.dart';
import '../../hosts/data/host_view.dart';
import '../data/measure.dart';
import 'usage_chart.dart';

/// One [Measure] of every shown host: graphs with the same scale, or a table.
class MeasureBox extends StatefulWidget {
  const MeasureBox({
    super.key,
    required this.measure,
    required this.hosts,
    required this.range,
    required this.history,
    required this.live,
    required this.table,
    required this.at,
  });

  final Measure measure;
  final List<HostSummary> hosts;
  final HostMetricsRange range;

  /// Null until it is read.
  final MetricsHistory? history;

  /// The last 5 minutes, for the values of now.
  final MetricsHistory? live;
  final bool table;

  /// The point that is looked at, in every box.
  final ValueNotifier<int?> at;

  @override
  State<MeasureBox> createState() => _MeasureBoxState();
}

class _MeasureBoxState extends State<MeasureBox> {
  bool _focused = false;

  Measure get _measure => widget.measure;

  Graph? _graph(MetricsHistory? history, HostSummary host) =>
      switch (history?.of(host.id)) {
        final one? => Graph.of(one, _measure),
        _ => null,
      };

  /// Whether [host] sends something, but not this.
  bool _tooOld(HostSummary host) {
    final live = widget.live?.of(host.id);
    if (!host.isOnline || live == null) return false;
    // The first push has no rate yet.
    return live.memory.nonNulls.length > 2 && Graph.of(live, _measure).isEmpty;
  }

  String _now(HostSummary host) {
    if (!host.isOnline) return host.statusText;
    if (_measure == Measure.battery && host.battery != null) {
      return host.battery!.text;
    }
    return widget.live == null
        ? '—'
        : _measure.format(_graph(widget.live, host)?.line.nonNulls.lastOrNull);
  }

  KeyEventResult _onKey(FocusNode node, KeyEvent event) {
    final points = widget.history?.hosts.firstOrNull?.cpu.length ?? 0;
    if (event is KeyUpEvent || widget.table || points == 0) {
      return KeyEventResult.ignored;
    }
    final at = widget.at;
    final last = points - 1;
    switch (event.logicalKey) {
      case LogicalKeyboardKey.arrowLeft:
        at.value = max(0, (at.value ?? last + 1) - 1);
      case LogicalKeyboardKey.arrowRight:
        at.value = min(last, (at.value ?? last) + 1);
      case LogicalKeyboardKey.escape when at.value != null:
        at.value = null;
      default:
        return KeyEventResult.ignored;
    }
    return KeyEventResult.handled;
  }

  @override
  Widget build(BuildContext context) {
    final graphs = {
      for (final host in widget.hosts) host: _graph(widget.history, host),
    };
    final peaks = widget.range.hasPeaks;
    final highest = [
      for (final graph in graphs.values)
        if (graph != null)
          ...(peaks ? [...graph.line, ...graph.peaks] : graph.line).nonNulls,
    ].fold(0.0, max);
    final top = _measure.scale(highest);
    final theme = Theme.of(context);
    final box = Section(
      title: _measure.label,
      action: widget.table || widget.hosts.isEmpty
          ? null
          : _Small('0 to ${_measure.format(top)}'),
      children: [
        if (widget.hosts.isEmpty) const _Small('No hosts yet.'),
        if (widget.table)
          _Table(
            rows: [
              for (final MapEntry(key: host, value: graph) in graphs.entries)
                (
                  host.name,
                  _now(host),
                  _measure.format(graph?.average),
                  _measure.format(graph?.highest),
                ),
            ],
          )
        else ...[
          for (final MapEntry(key: host, value: graph) in graphs.entries)
            _HostGraph(
              host: host,
              measure: _measure,
              now: _now(host),
              tooOld: _tooOld(host),
              graph: graph,
              top: top,
              peaks: peaks,
              at: widget.at,
            ),
          if (widget.history case final history? when widget.hosts.isNotEmpty)
            _TimeAxis(range: widget.range, history: history, at: widget.at),
        ],
      ],
    );
    if (widget.table) return box;
    return Focus(
      onKeyEvent: _onKey,
      onFocusChange: (focused) {
        setState(() => _focused = focused);
        if (!focused) widget.at.value = null;
      },
      child: Semantics(
        container: true,
        explicitChildNodes: true,
        hint: 'Left and right arrow keys read past values',
        child: DecoratedBox(
          position: DecorationPosition.foreground,
          decoration: BoxDecoration(
            borderRadius: BorderRadius.circular(Corner.md),
            border: Border.all(
              width: 2,
              color: _focused && _byKeyboard
                  ? theme.colorScheme.primary
                  : Colors.transparent,
            ),
          ),
          child: box,
        ),
      ),
    );
  }

  bool get _byKeyboard =>
      FocusManager.instance.highlightMode == FocusHighlightMode.traditional;
}

class _HostGraph extends StatelessWidget {
  const _HostGraph({
    required this.host,
    required this.measure,
    required this.now,
    required this.tooOld,
    required this.graph,
    required this.top,
    required this.peaks,
    required this.at,
  });

  final HostSummary host;
  final Measure measure;
  final String now;
  final bool tooOld;
  final Graph? graph;
  final double top;
  final bool peaks;
  final ValueNotifier<int?> at;

  /// The value at [i], with the highest one where that is another.
  String _valueAt(Graph graph, int i) {
    if (i >= graph.line.length) return now;
    final value = measure.format(graph.line[i]);
    final peak = measure.format(graph.peaks[i]);
    return peaks && graph.peaks[i] != null && peak != value
        ? '$value, max $peak'
        : value;
  }

  @override
  Widget build(BuildContext context) {
    final graph = this.graph;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          spacing: Space.sm,
          children: [
            Expanded(
              child: Align(
                alignment: Alignment.centerLeft,
                child: InkWell(
                  borderRadius: BorderRadius.circular(Corner.sm),
                  onTap: () => context.go(hostPath(host.id)),
                  child: Text(
                    host.name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: codeStyle,
                  ),
                ),
              ),
            ),
            ValueListenableBuilder(
              valueListenable: at,
              builder: (_, i, _) => Text(
                i == null || graph == null ? now : _valueAt(graph, i),
                style: const TextStyle(
                  fontFeatures: [FontFeature.tabularFigures()],
                ),
              ),
            ),
          ],
        ),
        if (graph == null)
          const SizedBox(height: UsageChart.height)
        else if (graph.isEmpty)
          SizedBox(
            height: UsageChart.height,
            child: Center(
              child: _Small(
                tooOld
                    ? 'Update the agent to see this.'
                    : 'No data in this range.',
              ),
            ),
          )
        else
          UsageChart(
            key: ValueKey('chart-${measure.name}-${host.id}'),
            graph: graph,
            top: top,
            peaks: peaks,
            at: at,
            label:
                '${measure.label} of ${host.name}: '
                'on average ${measure.format(graph.average)}, '
                'at most ${measure.format(graph.highest)}',
          ),
      ],
    );
  }
}

/// When the graphs begin and end, and between them the time that is looked at.
class _TimeAxis extends StatelessWidget {
  const _TimeAxis({
    required this.range,
    required this.history,
    required this.at,
  });

  final HostMetricsRange range;
  final MetricsHistory history;
  final ValueNotifier<int?> at;

  @override
  Widget build(BuildContext context) => Row(
    mainAxisAlignment: MainAxisAlignment.spaceBetween,
    children: [
      _Small(range.time(history.from)),
      ValueListenableBuilder(
        valueListenable: at,
        builder: (_, i, _) => _Small(
          i == null ? '' : range.time(history.from + i * history.step),
          strong: true,
        ),
      ),
      const _Small('Now'),
    ],
  );
}

class _Table extends StatelessWidget {
  const _Table({required this.rows});

  final List<(String host, String now, String average, String highest)> rows;

  @override
  Widget build(BuildContext context) {
    final line = BorderSide(
      color: Theme.of(context).colorScheme.outlineVariant,
    );
    Widget cell(Widget child, {bool first = false}) => Padding(
      padding: EdgeInsets.fromLTRB(first ? 0 : Space.md, Space.sm, 0, Space.sm),
      child: first
          ? child
          : Align(alignment: Alignment.centerRight, child: child),
    );
    return Table(
      columnWidths: const {
        0: FlexColumnWidth(),
        1: IntrinsicColumnWidth(),
        2: IntrinsicColumnWidth(),
        3: IntrinsicColumnWidth(),
      },
      defaultVerticalAlignment: TableCellVerticalAlignment.middle,
      border: TableBorder(horizontalInside: line),
      children: [
        TableRow(
          children: [
            cell(const _Small('Host'), first: true),
            for (final head in ['Now', 'Average', 'Highest'])
              cell(_Small(head)),
          ],
        ),
        for (final (host, now, average, highest) in rows)
          TableRow(
            children: [
              cell(
                Text(
                  host,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: codeStyle,
                ),
                first: true,
              ),
              for (final text in [now, average, highest]) cell(Text(text)),
            ],
          ),
      ],
    );
  }
}

class _Small extends StatelessWidget {
  const _Small(this.text, {this.strong = false});

  final String text;
  final bool strong;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Text(
      text,
      style: theme.textTheme.bodySmall?.copyWith(
        color: strong
            ? theme.colorScheme.onSurface
            : theme.colorScheme.onSurfaceVariant,
      ),
    );
  }
}
