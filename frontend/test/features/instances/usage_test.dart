import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/api/incus_ui_api.dart' show RunState;
import 'package:incusui/core/format.dart';
import 'package:incusui/features/instances/data/usage.dart';

RunState sample(int atMs, int cpuNs, {int? allocated, int startedAt = 1}) =>
    RunState(
      startedAt: startedAt,
      processes: null,
      cpuNs: cpuNs,
      cpuAllocated: allocated,
      memoryUsed: 0,
      memoryTotal: null,
      sampledAtMs: atMs,
    );

void main() {
  test('cpu_percent_uses_allocated_time', () {
    double? load(int? allocated) => cpuPercent(
      sample(1000, 0, allocated: allocated),
      sample(6000, 2500000000, allocated: allocated),
    );
    expect(load(1000000000), 50);
    expect(load(2000000000), 25);
    expect(load(null), 50, reason: 'unknown counts as one CPU');
    expect(load(100000000), 100, reason: 'never over 100');
  });

  test('cpu_percent_is_null_after_a_restart_or_clock_step', () {
    final before = sample(5000, 1000);
    expect(cpuPercent(before, sample(10000, 10)), isNull);
    expect(cpuPercent(before, sample(4000, 2000)), isNull);
    expect(cpuPercent(before, sample(5000, 2000)), isNull);
    expect(
      cpuPercent(before, sample(10000, 2000, startedAt: 9)),
      isNull,
      reason: 'restarted, and already past the old count',
    );
  });

  test('format_bytes', () {
    expect(formatBytes(0), '0 B');
    expect(formatBytes(512), '512 B');
    expect(formatBytes(1024), '1.0 KiB');
    expect(formatBytes(1610612736), '1.5 GiB');
    expect(formatBytes(1048575), '1.0 MiB', reason: 'never "1024.0 KiB"');
  });

  test('format_duration', () {
    expect(formatDuration(const Duration(seconds: 20)), 'under a minute');
    expect(formatDuration(const Duration(minutes: 5)), '5 min');
    expect(formatDuration(const Duration(hours: 3, minutes: 5)), '3 h 5 min');
    expect(formatDuration(const Duration(days: 2, hours: 4)), '2 d 4 h');
  });
}
