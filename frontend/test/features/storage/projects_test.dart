import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _host = '/api/v1/hosts/h-a';
const _volumes = '$_host/pools/default/volumes';
const _buckets = '$_host/pools/default/buckets';
const _accepted = FakeReply(202, {'job_id': 'j1'});

Map<String, Object?> _of(
  String project,
  Map<String, Object?> stored, [
  List<(String, String)> users = const [],
]) => {
  ...stored,
  'project': project,
  if (stored.containsKey('instances')) ...{
    'instances': [for (final (_, name) in users) name],
    'users': [
      for (final (project, name) in users) {'project': project, 'name': name},
    ],
  },
};

/// `media` uses what `default` has, `lab` has its own.
FakeHub _hub() => signedInHub()
  ..reply(
    'GET',
    '$_host/projects',
    FakeReply(200, [
      hostProject('default'),
      hostProject('media'),
      hostProject('lab', separate: true),
    ]),
  )
  ..reply(
    'GET',
    '/api/v1/instances',
    FakeReply(200, [
      instance('h-a', 'alpha', 'web', status: 'Stopped'),
      instance('h-a', 'alpha', 'web', project: 'media'),
      instance('h-a', 'alpha', 'box', project: 'lab', status: 'Stopped'),
      instance('h-a', 'alpha', 'desk', project: 'lab', kind: 'vm'),
    ]),
  )
  ..reply(
    'GET',
    '$_host/storage',
    FakeReply(
      200,
      hostStorage(
        pools: [storagePool('default')],
        volumes: [
          _of('default', storedVolume('data'), [('media', 'web')]),
          _of('lab', storedVolume('data')),
          _of('lab', storedVolume('setup', kind: 'iso'), [('lab', 'desk')]),
        ],
        buckets: [
          _of('default', storedBucket('photos')),
          _of('lab', storedBucket('films')),
        ],
      ),
    ),
  )
  ..reply('PATCH', '$_volumes/data', _accepted)
  ..reply('DELETE', '$_volumes/data', _accepted)
  ..reply('PATCH', '$_buckets/films', _accepted)
  ..reply('DELETE', '$_buckets/films', _accepted)
  ..reply('GET', '$_buckets/films/keys', const FakeReply(200, <Object?>[]));

Future<FakeEvents> _open(
  WidgetTester tester,
  FakeHub hub, {
  String path = '/storage',
  Size size = wide,
}) async {
  final events = FakeEvents();
  await pumpApp(tester, hub: hub, events: events, size: size);
  GoRouter.of(tester.element(find.byType(Scaffold).first)).go(path);
  await tester.pumpAndSettle();
  return events;
}

Finder _key(String key) => find.byKey(ValueKey(key));

Future<void> _tap(WidgetTester tester, String key) async {
  await tester.ensureVisible(_key(key));
  await tester.pumpAndSettle();
  await tester.tap(_key(key));
  await tester.pumpAndSettle();
}

Future<void> _confirm(WidgetTester tester) async {
  await tester.tap(_key('confirm'));
  await deliver(tester);
  await deliver(tester);
}

Future<void> _done(WidgetTester tester, FakeEvents events, String kind) async {
  events.emit({
    'type': 'job.updated',
    'job': {'id': 'j1', 'kind': kind, 'host_id': 'h-a', 'state': 'success'},
  });
  await tester.pumpAndSettle();
}

const _data = 'h-a/default/data';

void main() {
  for (final size in [wide, narrow]) {
    testWidgets('one_name_in_two_projects_is_two_rows (${size.width})', (
      tester,
    ) async {
      await _open(tester, _hub(), size: size);
      expect(inRow(tester, 'volume:$_data', 'media/web'), findsOne);
      expect(inRow(tester, 'volume:$_data', 'default'), findsWidgets);
      expect(inRow(tester, 'volume:$_data@lab', 'lab'), findsOne);
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('it_asks_for_every_project', (tester) async {
    final hub = _hub();
    await _open(tester, hub);
    for (final path in ['$_host/storage', '/api/v1/instances']) {
      expect(hub.sent('GET', path).last.query['all_projects'], true);
    }
  });

  testWidgets('no_project_column_with_only_default', (tester) async {
    final hub = _hub()
      ..reply(
        'GET',
        '$_host/storage',
        FakeReply(
          200,
          hostStorage(
            pools: [storagePool('default')],
            volumes: [_of('default', storedVolume('data'))],
          ),
        ),
      );
    await _open(tester, hub);
    expect(find.text('Project'), findsNothing);
  });

  testWidgets('changes_go_to_its_project', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    await _tap(tester, 'more-volume:$_data@lab');
    await _tap(tester, 'rename-volume');
    await tester.enterText(_key('volume-name'), 'new');
    await _confirm(tester);
    await _done(tester, events, 'volume.rename');
    expect(hub.sent('PATCH', '$_volumes/data').single.query['project'], 'lab');

    await _tap(tester, 'more-volume:$_data@lab');
    await _tap(tester, 'resize-volume');
    await tester.enterText(_key('volume-size'), '4');
    await _confirm(tester);
    await _done(tester, events, 'volume.resize');
    expect(hub.sent('PATCH', '$_volumes/data').last.query['project'], 'lab');

    await _tap(tester, 'more-volume:$_data@lab');
    await _tap(tester, 'delete-volume');
    expect(find.textContaining('in the project lab'), findsOne);
    await tester.enterText(find.byType(TextField), 'data');
    await deliver(tester);
    await tester.tap(find.widgetWithText(FilledButton, 'Delete'));
    await deliver(tester);
    expect(hub.sent('DELETE', '$_volumes/data').single.query['project'], 'lab');
    await _done(tester, events, 'volume.delete');
  });

  testWidgets('one_of_default_names_no_project', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    await _tap(tester, 'more-volume:$_data');
    await _tap(tester, 'resize-volume');
    await tester.enterText(_key('volume-size'), '4');
    await _confirm(tester);
    await _done(tester, events, 'volume.resize');
    final sent = hub.sent('PATCH', '$_volumes/data').single;
    expect(sent.query.containsKey('project'), isFalse);
  });

  testWidgets('who_has_it_is_told_apart_by_project', (tester) async {
    await _open(tester, _hub());
    await _tap(tester, 'more-volume:$_data');
    // `web` of `media` runs, that of `default` doesn't.
    expect(find.text('media/web is running'), findsOne);
    expect(find.text('Used by media/web'), findsOne);
  });

  testWidgets('it_goes_only_where_it_can_be_used', (tester) async {
    await _open(tester, _hub());
    await _tap(tester, 'more-volume:$_data');
    await _tap(tester, 'attach-volume');
    await _tap(tester, 'attach-instance');
    // `default` and the projects that share its volumes.
    expect(find.text('web'), findsNWidgets(2));
    expect(find.text('box'), findsNothing);
    await tester.tap(find.text('web').last);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    await _tap(tester, 'more-volume:$_data@lab');
    await _tap(tester, 'attach-volume');
    await _tap(tester, 'attach-instance');
    expect(find.text('box'), findsWidgets);
    expect(find.text('web'), findsNothing);
  });

  testWidgets('an_iso_is_ejected_in_its_project', (tester) async {
    const desk = '$_host/instances/desk';
    final hub = _hub()
      ..reply(
        'GET',
        desk,
        FakeReply(200, {
          ...instanceDetail(
            instance('h-a', 'alpha', 'desk', project: 'lab', kind: 'vm'),
          ),
          'devices': [
            {
              'name': 'vol-0',
              'props': [
                {'key': 'type', 'value': 'disk'},
                {'key': 'pool', 'value': 'default'},
                {'key': 'source', 'value': 'setup'},
              ],
            },
          ],
        }),
      )
      ..reply('DELETE', '$desk/volumes/vol-0', _accepted);
    final events = await _open(tester, hub, path: '/storage?tab=isos');
    await _tap(tester, 'more-volume:h-a/default/setup@lab');
    await _tap(tester, 'eject-volume:lab/desk');
    await tester.tap(find.widgetWithText(FilledButton, 'Eject'));
    await deliver(tester);
    await deliver(tester);
    expect(hub.sent('GET', desk).single.query['project'], 'lab');
    final sent = hub.sent('DELETE', '$desk/volumes/vol-0').single;
    expect(sent.query['project'], 'lab');
    await _done(tester, events, 'volume.detach');
  });

  testWidgets('buckets_too', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub, path: '/storage?tab=buckets');
    const films = 'h-a/default/films@lab';
    expect(inRow(tester, 'bucket:$films', 'lab'), findsOne);
    await _tap(tester, 'more-bucket:$films');
    await _tap(tester, 'keys-bucket');
    final keys = hub.sent('GET', '$_buckets/films/keys').single;
    expect(keys.query['project'], 'lab');
    await tester.tap(find.text('Close'));
    await tester.pumpAndSettle();
    await _tap(tester, 'more-bucket:$films');
    await _tap(tester, 'resize-bucket');
    await tester.enterText(_key('volume-size'), '4');
    await _confirm(tester);
    await _done(tester, events, 'bucket.resize');
    expect(hub.sent('PATCH', '$_buckets/films').single.query['project'], 'lab');
    await _tap(tester, 'more-bucket:$films');
    await _tap(tester, 'delete-bucket');
    await tester.enterText(find.byType(TextField), 'films');
    await deliver(tester);
    await tester.tap(find.widgetWithText(FilledButton, 'Delete'));
    await deliver(tester);
    expect(
      hub.sent('DELETE', '$_buckets/films').single.query['project'],
      'lab',
    );
    await _done(tester, events, 'bucket.delete');
  });
}
