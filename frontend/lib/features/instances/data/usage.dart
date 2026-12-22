import '../../../api/incus_ui_api.dart' show RunState;

/// The CPU load between two samples, 0 to 100, of what the instance may use.
/// Null when they cannot be compared: a restart, a step of the hub's clock, or
/// no time between them.
double? cpuPercent(RunState before, RunState after) {
  final ms = after.sampledAtMs - before.sampledAtMs;
  final used = after.cpuNs - before.cpuNs;
  if (ms <= 0 || used < 0 || before.startedAt != after.startedAt) return null;
  const oneCpu = 1000000000; // ns of CPU time per second
  final allowed = (ms / 1000) * (after.cpuAllocated ?? oneCpu);
  return (100 * used / allowed).clamp(0, 100).toDouble();
}
