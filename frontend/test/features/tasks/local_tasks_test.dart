import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/api/incus_ui_api.dart';
import 'package:incusui/features/tasks/data/task_view.dart';
import 'package:incusui/features/tasks/providers/local_tasks_provider.dart';

import '../../support/harness.dart';

void main() {
  test('tracks active and completed local session tasks', () {
    final container = ProviderContainer();
    addTearDown(container.dispose);

    final notifier = container.read(localTasksProvider.notifier);
    final shellId = notifier.start(
      kind: 'session.shell',
      hostId: 'h-a',
      project: 'default',
      target: 'web1',
      message: 'Connected',
    );
    notifier.record(
      kind: 'session.rdp_short',
      hostId: 'h-a',
      project: 'default',
      target: 'win1',
      message: 'Port 3389 (5 min)',
    );
    notifier.record(
      kind: 'session.rdp_long',
      hostId: 'h-a',
      project: 'default',
      target: 'win1',
      message: 'Work laptop (port 3389)',
    );

    var tasks = container.read(localTasksProvider);
    expect(tasks, hasLength(3));
    expect(tasks.map((t) => t.title), ['Long RDP', 'Short RDP', 'Shell']);
    expect(tasks.last.state, TaskState.running);

    notifier.finish(shellId, state: TaskState.success, message: 'Ended');
    tasks = container.read(localTasksProvider);
    expect(tasks.last.state, TaskState.success);
    expect(tasks.last.message, 'Ended');
    expect(tasks.last.finishedAt, isNotNull);
  });

  test(
    'session tasks resolve to their terminal, console, screen, or host routes',
    () {
      final hosts = [HostSummary.fromJson(host('h-a', 'alpha'))];
      final instances = [
        InstanceSummary.fromJson(instance('h-a', 'alpha', 'web1', kind: 'vm')),
      ];
      Task make(String kind, {String? target = 'web1'}) => Task(
        id: kind,
        kind: kind,
        hostId: 'h-a',
        hostName: 'alpha',
        project: 'default',
        target: target,
        state: TaskState.running,
        startedAt: 1,
      );

      expect(
        make('session.shell').path(hosts, instances),
        '/hosts/h-a/instances/web1?tab=terminal',
      );
      expect(
        make('session.console').path(hosts, instances),
        '/hosts/h-a/instances/web1?tab=terminal&view=console',
      );
      expect(
        make('session.screen').path(hosts, instances),
        '/hosts/h-a/instances/web1?tab=terminal&view=screen',
      );
      expect(
        make('session.host_shell', target: null).path(hosts, instances),
        '/hosts/h-a?tab=shell',
      );
      expect(
        make('session.rdp_short').path(hosts, instances),
        '/hosts/h-a/instances/web1',
      );
      expect(
        make('session.rdp_long').path(hosts, instances),
        '/hosts/h-a/instances/web1',
      );
    },
  );
}
