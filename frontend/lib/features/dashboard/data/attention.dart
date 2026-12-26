import '../../../api/incus_ui_api.dart';
import '../../../core/format.dart';
import '../../../core/status_label.dart';
import '../../../core/usage_bar.dart';
import '../../hosts/data/host_usage.dart';
import '../../hosts/data/host_view.dart';
import '../../instances/data/instance_availability.dart';
import '../../instances/data/instance_view.dart';
import '../../updates/data/update_view.dart';
import 'measure.dart';

/// Something to look at, and the page to do it on.
class Attention {
  const Attention({
    required this.name,
    this.mono = true,
    required this.text,
    this.tone,
    required this.path,
  });

  final String name;

  /// Whether [name] is that of a host or an instance.
  final bool mono;
  final String text;

  /// Null for something new to install.
  final StatusTone? tone;
  final String path;
}

/// What is broken first, then what is getting full, then what is new.
List<Attention> attentionFor({
  required List<HostSummary> hosts,
  required List<InstanceSummary> instances,
  required List<HostUpdateSummary> updates,
  MetricsHistory? live,
}) {
  final byId = {for (final h in hosts) h.id: h};
  final updatable = updates.where((u) => u.configured && u.anyUpdate).length;
  Attention host(HostSummary h, String text, StatusTone? tone, {String? tab}) =>
      Attention(
        name: h.name,
        text: text,
        tone: tone,
        path: hostPath(h.id, tab: tab),
      );
  return [
    for (final i in instances)
      if (i.status == 'Error' && !i.stale && availabilityOf(i, byId).online)
        Attention(
          name: i.name,
          text: 'Error on ${i.hostName}',
          tone: StatusTone.error,
          path: instancePath(i.ref),
        ),
    for (final h in hosts)
      if (h.status case HostStatusError(:final message))
        host(h, message, StatusTone.error)
      else if (h.status is HostStatusOffline)
        host(h, switch (h.lastContact) {
          final seen? => 'Offline, last seen ${ago(seen)}',
          _ => 'Offline',
        }, StatusTone.offline),
    for (final u in updates)
      if ((byId[u.hostId], u.lastRun) case (final h?, final run?)
          when u.activeRun == null && run.state == UpdateRunState.failed)
        host(h, run.outcome, StatusTone.error, tab: 'updates'),
    for (final h in hosts) ...[
      if (_busy(live?.of(h.id)) && h.isOnline)
        host(h, 'CPU at 85% or more for 5 minutes', StatusTone.offline),
      for (final amount in [?h.memory, ?h.disk])
        if (isHigh(amount.part))
          host(h, '${amount.label} ${amount.percent}', StatusTone.offline),
    ],
    for (final u in updates)
      if (byId[u.hostId] case final h? when u.online && u.rebootNeeded)
        host(h, 'Reboot needed', null, tab: 'updates'),
    if (updatable > 0)
      Attention(
        name: 'Updates',
        mono: false,
        text: updatable == 1 ? 'For 1 host' : 'For $updatable hosts',
        path: '/updates',
      ),
  ];
}

/// Whether the CPU was high at each point of the last 5 minutes: a peak comes
/// and goes, and would flicker here.
bool _busy(HostHistory? live) =>
    live != null &&
    live.cpu.isNotEmpty &&
    live.cpu.every((part) => part != null && isHigh(part.toDouble()));
