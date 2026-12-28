import '../../../api/incus_ui_api.dart' show HostSummary;
import '../../../core/format.dart';
import 'host_view.dart';

/// How much of a host's CPU, memory or disk is used.
class Amount {
  Amount(this.label, num part, {this.of}) : part = part.clamp(0, 1).toDouble();

  final String label;

  /// 0 to 1.
  final double part;

  /// "41.2 GiB of 62.7 GiB"; null for the CPU.
  final String? of;

  String get percent => '${(part * 100).round()}%';

  String get text => of ?? percent;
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

  /// Those that are known; none while it is offline, as the last ones say
  /// nothing about now.
  List<Amount> get usage => [?cpu, ?memory, ?disk];

  /// Over the last 15 seconds. Older agents don't send it.
  Amount? get cpu => switch (_number('cpu_used')) {
    final part? => Amount('CPU', part),
    _ => null,
  };
  Amount? get memory => _amount('Memory', 'mem');
  Amount? get disk => _amount('Disk', 'disk');

  Amount? _amount(String label, String key) {
    if (!isOnline) return null;
    final info = hostInfo?.additionalProperties;
    return switch ((info?['${key}_used'], info?['${key}_total'])) {
      (final num used, final num total) when total > 0 => Amount(
        label,
        used / total,
        of: '${formatBytes(used.toInt())} of ${formatBytes(total.toInt())}',
      ),
      _ => null,
    };
  }

  /// The host's battery level, when it has one and is online.
  BatteryInfo? get battery {
    final percent = _number('battery_percent');
    if (percent == null) return null;
    final status = switch (hostInfo?.additionalProperties['battery_status']) {
      final String text when text.isNotEmpty => text,
      _ => null,
    };
    return BatteryInfo(percent.round().clamp(0, 100), status: status);
  }
}

/// Charge level of a host's battery (from `/sys/class/power_supply`).
class BatteryInfo {
  const BatteryInfo(this.percent, {this.status});

  /// 0 to 100.
  final int percent;

  /// Kernel status text (for example `Charging`, `Discharging`, `Full`).
  final String? status;

  bool get isCharging => status?.toLowerCase() == 'charging';
  bool get isDischarging => status?.toLowerCase() == 'discharging';

  String get text => status == null ? '$percent%' : '$percent% · $status';
}
