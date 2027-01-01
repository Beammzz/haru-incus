import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const web = '/api/v1/hosts/h-a/instances/web1';
const snaps = '$web/snapshots';
const odd = '$snaps/before%20upgrade%2012%3A30';

Map<String, Object?> snapshot(String name, {int? size, int? expiresAt}) => {
  'name': name,
  'created_at': fiveMinutesAgo(),
  'expires_at': expiresAt,
  'stateful': false,
  'size': size,
};

FakeHub snapshotHub([List<Map<String, Object?>>? list]) => signedInHub()
  ..reply(
    'GET',
    web,
    FakeReply(200, instanceDetail(instance('h-a', 'alpha', 'web1'))),
  )
  ..reply(
    'GET',
    snaps,
    FakeReply(
      200,
      list ??
          [
            snapshot('snap0', size: 96608256),
            snapshot('before upgrade 12:30', expiresAt: 1797742800),
          ],
    ),
  )
  ..reply('POST', snaps, const FakeReply(202, {'job_id': 'j'}))
  ..reply('POST', '$odd/restore', const FakeReply(202, {'job_id': 'j'}))
  ..reply('DELETE', '$snaps/snap0', const FakeReply(202, {'job_id': 'j'}));

Finder key(String value) => find.byKey(ValueKey(value));

Map<String, Object?> job(String state, [String? message]) => {
  'type': 'job.updated',
  'job': {
    'id': 'j',
    'kind': 'x',
    'host_id': 'h-a',
    'state': state,
    'message': ?message,
  },
};

bool enabled(WidgetTester tester, String value) =>
    tester.widget<ButtonStyleButton>(key(value)).onPressed != null;

Future<FakeEvents> openSnapshots(
  WidgetTester tester,
  FakeHub hub, {
  Size size = wide,
}) async {
  final events = FakeEvents();
  await pumpApp(tester, hub: hub, events: events, size: size);
  await tester.tap(key('open:h-a/web1'));
  await tester.pumpAndSettle();
  await tester.tap(find.widgetWithText(Tab, 'Snapshots'));
  await tester.pumpAndSettle();
  return events;
}

String typed(WidgetTester tester) =>
    tester.widget<TextField>(find.byType(TextField)).controller!.text;

/// Tap something that starts a job: a spinner turns, so don't settle.
Future<void> start(WidgetTester tester, Finder target) async {
  await tester.tap(target);
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 500));
}

void main() {
  for (final (label, size) in [('wide', wide), ('narrow', narrow)]) {
    testWidgets('lists_snapshots ($label)', (tester) async {
      await openSnapshots(tester, snapshotHub(), size: size);
      expect(find.text('snap0'), findsOneWidget);
      if (size == wide) {
        expect(find.text('5 min ago'), findsNWidgets(2));
        expect(find.text('92.1 MiB'), findsOneWidget);
      } else {
        expect(find.text('5 min ago · 92.1 MiB'), findsOneWidget);
      }
      expect(find.text('before upgrade 12:30'), findsOneWidget);
      expect(
        find.textContaining(size == wide ? '2026-12-' : 'expires 2026-12-'),
        findsOneWidget,
      );
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('no snapshots says so', (tester) async {
    await openSnapshots(tester, snapshotHub([]));
    expect(find.text('No snapshots yet.'), findsOneWidget);
  });

  testWidgets('create_with_and_without_a_name', (tester) async {
    final hub = snapshotHub();
    final events = await openSnapshots(tester, hub);
    for (final name in ['pre-upgrade', '']) {
      await tester.enterText(find.byType(TextField), name);
      await start(tester, key('create-snapshot'));
      events.emit(job('success'));
      await deliver(tester);
      await tester.pumpAndSettle();
      expect(typed(tester), isEmpty);
    }
    expect(hub.sent('POST', snaps).map((r) => r.json), [
      {'name': 'pre-upgrade'},
      <String, Object?>{},
    ]);
    // Read again after each, even without an event.
    expect(hub.sent('GET', snaps), hasLength(3));
  });

  testWidgets('bad_name_is_refused_on_the_page', (tester) async {
    final hub = snapshotHub();
    await openSnapshots(tester, hub);
    for (final name in ['a b', 'a/b', '..', 'a' * 64]) {
      await tester.enterText(find.byType(TextField), name);
      await tester.tap(key('create-snapshot'));
      await tester.pumpAndSettle();
      expect(find.textContaining('Use 1 to 63'), findsOneWidget, reason: name);
    }
    expect(hub.sent('POST', snaps), isEmpty);
  });

  testWidgets('a_failed_create_keeps_the_name', (tester) async {
    final events = await openSnapshots(tester, snapshotHub());
    await tester.enterText(find.byType(TextField), 'nightly');
    await start(tester, key('create-snapshot'));
    events.emit(job('failure', 'no space'));
    await deliver(tester);
    await tester.pumpAndSettle();
    expect(typed(tester), 'nightly');
  });

  testWidgets('restore_asks_then_sends', (tester) async {
    final hub = snapshotHub();
    final events = await openSnapshots(tester, hub);
    await tester.tap(key('restore:before upgrade 12:30'));
    await tester.pumpAndSettle();
    expect(
      find.textContaining('Everything changed on its root disk since then'),
      findsOneWidget,
    );
    expect(find.textContaining('will be restarted'), findsOneWidget);
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    expect(hub.sent('POST', '$odd/restore'), isEmpty);

    // restore_of_an_odd_name_encodes_the_path
    await tester.tap(key('restore:before upgrade 12:30'));
    await tester.pumpAndSettle();
    await start(tester, key('confirm'));
    expect(hub.sent('POST', '$odd/restore'), hasLength(1));
    events.emit(job('success'));
    await deliver(tester);
  });

  testWidgets('delete_asks_then_sends', (tester) async {
    final hub = snapshotHub();
    final events = await openSnapshots(tester, hub);
    await tester.tap(key('delete-snapshot:snap0'));
    await tester.pumpAndSettle();
    expect(
      find.text("Delete snapshot snap0? It can't be undone."),
      findsOneWidget,
    );
    await start(tester, key('confirm'));
    expect(hub.sent('DELETE', '$snaps/snap0'), hasLength(1));
    events.emit(job('success'));
    await deliver(tester);
  });

  testWidgets('changed_event_reads_the_list_again', (tester) async {
    final hub = snapshotHub();
    final events = await openSnapshots(tester, hub);
    hub.reply('GET', snaps, FakeReply(200, [snapshot('from-cli')]));
    events.emit({'type': 'instance.changed', 'host_id': 'h-a', 'name': 'web1'});
    await deliver(tester);
    await tester.pumpAndSettle();
    expect(find.text('from-cli'), findsOneWidget);
    expect(find.text('snap0'), findsNothing);
  });

  testWidgets('buttons_are_disabled_while_busy', (tester) async {
    final events = await openSnapshots(tester, snapshotHub());
    await start(tester, key('create-snapshot'));
    for (final b in [
      'create-snapshot',
      'restore:snap0',
      'delete-snapshot:snap0',
    ]) {
      expect(enabled(tester, b), isFalse, reason: b);
    }
    events.emit(job('success'));
    await deliver(tester);
    await tester.pumpAndSettle();
    expect(enabled(tester, 'restore:snap0'), isTrue);
  });

  testWidgets('buttons are disabled while the host is offline', (tester) async {
    final events = await openSnapshots(tester, snapshotHub());
    events.emit({
      'type': 'host.status',
      'host_id': 'h-a',
      'status': {'state': 'offline', 'last_seen': fiveMinutesAgo()},
    });
    await deliver(tester);
    expect(find.text('snap0'), findsOneWidget);
    expect(enabled(tester, 'create-snapshot'), isFalse);
    expect(enabled(tester, 'restore:snap0'), isFalse);
  });

  testWidgets('failed_restore_shows_the_message', (tester) async {
    final events = await openSnapshots(tester, snapshotHub());
    await tester.tap(key('restore:before upgrade 12:30'));
    await tester.pumpAndSettle();
    await start(tester, key('confirm'));
    events.emit(job('failure', 'newer snapshots exist'));
    await deliver(tester);
    await tester.pump(const Duration(milliseconds: 500));
    expect(
      find.text('Restore snapshot web1: newer snapshots exist'),
      findsOneWidget,
    );
  });

  testWidgets('a failed reload says so and can be retried', (tester) async {
    final hub = snapshotHub();
    final events = await openSnapshots(tester, hub);
    hub.reply('GET', snaps, FakeReply.error(504, 'timeout', 'too slow'));
    events.emit({'type': 'instance.changed', 'host_id': 'h-a', 'name': 'web1'});
    await deliver(tester);
    await deliver(tester);
    expect(find.text('snap0'), findsOneWidget);
    expect(find.text('Out of date: too slow'), findsOneWidget);
    hub.reply('GET', snaps, FakeReply(200, [snapshot('new')]));
    await tester.tap(find.text('Try again'));
    await tester.pumpAndSettle();
    expect(find.text('new'), findsOneWidget);
    expect(find.textContaining('Out of date'), findsNothing);
  });

  testWidgets('edit_snapshot_renames_and_clears_expiry', (tester) async {
    final hub = snapshotHub()
      ..reply('POST', '$odd/rename', const FakeReply(202, {'job_id': 'j'}))
      ..reply(
        'PATCH',
        '$snaps/after-upgrade',
        const FakeReply(202, {'job_id': 'j'}),
      );
    final events = await openSnapshots(tester, hub);
    await tester.tap(key('edit-snapshot:before upgrade 12:30'));
    await tester.pumpAndSettle();
    await tester.enterText(key('edit-snapshot-name'), 'after-upgrade');
    await tester.tap(key('edit-snapshot-clear-expiry'));
    await tester.pumpAndSettle();
    await start(tester, key('save-snapshot-edit'));
    events.emit(job('success'));
    await deliver(tester);
    // Second job (update expiry) starts right after rename finishes.
    await tester.pump(const Duration(milliseconds: 500));
    events.emit(job('success'));
    await deliver(tester);
    await tester.pumpAndSettle();
    expect(hub.sent('POST', '$odd/rename').single.json, {
      'name': 'after-upgrade',
    });
    expect(hub.sent('PATCH', '$snaps/after-upgrade').single.json, {
      'expires_at': null,
    });
  });

  testWidgets('bulk_select_and_delete_snapshots', (tester) async {
    final hub = snapshotHub()
      ..reply('POST', '$snaps:delete', const FakeReply(202, {'job_id': 'j'}));
    final events = await openSnapshots(tester, hub);
    await tester.tap(key('select-all-snapshots'));
    await tester.pumpAndSettle();
    expect(find.text('2 selected'), findsOneWidget);
    await tester.tap(key('bulk-delete-snapshots'));
    await tester.pumpAndSettle();
    await start(tester, key('confirm'));
    events.emit(job('success'));
    await deliver(tester);
    await tester.pumpAndSettle();
    expect(hub.sent('POST', '$snaps:delete').single.json, {
      'names': ['snap0', 'before upgrade 12:30'],
    });
  });

  testWidgets('create_instance_from_snapshot_sends_snapshot_copy', (
    tester,
  ) async {
    final hub = snapshotHub()
      ..reply(
        'GET',
        '$web/editable',
        const FakeReply(200, {
          'version': 'v1',
          'kind': 'container',
          'running': false,
          'description': '',
          'ephemeral': false,
          'profiles': ['default'],
          'config': <Object>[],
          'devices': <Object>[],
          'inherited': <Object>[],
          'gpus': <Object>[],
        }),
      )
      ..reply(
        'GET',
        '/api/v1/hosts/h-a/networks',
        const FakeReply(200, <Object>[]),
      )
      ..reply(
        'GET',
        '/api/v1/hosts/h-a/projects',
        const FakeReply(200, <Object>[]),
      )
      ..reply(
        'GET',
        '/api/v1/hosts/h-a/options',
        const FakeReply(200, {
          'pools': ['default'],
          'volumes': <Object>[],
          'vms': false,
          'profiles': ['default'],
          'networks': ['incusbr0'],
        }),
      )
      ..reply('POST', '$web/copy', const FakeReply(202, {'job_id': 'j'}));
    final events = await openSnapshots(tester, hub);
    await tester.tap(key('copy-snapshot:snap0'));
    await tester.pumpAndSettle();
    expect(find.text('New instance from web1/snap0'), findsOneWidget);
    expect(key('copy-snapshots'), findsNothing);
    await tester.enterText(key('copy-to'), 'web-from-snap');
    await tester.pumpAndSettle();
    await start(tester, find.widgetWithText(FilledButton, 'Create'));
    events.emit(job('success'));
    await deliver(tester);
    await tester.pumpAndSettle();
    expect(hub.sent('POST', '$web/copy').single.json, {
      'to': 'web-from-snap',
      'snapshot': 'snap0',
      'snapshots': false,
      'keep': <Object>[],
    });
  });

  testWidgets('shows_and_edits_snapshot_schedule', (tester) async {
    final detail = instanceDetail(instance('h-a', 'alpha', 'web1'))
      ..['config'] = [
        {'key': 'snapshots.schedule', 'value': '@daily'},
        {'key': 'snapshots.expiry', 'value': '7d'},
      ];
    final hub = snapshotHub()
      ..reply('GET', web, FakeReply(200, detail))
      ..reply(
        'GET',
        '$web/editable',
        const FakeReply(200, {
          'version': 'v1',
          'kind': 'container',
          'running': false,
          'description': '',
          'ephemeral': false,
          'profiles': ['default'],
          'config': [
            {'key': 'snapshots.schedule', 'value': '@daily'},
            {'key': 'snapshots.expiry', 'value': '7d'},
          ],
          'devices': <Object>[],
          'inherited': <Object>[],
          'gpus': <Object>[],
        }),
      )
      ..reply('PATCH', '$web/settings', const FakeReply(202, {'job_id': 'j'}));
    final events = await openSnapshots(tester, hub);
    expect(find.text('Schedule: @daily · Expiry: 7d'), findsOneWidget);
    await tester.tap(key('edit-snapshot-schedule'));
    await tester.pumpAndSettle();
    await tester.tap(key('schedule-preset:@weekly'));
    await tester.pumpAndSettle();
    await start(tester, find.widgetWithText(FilledButton, 'Save'));
    events.emit(job('success'));
    await deliver(tester);
    await tester.pumpAndSettle();
    expect(hub.sent('PATCH', '$web/settings').single.json, {
      'version': 'v1',
      'set': {'snapshots.schedule': '@weekly'},
    });
  });
}
