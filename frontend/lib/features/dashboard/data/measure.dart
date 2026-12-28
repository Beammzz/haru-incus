import 'dart:math';

import '../../../api/incus_ui_api.dart';
import '../../../core/format.dart';

extension MetricsRangeView on HostMetricsRange {
  String get label => switch (this) {
    HostMetricsRange.live => 'Live',
    HostMetricsRange.field1h => '1 h',
    HostMetricsRange.field24h => '24 h',
    HostMetricsRange.field7d => '7 d',
    HostMetricsRange.field30d => '30 d',
    HostMetricsRange.field90d => '90 d',
  };

  /// The days of history it needs.
  int get days => switch (this) {
    HostMetricsRange.field7d => 7,
    HostMetricsRange.field30d => 30,
    HostMetricsRange.field90d => 90,
    _ => 1,
  };

  /// Whether a point stands for so long that its highest value matters.
  bool get hasPeaks => switch (this) {
    HostMetricsRange.live || HostMetricsRange.field1h => false,
    _ => true,
  };

  /// How often there is something new to read.
  Duration get readEvery => this == HostMetricsRange.live
      ? const Duration(seconds: 15)
      : hasPeaks
      ? const Duration(minutes: 5)
      : const Duration(minutes: 1);

  /// The time of a point, as short as it can be told.
  String time(int unixSeconds) {
    final t = DateTime.fromMillisecondsSinceEpoch(unixSeconds * 1000);
    String two(int n) => n.toString().padLeft(2, '0');
    final clock = '${two(t.hour)}:${two(t.minute)}';
    return switch (this) {
      HostMetricsRange.live => '$clock:${two(t.second)}',
      HostMetricsRange.field1h || HostMetricsRange.field24h => clock,
      HostMetricsRange.field7d => '${_weekdays[t.weekday - 1]} $clock',
      HostMetricsRange.field30d => '${t.day} ${_months[t.month - 1]} $clock',
      HostMetricsRange.field90d => '${t.day} ${_months[t.month - 1]}',
    };
  }
}

const _weekdays = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];
const _months = [
  'Jan',
  'Feb',
  'Mar',
  'Apr',
  'May',
  'Jun',
  'Jul',
  'Aug',
  'Sep',
  'Oct',
  'Nov',
  'Dec',
];

/// What the Dashboard has a box of graphs for.
enum Measure {
  cpu('CPU'),
  memory('Memory'),
  network('Network, in and out'),
  battery('Battery');

  const Measure(this.label);

  final String label;

  /// The averages: parts of all (0 to 1), or bytes a second.
  List<double?> line(HostHistory h) => switch (this) {
    cpu => _doubles(h.cpu),
    memory => _doubles(h.memory),
    battery => _doubles(h.battery),
    network => [
      for (final (i, rx) in h.netRx.indexed)
        if ((rx, h.netTx[i]) case (final rx?, final tx?))
          (rx + tx).toDouble()
        else
          null,
    ],
  };

  List<double?> peaks(HostHistory h) => switch (this) {
    cpu => _doubles(h.cpuMax),
    memory => _doubles(h.memoryMax),
    battery => _doubles(h.batteryMax),
    network => _doubles(h.netMax),
  };

  static List<double?> _doubles(List<num?> values) => [
    for (final value in values) value?.toDouble(),
  ];

  String format(double? value) => switch (value) {
    null => 'No data',
    _ when this == network => '${formatBytes(value.round())}/s',
    _ => '${(value * 100).round()}%',
  };

  /// The top of the scale for graphs whose highest value is [highest].
  double scale(double highest) => this == network ? _nice(highest) : 1;

  /// A round number above [bytes], and enough that a quiet network looks quiet.
  static double _nice(double bytes) {
    var unit = 1024.0;
    while (bytes > 1000 * unit) {
      unit *= 1024;
    }
    for (final n in const [100, 200, 500, 1024]) {
      if (unit == 1024 && bytes <= n * unit) return n * unit;
    }
    for (final n in const [1, 2, 5, 10, 20, 50, 100, 200, 500, 1000]) {
      if (bytes <= n * unit) return n * unit;
    }
    return bytes;
  }
}

/// One host's values of a [Measure] over a range.
class Graph {
  Graph(this.line, this.peaks)
    : average = _average(line),
      highest = [...line, ...peaks].nonNulls.fold(null, _higher);

  Graph.of(HostHistory host, Measure measure)
    : this(measure.line(host), measure.peaks(host));

  final List<double?> line;
  final List<double?> peaks;
  final double? average;
  final double? highest;

  bool get isEmpty => highest == null;

  static double? _average(List<double?> values) {
    final known = values.nonNulls.toList();
    return known.isEmpty ? null : known.reduce((a, b) => a + b) / known.length;
  }

  static double? _higher(double? a, double b) => a == null ? b : max(a, b);
}

extension HistoryView on MetricsHistory {
  HostHistory? of(String hostId) =>
      hosts.where((h) => h.hostId == hostId).firstOrNull;
}
