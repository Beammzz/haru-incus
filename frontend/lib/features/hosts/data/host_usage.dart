import '../../../api/incus_ui_api.dart' show HostSummary;
import '../../../core/format.dart';
import 'host_view.dart';

/// How much of a host's memory or disk is used.
class Amount {
  const Amount(this.label, this.used, this.total);

  final String label;

  /// Bytes; [total] is more than 0.
  final int used;
  final int total;

  /// 0 to 1.
  double get part => (used / total).clamp(0, 1).toDouble();

  String get percent => '${(part * 100).round()}%';

  /// "41.2 GiB of 62.7 GiB"
  String get text => '${formatBytes(used)} of ${formatBytes(total)}';
}

extension HostUsage on HostSummary {
  /// Processes that ran or wanted to, on average over the last minute.
  double? get load => _number('load1')?.toDouble();

  /// Seconds since it started.
  int? get uptime => _number('uptime_s')?.toInt();

  num? _number(String key) =>
      switch (isOnline ? hostInfo?.additionalProperties[key] : null) {
        final num value => value,
        _ => null,
      };

  /// Null while it is offline: the last ones say nothing about now.
  Amount? get memory => _amount('Memory', 'mem');
  Amount? get disk => _amount('Disk', 'disk');

  Amount? _amount(String label, String key) {
    if (!isOnline) return null;
    final info = hostInfo?.additionalProperties;
    return switch ((info?['${key}_used'], info?['${key}_total'])) {
      (final num used, final num total) when total > 0 => Amount(
        label,
        used.toInt(),
        total.toInt(),
      ),
      _ => null,
    };
  }
}
