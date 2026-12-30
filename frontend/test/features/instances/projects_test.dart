import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/core/device_store.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/fake_shells.dart';
import '../../support/harness.dart';

final _default = instance('h-a', 'alpha', 'web1', project: 'default');
final _media = instance('h-a', 'alpha', 'web1', project: 'media');
const _path = '/api/v1/hosts/h-a/instances/web1';

/// A `web1` in `default` and one in `media`.
FakeHub twoWebs() => signedInHub()
  ..reply('GET', '/api/v1/instances', FakeReply(200, [_default, _media]))
  ..on(
    'GET',
    _path,
    (r) => FakeReply(
      200,
      instanceDetail(r.query['project'] == 'media' ? _media : _default),
    ),
  )
  ..reply('GET', '$_path/snapshots', const FakeReply(200, []))
  ..reply(
    'GET',
    '$_path/log',
    const FakeReply(200, {'text': 'hi', 'truncated': false}),
  )
  ..reply(
    'GET',
    '$_path/files',
    const FakeReply(200, {'entries': [], 'truncated': false}),
  );

GoRouter routerOf(WidgetTester tester) =>
    GoRouter.of(tester.element(find.byType(Scaffold).first));

Future<void> go(WidgetTester tester, String to) async {
  routerOf(tester).go(to);
  await tester.pumpAndSettle();
}

String at(WidgetTester tester) =>
    routerOf(tester).routerDelegate.currentConfiguration.uri.toString();

Future<void> tap(WidgetTester tester, String key) async {
  await tester.tap(find.byKey(ValueKey(key)));
  await tester.pumpAndSettle();
}

Future<void> done(WidgetTester tester, FakeEvents events, String job) async {
  events.emit({
    'type': 'job.updated',
    'job': {'id': job, 'kind': 'x', 'host_id': 'h-a', 'state': 'success'},
  });
  await deliver(tester);
}

void main() {
  testWidgets('both_are_listed_and_the_label_tells_them_apart', (tester) async {
    final events = FakeEvents();
    await pumpApp(tester, hub: twoWebs(), events: events);
    expect(find.text('web1'), findsNWidgets(2));
    expect(inRow(tester, 'open:h-a/media/web1', 'media'), findsOneWidget);
    expect(inRow(tester, 'open:h-a/web1', 'media'), findsNothing);

    // The other goes, this one stays.
    events.emit({
      'type': 'instance.removed',
      'host_id': 'h-a',
      'project': 'media',
      'name': 'web1',
    });
    await deliver(tester);
    expect(find.byKey(const ValueKey('open:h-a/web1')), findsOneWidget);
    expect(find.byKey(const ValueKey('open:h-a/media/web1')), findsNothing);
    // An event of an older hub is about `default`.
    events.emit({'type': 'instance.removed', 'host_id': 'h-a', 'name': 'web1'});
    await deliver(tester);
    expect(find.byKey(const ValueKey('open:h-a/web1')), findsNothing);
  });

  testWidgets('the_filter_is_there_with_a_second_project', (tester) async {
    await pumpApp(tester, hub: twoWebs());
    await tap(tester, 'filter-project');
    await tester.tap(find.text('media').last);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('open:h-a/media/web1')), findsOneWidget);
    expect(find.byKey(const ValueKey('open:h-a/web1')), findsNothing);
  });

  testWidgets('without_a_second_project_nothing_shows', (tester) async {
    await pumpApp(tester, hub: signedInHub());
    expect(find.byKey(const ValueKey('filter-project')), findsNothing);
    expect(find.text('default'), findsNothing);
  });

  testWidgets('actions_name_the_project', (tester) async {
    final hub = twoWebs()
      ..reply('POST', '$_path/actions', const FakeReply(202, {'job_id': 'j'}));
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await tester.tap(find.byKey(const ValueKey('restart:h-a/media/web1')));
    await deliver(tester);
    final sent = hub.sent('POST', '$_path/actions').single;
    expect(sent.query, {'project': 'media'});
    // The other one isn't busy.
    expect(find.byKey(const ValueKey('busy:h-a/media/web1')), findsOneWidget);
    expect(find.byKey(const ValueKey('busy:h-a/web1')), findsNothing);
    await done(tester, events, 'j');
  });

  testWidgets('every_read_of_its_page_names_the_project', (tester) async {
    final hub = twoWebs();
    final shells = FakeShells();
    await pumpApp(tester, hub: hub, shells: shells);
    await tap(tester, 'open:h-a/media/web1');
    expect(at(tester), '/hosts/h-a/instances/web1?project=media');
    // Under its name, and on its Project card.
    expect(find.text('media'), findsNWidgets(2));
    for (final tab in ['snapshots', 'log', 'files', 'terminal']) {
      await go(tester, '/hosts/h-a/instances/web1?project=media&tab=$tab');
    }
    for (final path in ['', '/snapshots', '/log', '/files']) {
      final sent = hub.sent('GET', '$_path$path');
      expect(sent, isNotEmpty, reason: path);
      for (final request in sent) {
        expect(request.query['project'], 'media', reason: path);
      }
    }
    expect(shells.last.uri.queryParameters['project'], 'media');

    // The one in `default` is asked for as before.
    hub.requests.clear();
    await go(tester, '/hosts/h-a/instances/web1');
    expect(hub.sent('GET', _path).last.query, isEmpty);
    expect(find.text('media'), findsNothing);
  });

  testWidgets('a_pin_is_of_one_project', (tester) async {
    const pins = 'pins:$webOrigin';
    final choices = MemoryDeviceStore({
      // As an older app kept it.
      pins: '[{"host":"h-a","name":"web1"}]',
    });
    final events = FakeEvents();
    await pumpApp(tester, hub: twoWebs(), events: events, choices: choices);
    expect(find.byKey(const ValueKey('pin-h-a/web1')), findsOneWidget);
    expect(find.byKey(const ValueKey('pin-h-a/media/web1')), findsNothing);

    await tap(tester, 'open:h-a/media/web1');
    await tap(tester, 'more:h-a/media/web1');
    await tap(tester, 'pin:h-a/media/web1');
    expect(find.byKey(const ValueKey('pin-h-a/media/web1')), findsOneWidget);
    expect(
      choices.values[pins],
      '[{"host":"h-a","name":"web1"},'
      '{"host":"h-a","project":"media","name":"web1"}]',
    );

    // Only the open one is marked.
    bool marked(String key) =>
        (tester.widget(find.byKey(ValueKey(key))) as dynamic).selected as bool;
    expect(marked('pin-h-a/media/web1'), isTrue);
    expect(marked('pin-h-a/web1'), isFalse);
  });

  testWidgets('create_makes_it_in_the_picked_project', (tester) async {
    final hub = twoWebs()
      ..reply(
        'POST',
        '/api/v1/hosts/h-a/instances',
        const FakeReply(202, {'job_id': 'c1'}),
      );
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await go(tester, '/create');
    await tap(tester, 'project');
    await tester.tap(find.text('media').last);
    await tester.pumpAndSettle();
    expect(
      [
        for (final r in hub.sent('GET', '/api/v1/hosts/h-a/options'))
          r.query['project'],
      ],
      [null, 'media'],
    );
    await tester.enterText(find.byKey(const ValueKey('name')), 'app');
    await tap(tester, 'step-source');
    await tester.enterText(find.byKey(const ValueKey('image')), 'nginx');
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('submit')));
    await deliver(tester);
    final sent = hub.sent('POST', '/api/v1/hosts/h-a/instances').single;
    expect(sent.query, {'project': 'media'});
    await done(tester, events, 'c1');
    await tester.pumpAndSettle();
    expect(at(tester), '/hosts/h-a/instances/app?project=media');
  });

  testWidgets('create_starts_at_default_on_another_host', (tester) async {
    final hub = twoWebs()
      ..reply(
        'GET',
        '/api/v1/hosts',
        FakeReply(200, [host('h-a', 'alpha'), host('h-c', 'gamma')]),
      )
      ..reply(
        'GET',
        '/api/v1/instances',
        FakeReply(200, [
          _default,
          _media,
          instance('h-c', 'gamma', 'x', project: 'media'),
        ]),
      )
      ..reply(
        'GET',
        '/api/v1/hosts/h-c/options',
        const FakeReply(200, {'pools': <Object>[], 'volumes': <Object>[]}),
      );
    await pumpApp(tester, hub: hub);
    await go(tester, '/create');
    Future<void> pick(String key, String item) async {
      await tap(tester, key);
      await tester.tap(find.text(item).last);
      await tester.pumpAndSettle();
    }

    await pick('host', 'alpha');
    await pick('project', 'media');
    await pick('host', 'gamma');
    final project = find.byKey(const ValueKey('project'));
    expect(
      find
          .descendant(of: project, matching: find.text('default'))
          .hitTestable(),
      findsOneWidget,
    );
    expect(hub.sent('GET', '/api/v1/hosts/h-c/options').single.query, isEmpty);
  });

  testWidgets('create_asks_for_no_project_without_a_second_one', (
    tester,
  ) async {
    await pumpApp(tester, hub: signedInHub());
    await go(tester, '/create');
    expect(find.byKey(const ValueKey('project')), findsNothing);
  });

  testWidgets('a_task_and_the_dashboard_lead_to_the_right_one', (tester) async {
    final hub = twoWebs()
      ..reply(
        'GET',
        '/api/v1/hosts',
        FakeReply(200, [host('h-a', 'alpha', info: hostInfo(cpu: .2))]),
      )
      ..reply(
        'GET',
        '/api/v1/tasks',
        const FakeReply(200, {
          'tasks': [
            {
              'id': 't1',
              'kind': 'instance.action',
              'action': 'start',
              'host_id': 'h-a',
              'host_name': 'alpha',
              'project': 'media',
              'target': 'web1',
              'state': 'success',
              'started_at': 1797742800,
              'finished_at': 1797742801,
            },
          ],
        }),
      )
      ..reply(
        'GET',
        '/api/v1/metrics/instances',
        const FakeReply(200, [
          {
            'host_id': 'h-a',
            'project': 'media',
            'name': 'web1',
            'cpu': 0.2,
            'memory_used': 1048576,
            'memory_total': null,
          },
        ]),
      );
    await pumpApp(
      tester,
      hub: hub,
      choices: MemoryDeviceStore({'open:tasks': 'yes', 'open:hosts': 'no'}),
    );
    await go(tester, '/dashboard');
    await tester.ensureVisible(
      find.byKey(const ValueKey('top-h-a/media/web1')),
    );
    await tap(tester, 'top-h-a/media/web1');
    expect(at(tester), '/hosts/h-a/instances/web1?project=media');
    await go(tester, '/instances');
    await tap(tester, 'task:t1');
    expect(at(tester), '/hosts/h-a/instances/web1?project=media');
  });
}
