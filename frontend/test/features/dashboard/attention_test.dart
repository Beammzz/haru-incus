import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/api/incus_ui_api.dart';
import 'package:incusui/core/status_label.dart';
import 'package:incusui/features/dashboard/data/attention.dart';

import '../../support/harness.dart';

List<(String, String, String)> _attention({
  List<Map<String, Object?>> hosts = const [],
  List<Map<String, Object?>> instances = const [],
  List<Map<String, Object?>> updates = const [],
  List<Map<String, Object?>>? live,
}) => [
  for (final a in attentionFor(
    hosts: [for (final h in hosts) HostSummary.fromJson(h)],
    instances: [for (final i in instances) InstanceSummary.fromJson(i)],
    updates: [for (final u in updates) HostUpdateSummary.fromJson(u)],
    live: live == null ? null : MetricsHistory.fromJson(metricsHistory(live)),
  ))
    (a.name, a.text, a.path),
];

void main() {
  test('broken things come first, and each leads to its page', () {
    final seen = fiveMinutesAgo();
    final hosts = [
      host('h-a', 'alpha', info: hostInfo(cpu: .9, memory: 91, disk: 84)),
      host('h-b', 'beta', status: {'state': 'offline', 'last_seen': seen}),
      host('h-c', 'gamma', status: {'state': 'error', 'message': 'too old'}),
      host('h-d', 'delta', status: {'state': 'pending'}),
    ];
    final found = attentionFor(
      hosts: [for (final h in hosts) HostSummary.fromJson(h)],
      instances: const [],
      updates: const [],
    );
    expect(found.map((a) => a.tone), [
      StatusTone.offline,
      StatusTone.error,
      StatusTone.offline,
    ]);
    expect(
      _attention(
        hosts: hosts,
        instances: [
          instance('h-a', 'alpha', 'web1', status: 'Error'),
          instance('h-a', 'alpha', 'db1', status: 'Stopped'),
          // Its host is offline, which is said already.
          instance('h-b', 'beta', 'old', status: 'Error', stale: true),
        ],
        updates: [
          hostUpdate(
            'h-a',
            'alpha',
            inputs: [flakeInput('nixpkgs')],
            rebootNeeded: true,
            lastRun: updateRun('r-1', 'h-a', state: 'failed'),
          ),
        ],
      ),
      [
        ('web1', 'Error on alpha', '/hosts/h-a/instances/web1'),
        ('beta', 'Offline, last seen 5 min ago', '/hosts/h-b'),
        ('gamma', 'too old', '/hosts/h-c'),
        (
          'alpha',
          'Update of HaruIncus failed, 5 min ago',
          '/hosts/h-a?tab=updates',
        ),
        ('alpha', 'Memory 91%', '/hosts/h-a'),
        ('alpha', 'Reboot needed', '/hosts/h-a?tab=updates'),
        ('Updates', 'For 1 host', '/updates'),
      ],
    );
  });

  test('an update that runs again no longer counts as failed', () {
    expect(
      _attention(
        hosts: [host('h-a', 'alpha')],
        updates: [
          hostUpdate(
            'h-a',
            'alpha',
            activeRun: updateRun('r-2', 'h-a'),
            lastRun: updateRun('r-1', 'h-a', state: 'failed'),
          ),
        ],
      ),
      isEmpty,
    );
  });

  test('the CPU must be high for 5 minutes', () {
    final hosts = [host('h-a', 'alpha', info: hostInfo(cpu: .99))];
    List<Object> at(List<double?> cpu) => _attention(
      hosts: hosts,
      live: [hostHistory('h-a', cpu.length, cpu: cpu)],
    );
    expect(at(List.filled(20, .85)), hasLength(1));
    expect(at([...List.filled(19, .99), .8]), isEmpty);
    expect(at([null, ...List.filled(19, .99)]), isEmpty);
  });
}
