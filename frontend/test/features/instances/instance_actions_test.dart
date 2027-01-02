import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

Map<String, Object?> jobUpdated(String id, String state, [String? message]) => {
  'type': 'job.updated',
  'job': {
    'id': id,
    'kind': 'instance.action',
    'host_id': 'h-a',
    'state': state,
    'message': ?message,
  },
};

void main() {
  const actions = '/api/v1/hosts/h-a/instances/db1/actions';
  const busy = ValueKey('busy:h-a/db1');

  testWidgets('start_button_spins_until_job_done', (tester) async {
    final hub = signedInHub()
      ..reply('POST', actions, const FakeReply(202, {'job_id': 'j1'}));
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    expect(find.byKey(busy), findsNothing);

    await tester.tap(find.byKey(const ValueKey('start:h-a/db1')));
    await deliver(tester);

    final sent = hub.sent('POST', actions).single;
    expect(sent.json, {'action': 'start', 'force': false});
    expect(sent.header('X-Incus-UI'), '1');
    expect(find.byKey(busy), findsOneWidget);
    expect(find.byKey(const ValueKey('start:h-a/db1')), findsNothing);

    // Time alone does not end it, nor does a running update or another job.
    await tester.pump(const Duration(seconds: 5));
    expect(find.byKey(busy), findsOneWidget);
    events.emit(jobUpdated('j1', 'running'));
    await deliver(tester);
    expect(find.byKey(busy), findsOneWidget);
    events.emit(jobUpdated('other', 'success'));
    await deliver(tester);
    expect(find.byKey(busy), findsOneWidget);

    events.emit(jobUpdated('j1', 'success'));
    await deliver(tester);
    expect(find.byKey(busy), findsNothing);
    expect(find.byKey(const ValueKey('start:h-a/db1')), findsOneWidget);
  });

  testWidgets('a failed job shows its message', (tester) async {
    final hub = signedInHub()
      ..reply('POST', actions, const FakeReply(202, {'job_id': 'j2'}));
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);

    await tester.tap(find.byKey(const ValueKey('start:h-a/db1')));
    await deliver(tester);
    events.emit(jobUpdated('j2', 'failure', 'Instance is busy'));
    await deliver(tester);

    expect(find.byKey(busy), findsNothing);
    expect(find.textContaining('Instance is busy'), findsOneWidget);
  });

  testWidgets('a refused action shows the hub error', (tester) async {
    final hub = signedInHub()
      ..reply(
        'POST',
        actions,
        FakeReply.error(409, 'host_offline', 'host alpha is offline'),
      );
    await pumpApp(tester, hub: hub);

    await tester.tap(find.byKey(const ValueKey('start:h-a/db1')));
    await deliver(tester);

    expect(find.byKey(busy), findsNothing);
    expect(find.textContaining('host alpha is offline'), findsOneWidget);
  });

  testWidgets('a job is asked about until the hub answers', (tester) async {
    const job = '/api/v1/jobs/j4';
    final hub = signedInHub()
      ..reply('POST', actions, const FakeReply(202, {'job_id': 'j4'}))
      ..reply('GET', job, FakeReply.error(502, 'bad_gateway', 'no hub'));
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await tester.tap(find.byKey(const ValueKey('start:h-a/db1')));
    await deliver(tester);

    // Its end was missed, and the first answer about it is lost.
    events.emit({'type': 'resync'});
    await deliver(tester);
    await deliver(tester);
    expect(hub.sent('GET', job), hasLength(1));
    expect(find.byKey(busy), findsOneWidget);

    hub.reply('GET', job, FakeReply(200, jobUpdated('j4', 'success')['job']));
    await tester.pump(const Duration(seconds: 1));
    await deliver(tester);
    expect(hub.sent('GET', job), hasLength(2));
    expect(find.byKey(busy), findsNothing);
  });

  testWidgets('a job the hub forgot ends as "result unknown", not success', (
    tester,
  ) async {
    final hub = signedInHub()
      ..reply('POST', actions, const FakeReply(202, {'job_id': 'j3'}))
      ..reply(
        'GET',
        '/api/v1/jobs/j3',
        FakeReply.error(404, 'not_found', 'no such job'),
      );
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);

    await tester.tap(find.byKey(const ValueKey('start:h-a/db1')));
    await deliver(tester);
    expect(find.byKey(busy), findsOneWidget);

    // Events were missed; the hub no longer knows the job.
    events.emit({'type': 'resync'});
    await deliver(tester);
    await deliver(tester);

    expect(hub.sent('GET', '/api/v1/jobs/j3'), hasLength(1));
    expect(find.byKey(busy), findsNothing);
    expect(find.textContaining('result unknown'), findsOneWidget);
  });

  testWidgets('a paused row resumes or stops', (tester) async {
    final hub = signedInHub()
      ..reply(
        'GET',
        '/api/v1/instances',
        FakeReply(200, [instance('h-a', 'alpha', 'db1', status: 'Frozen')]),
      );
    await pumpApp(tester, hub: hub);
    expect(find.byKey(const ValueKey('resume:h-a/db1')), findsOneWidget);
    expect(find.byKey(const ValueKey('stop:h-a/db1')), findsOneWidget);
    expect(find.byKey(const ValueKey('start:h-a/db1')), findsNothing);
    expect(find.byKey(const ValueKey('restart:h-a/db1')), findsNothing);
  });
}
