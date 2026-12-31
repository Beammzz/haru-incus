import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/features/instances/providers/pins_provider.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_device.dart';
import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _db1 = '/api/v1/hosts/h-a/instances/db1';
const _me = '/api/v1/auth/me';
const _reauth = '/api/v1/auth/reauth';
const _accepted = FakeReply(202, {'job_id': 'j1'});

FakeHub _hub() => signedInHub()
  ..reply('GET', '/api/v1/tasks', const FakeReply(200, {'tasks': <Object>[]}))
  ..reply(
    'GET',
    _db1,
    FakeReply(
      200,
      instanceDetail(
        instance('h-a', 'alpha', 'db1', status: 'Stopped', kind: 'vm'),
      ),
    ),
  )
  ..reply('POST', '$_db1/rename', _accepted)
  ..reply(
    'GET',
    '/api/v1/hosts/h-a/instances/web1',
    FakeReply(200, instanceDetail(instance('h-a', 'alpha', 'web1'))),
  );

Future<FakeEvents> _open(
  WidgetTester tester,
  FakeHub hub,
  String path, {
  Size size = wide,
  FakeDevice? device,
}) async {
  final events = FakeEvents();
  await pumpApp(tester, hub: hub, events: events, size: size, device: device);
  GoRouter.of(tester.element(find.byType(Scaffold).first)).go(path);
  await tester.pumpAndSettle();
  return events;
}

Finder _key(String key) => find.byKey(ValueKey(key));

/// A running job never settles.
Future<void> _press(WidgetTester tester, String key) async {
  await tester.ensureVisible(_key(key));
  await tester.pump();
  await tester.tap(_key(key));
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 300));
}

Future<void> _menu(WidgetTester tester, String instance) async {
  await _press(tester, 'more:h-a/$instance');
  await tester.pumpAndSettle();
}

bool _enabled(WidgetTester tester, String key) =>
    tester.widget<PopupMenuItem<VoidCallback>>(_key(key)).enabled;

Future<void> _jobEnds(
  WidgetTester tester,
  FakeEvents events,
  String kind, [
  String state = 'success',
]) async {
  events.emit({
    'type': 'job.updated',
    'job': {'id': 'j1', 'kind': kind, 'host_id': 'h-a', 'state': state},
  });
  await deliver(tester);
  await tester.pump(const Duration(milliseconds: 300));
}

void main() {
  testWidgets('rename_is_off_while_it_runs_with_the_reason', (tester) async {
    await _open(tester, _hub(), '/hosts/h-a/instances/web1');
    await _menu(tester, 'web1');
    expect(_enabled(tester, 'rename:h-a/web1'), isFalse);
    expect(find.text('Stop it first'), findsWidgets);
  });

  testWidgets('move_to_pool_needs_two_pools_and_a_stopped_one', (tester) async {
    await _open(tester, _hub(), '/hosts/h-a/instances/db1');
    await _menu(tester, 'db1');
    expect(_key('pool:h-a/db1'), findsNothing);
  });

  testWidgets('move_to_pool_is_off_while_it_runs_and_sends_the_pool', (
    tester,
  ) async {
    final hub = _hub()
      ..reply(
        'GET',
        '/api/v1/hosts/h-a/options',
        const FakeReply(200, {
          'pools': ['default', 'fast'],
          'volumes': <Object>[],
          'vms': true,
          'profiles': ['default'],
          'networks': <Object>[],
        }),
      )
      ..reply('POST', '$_db1/pool', _accepted);
    final events = await _open(tester, hub, '/hosts/h-a/instances/web1');
    await _menu(tester, 'web1');
    expect(_enabled(tester, 'pool:h-a/web1'), isFalse);
    await tester.tapAt(Offset.zero);
    await tester.pumpAndSettle();
    GoRouter.of(tester.element(find.byType(Scaffold).first))
        .go('/hosts/h-a/instances/db1');
    await tester.pumpAndSettle();
    await _menu(tester, 'db1');
    await _press(tester, 'pool:h-a/db1');
    await tester.pumpAndSettle();
    await tester.tap(_key('move-pool'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('fast').last);
    await tester.pumpAndSettle();
    await _press(tester, 'confirm');
    expect(hub.sent('POST', '$_db1/pool').single.json, {'pool': 'fast'});
    await _jobEnds(tester, events, 'instance.pool');
    await tester.pumpAndSettle();
  });

  testWidgets('copy_lists_what_is_shared_and_sends_the_ticked_ones', (
    tester,
  ) async {
    final hub = _hub()
      ..reply(
        'GET',
        '$_db1/editable',
        FakeReply(
          200,
          editable(
            devices: {
              'data': {
                'type': 'disk',
                'pool': 'default',
                'source': 'vol',
                'path': '/data',
              },
              'www': {'type': 'disk', 'source': '/srv', 'path': '/www'},
              'web': {'type': 'proxy', 'listen': 'tcp:0.0.0.0:80'},
              'lan': {'type': 'nic', 'network': 'uplink'},
              'eth0': {'type': 'nic', 'network': 'incusbr0'},
            },
          ),
        ),
      )
      ..reply(
        'GET',
        '/api/v1/hosts/h-a/networks',
        FakeReply(200, [hostNetwork('uplink', kind: 'physical')]),
      )
      ..reply(
        'POST',
        '$_db1/copy',
        FakeReply.error(400, 'bad_request', 'snapshots have web'),
      );
    await _open(tester, hub, '/hosts/h-a/instances/db1', size: narrow);
    await _menu(tester, 'db1');
    await _press(tester, 'copy:h-a/db1');
    await tester.pumpAndSettle();
    for (final name in ['data', 'www', 'web', 'lan']) {
      final box = tester.widget<CheckboxListTile>(_key('keep:$name'));
      expect(box.value, isFalse, reason: name);
    }
    expect(_key('keep:eth0'), findsNothing);
    expect(
      find.textContaining('What its profiles give comes along'),
      findsOneWidget,
    );
    await tester.enterText(_key('copy-to'), 'db2');
    await tester.pump();
    await _press(tester, 'keep:www');
    await _press(tester, 'confirm');
    await tester.pumpAndSettle();
    expect(hub.sent('POST', '$_db1/copy').single.json, {
      'to': 'db2',
      'snapshots': false,
      'keep': ['www'],
    });
    expect(find.text('snapshots have web'), findsOneWidget);
  });

  testWidgets('export_asks_for_a_code_first', (tester) async {
    final hub = _hub()..reply('POST', _reauth, const FakeReply(204));
    final device = FakeDevice()..streams = true;
    await _open(tester, hub, '/hosts/h-a/instances/db1', device: device);
    await _menu(tester, 'db1');
    await _press(tester, 'export:h-a/db1');
    await tester.pumpAndSettle();
    expect(
      find.textContaining("Attached volumes aren't in it"),
      findsOneWidget,
    );
    final gate = Completer<void>();
    device.gate = gate.future;
    await _press(tester, 'export-snapshots');
    // The dialog below keeps spinning: nothing settles.
    await _press(tester, 'confirm');
    expect(device.saves, isEmpty);
    await tester.enterText(_key('code'), '123456');
    await _press(tester, 'confirm-code');
    await tester.pump(const Duration(milliseconds: 300));
    expect(
      device.saves.single,
      startsWith('$_db1/export?snapshots=true as db1-'),
    );
    // Bytes so far, while it runs.
    expect(find.text('5 B of 10 B'), findsOneWidget);
    gate.complete();
    await tester.pumpAndSettle();
  });

  testWidgets('import_sends_the_file_and_leaving_asks', (tester) async {
    final gate = Completer<void>();
    final device = FakeDevice()
      ..picks = [FakeFile('web.tar.gz', 3 << 20)]
      ..gate = gate.future;
    final hub = _hub()
      ..reply(
        'GET',
        _me,
        const FakeReply(200, {
          'user': {'id': 1, 'username': 'owner'},
          'fresh': true,
        }),
      );
    final events = await _open(tester, hub, '/instances', device: device);
    await _press(tester, 'import');
    await tester.pumpAndSettle();
    expect(find.textContaining('used shared with'), findsOneWidget);
    await _press(tester, 'import-file');
    await tester.enterText(_key('import-name'), 'web2');
    await tester.pumpAndSettle();
    expect(find.textContaining('from outside your network'), findsOneWidget);
    await _press(tester, 'confirm');
    expect(
      device.sends.single,
      contains('/instance-imports/web2?pool=default'),
    );
    await _press(tester, 'cancel-transfer');
    expect(find.text('Stop the upload?'), findsOneWidget);
    await tester.tap(find.text('Keep uploading'));
    await tester.pump();
    gate.complete();
    await tester.pump(const Duration(milliseconds: 300));
    await _jobEnds(tester, events, 'instance.import');
    await tester.pumpAndSettle();
    expect(find.text('Imported web2.'), findsOneWidget);
  });

  testWidgets('a_pin_follows_a_rename', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub, '/hosts/h-a/instances/db1');
    final container = ProviderScope.containerOf(
      tester.element(find.byType(Scaffold).first),
    );
    const db1 = (hostId: 'h-a', project: 'default', name: 'db1');
    final sub = container.listen(pinsProvider, (_, _) {});
    await container.read(pinsProvider.notifier).toggle(db1);

    await _menu(tester, 'db1');
    await _press(tester, 'rename:h-a/db1');
    await tester.enterText(_key('rename-to'), 'db2');
    await tester.pump();
    await _press(tester, 'confirm');
    expect(hub.sent('POST', '$_db1/rename').single.json, {'to': 'db2'});

    // The host says that the old name is gone before the job ends.
    events.emit({'type': 'instance.removed', 'host_id': 'h-a', 'name': 'db1'});
    await deliver(tester);
    await _jobEnds(tester, events, 'instance.rename');
    await tester.pump(const Duration(seconds: 1));
    expect(sub.read().single.name, 'db2');
  });

  testWidgets('migrate_to_host_sends_request', (tester) async {
    final hub = _hub()
      ..reply(
        'GET',
        '/api/v1/hosts',
        FakeReply(200, [host('h-a', 'alpha'), host('h-b', 'beta')]),
      )
      ..reply(
        'GET',
        '/api/v1/hosts/h-b/projects',
        const FakeReply(200, [
          {'name': 'default', 'description': '', 'used_by': <Object>[]},
        ]),
      )
      ..reply(
        'GET',
        '/api/v1/hosts/h-b/options',
        const FakeReply(200, {
          'pools': ['tank'],
          'volumes': <Object>[],
          'vms': false,
          'profiles': ['default'],
          'networks': ['incusbr0'],
        }),
      )
      ..reply(
        'GET',
        '/api/v1/hosts/h-b/instances/db1',
        FakeReply(
          200,
          instanceDetail(
            instance('h-b', 'beta', 'db1', status: 'Stopped', kind: 'vm'),
          ),
        ),
      )
      ..reply('POST', '$_db1/migrate', _accepted);
    final events = await _open(tester, hub, '/hosts/h-a/instances/db1');
    await _menu(tester, 'db1');
    await _press(tester, 'migrate:h-a/db1');
    await tester.pumpAndSettle();
    expect(find.text('Migrate db1'), findsOneWidget);
    await _press(tester, 'migrate-snapshots');
    await _press(tester, 'migrate-delete-source');
    await _press(tester, 'confirm');
    expect(hub.sent('POST', '$_db1/migrate').single.json, {
      'target_host': 'h-b',
      'pool': 'tank',
      'snapshots': true,
      'delete_source': true,
    });
    await _jobEnds(tester, events, 'instance.migrate');
    await tester.pumpAndSettle();
    expect(find.text('Moved db1 to beta.'), findsOneWidget);
    final router = GoRouter.of(tester.element(find.byType(Scaffold).first));
    expect(
      router.routeInformationProvider.value.uri.path,
      '/hosts/h-b/instances/db1',
    );
  });
}
