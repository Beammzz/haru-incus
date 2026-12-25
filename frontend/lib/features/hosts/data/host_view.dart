import '../../../api/incus_ui_api.dart';
import '../../../core/status_label.dart';

/// The page of one host, on [tab] if given.
String hostPath(String hostId, {String? tab}) => Uri(
  pathSegments: ['', 'hosts', hostId],
  queryParameters: tab == null ? null : {'tab': tab},
).toString();

/// Reading a [HostSummary] for display.
extension HostView on HostSummary {
  bool get isOnline => status is HostStatusOnline;

  /// Unix seconds of the last contact, if known.
  int? get lastContact => switch (status) {
    HostStatusOffline(:final lastSeen) => lastSeen,
    _ => lastSeen,
  };

  String get statusText => switch (status) {
    HostStatusOnline() => 'Online',
    HostStatusOffline() => 'Offline',
    HostStatusPending() => 'Pending',
    HostStatusError() => 'Error',
  };

  StatusTone get statusTone => switch (status) {
    HostStatusOnline() => StatusTone.running,
    HostStatusOffline() => StatusTone.offline,
    HostStatusPending() => StatusTone.stopped,
    HostStatusError() => StatusTone.error,
  };

  /// The reason for an `error` status.
  String? get statusMessage => switch (status) {
    HostStatusError(:final message) => message,
    _ => null,
  };

  /// This host with a new status from a `host.status` event.
  /// Its numbers go when it does: the next connection sends new ones.
  HostSummary withStatus(HostStatus next) =>
      _copy(next, next is HostStatusOnline ? hostInfo : null);

  /// This host with the numbers of a `host.stats` event.
  HostSummary withInfo(Map<String, Object?> info) =>
      _copy(status, HostDetailHostInfo(additionalProperties: info));

  HostSummary _copy(HostStatus next, HostDetailHostInfo? info) => HostSummary(
    agentVersion: agentVersion,
    arch: arch,
    hostInfo: info,
    id: id,
    incusVersion: incusVersion,
    isHubHost: isHubHost,
    lastSeen: switch (next) {
      HostStatusOffline(:final lastSeen) => lastSeen,
      _ => lastSeen,
    },
    name: name,
    os: os,
    protocolVersion: protocolVersion,
    status: next,
    updateEnabled: updateEnabled,
  );
}
