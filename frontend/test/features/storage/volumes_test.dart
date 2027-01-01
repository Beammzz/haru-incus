import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _storage = '/api/v1/hosts/h-a/storage';
const _volumes = '/api/v1/hosts/h-a/volumes';
const _pool = '/api/v1/hosts/h-a/pools/default/volumes';
const _web1 = '/api/v1/hosts/h-a/instances/web1';
const _db1 = '/api/v1/hosts/h-a/instances/db1';

const _accepted = FakeReply(202, {'job_id': 'j1'});

/// A disk device as `GET .../instances/{name}` has it.
Map<String, Object?> _disk(
  String name, {
  String? source,
  String? path,
  String pool = 'default',
  String? profile,
}) => {
  'name': name,
  'profile': ?profile,
  'props': [
    for (final MapEntry(:key, :value) in {
      'type': 'disk',
      'pool': pool,
      'source': ?source,
      'path': ?path,
    }.entries)
      {'key': key, 'value': value},
  ],
};

FakeHub _hub({List<Map<String, Object?>>? volumes}) => signedInHub()
  ..reply(
    'GET',
    _storage,
    FakeReply(
      200,
      hostStorage(
        pools: [storagePool('slow'), storagePool('default')],
        volumes:
            volumes ??
            [
              storedVolume('data', size: 5 * 1024 * 1024 * 1024),
              storedVolume(
                'disk',
                kind: 'block',
                size: 5 * 1024 * 1024 * 1024,
                instances: ['db1'],
              ),
              storedVolume('spare', kind: 'block', size: 1024 * 1024 * 1024),
              storedVolume('used', instances: ['web1'], profiles: ['lan']),
              storedVolume('media', profiles: ['lan']),
            ],
      ),
    ),
  )
  ..reply('POST', _volumes, _accepted)
  ..reply('POST', '$_web1/volumes', _accepted)
  ..reply('POST', '$_db1/volumes', _accepted)
  ..reply('PATCH', '$_pool/data', _accepted)
  ..reply('PATCH', '$_pool/disk', _accepted)
  ..reply('DELETE', '$_pool/data', _accepted)
  ..reply('DELETE', '$_web1/volumes/vol-0', _accepted);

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

Future<void> _tap(WidgetTester tester, Finder finder) async {
  await tester.ensureVisible(finder);
  await tester.pumpAndSettle();
  await tester.tap(finder);
  await tester.pumpAndSettle();
}

/// Open the menu of the volume [name] and pick [action] in it.
Future<void> _pick(WidgetTester tester, String name, String action) async {
  await _tap(tester, _key('more-volume:h-a/default/$name'));
  await _tap(tester, _key('$action-volume'));
}

PopupMenuItem<Object?> _item(WidgetTester tester, String action) =>
    tester.widget(_key('$action-volume'));

Future<void> _type(WidgetTester tester, String key, String text) async {
  await tester.enterText(_key(key), text);
  await tester.pump();
}

String _typed(WidgetTester tester, String key) => tester
    .widget<EditableText>(
      find.descendant(of: _key(key), matching: find.byType(EditableText)),
    )
    .controller
    .text;

/// Press the dialog's button. A running job's bar never settles.
Future<void> _confirm(WidgetTester tester) async {
  await tester.ensureVisible(_key('confirm'));
  await tester.tap(_key('confirm'));
  await deliver(tester);
  await deliver(tester);
}

Future<void> _end(
  WidgetTester tester,
  FakeEvents events,
  String kind, {
  String? failure,
}) async {
  events.emit({
    'type': 'job.updated',
    'job': {
      'id': 'j1',
      'kind': kind,
      'host_id': 'h-a',
      'state': failure == null ? 'success' : 'failure',
      'message': ?failure,
    },
  });
  await tester.pumpAndSettle();
}

Object? _sent(FakeHub hub, String method, String path) =>
    hub.sent(method, path).single.json;

void main() {
  for (final size in [wide, narrow]) {
    testWidgets('create_a_filesystem_volume (${size.width})', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub, size: size);
      await _tap(tester, _key('create-volume'));
      await _type(tester, 'volume-name', 'photos');
      await _confirm(tester);
      // No size is no limit; `default` is the pool picked for them.
      expect(_sent(hub, 'POST', _volumes), {
        'pool': 'default',
        'name': 'photos',
        'kind': 'filesystem',
      });
      final reads = hub.sent('GET', _storage).length;
      await _end(tester, events, 'volume.create');
      expect(find.byType(AlertDialog), findsNothing);
      expect(hub.sent('GET', _storage).length, greaterThan(reads));
    });
  }

  testWidgets('another_host_and_pool', (tester) async {
    final hub = _hub()
      ..reply(
        'GET',
        '/api/v1/hosts',
        FakeReply(200, [...defaultHosts(), host('h-c', 'gamma')]),
      )
      ..reply(
        'GET',
        '/api/v1/hosts/h-c/storage',
        FakeReply(
          200,
          hostStorage(pools: [storagePool('fast'), storagePool('big')]),
        ),
      )
      ..reply('POST', '/api/v1/hosts/h-c/volumes', _accepted);
    await _open(tester, hub, size: narrow);
    await _tap(tester, _key('create-volume'));
    await _tap(tester, _key('volume-host'));
    await _tap(tester, find.text('gamma').last);
    await _type(tester, 'volume-name', 'photos');
    await _tap(tester, _key('volume-unit'));
    await _tap(tester, find.text('MiB').last);
    await _type(tester, 'volume-size', '512');
    await _confirm(tester);
    expect(_sent(hub, 'POST', '/api/v1/hosts/h-c/volumes'), {
      'pool': 'fast',
      'name': 'photos',
      'kind': 'filesystem',
      'size_mib': 512,
    });
  });

  testWidgets('a_block_volume_needs_a_size_and_a_name_a_rule', (tester) async {
    final hub = _hub();
    await _open(tester, hub);
    await _tap(tester, _key('create-volume'));
    await _tap(
      tester,
      find.descendant(
        of: find.byType(AlertDialog),
        matching: find.text('Block'),
      ),
    );
    await _type(tester, 'volume-name', 'photos-');
    await _confirm(tester);
    expect(find.textContaining('a letter or digit at both ends'), findsOne);
    expect(find.text('A block volume needs a size.'), findsOne);
    await _type(tester, 'volume-name', 'photos');
    for (final size in ['0', '1.5', 'x']) {
      await _type(tester, 'volume-size', size);
      expect(find.text('A whole number, at least 1.'), findsOne, reason: size);
    }
    expect(hub.sent('POST', _volumes), isEmpty);
    await _type(tester, 'volume-size', '2');
    await _confirm(tester);
    expect(_sent(hub, 'POST', _volumes), {
      'pool': 'default',
      'name': 'photos',
      'kind': 'block',
      'size_mib': 2048,
    });
  });

  testWidgets('a_failed_job_says_why_and_keeps_what_was_typed', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    await _tap(tester, _key('create-volume'));
    await _type(tester, 'volume-name', 'photos');
    await _type(tester, 'volume-size', '7');
    await _confirm(tester);
    // Not twice while it runs.
    expect(tester.widget<FilledButton>(_key('confirm')).onPressed, isNull);
    await _end(tester, events, 'volume.create', failure: 'no space left');
    expect(find.text('no space left'), findsOne);
    expect(_typed(tester, 'volume-name'), 'photos');
    expect(_typed(tester, 'volume-size'), '7');

    // A refusal of the hub too.
    hub.reply('POST', _volumes, FakeReply.error(409, 'host_offline', 'gone'));
    await _tap(tester, _key('confirm'));
    expect(find.text('gone'), findsOne);
    expect(_typed(tester, 'volume-name'), 'photos');
  });

  testWidgets('a_dialog_closed_while_the_job_runs_still_says_it_failed', (
    tester,
  ) async {
    final events = await _open(tester, _hub());
    await _tap(tester, _key('create-volume'));
    await _type(tester, 'volume-name', 'photos');
    await _confirm(tester);
    await tester.tap(find.text('Close'));
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
    expect(find.byType(AlertDialog), findsNothing);
    await _end(tester, events, 'volume.create', failure: 'no space left');
    expect(find.text('Create volume: no space left'), findsOne);
  });

  testWidgets('create_is_offered_only_where_it_can_work', (tester) async {
    final hub = _hub()..reply('GET', _storage, FakeReply(200, hostStorage()));
    await _open(tester, hub);
    expect(_key('create-volume'), findsNothing);
  });

  testWidgets('create_is_only_on_the_volumes_tab', (tester) async {
    await _open(tester, _hub(), path: '/storage?tab=buckets');
    expect(_key('create-volume'), findsNothing);
    GoRouter.of(tester.element(find.byType(Scaffold).first)).go('/storage');
    await tester.pumpAndSettle();
    expect(_key('create-volume'), findsOne);
  });

  testWidgets('a_first_load_that_fails_with_an_event_pending', (tester) async {
    final reply = Completer<void>();
    var call = 0;
    final hub = _hub();
    hub
      ..on(
        'GET',
        _storage,
        (_) => ++call == 1
            ? FakeReply.error(502, 'incus_error', 'boom')
            : FakeReply(200, hostStorage(volumes: [storedVolume('later')])),
      )
      ..hold('GET', _storage, reply.future);
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    GoRouter.of(tester.element(find.byType(Scaffold).first)).go('/storage');
    await tester.pump();
    events.emit({'type': 'storage.changed', 'host_id': 'h-a'});
    await deliver(tester);
    reply.complete();
    await tester.pumpAndSettle();
    expect(hub.sent('GET', _storage), hasLength(2));
    expect(_key('volume:h-a/default/later'), findsOne);
    expect(find.textContaining("Couldn't load"), findsNothing);
  });

  testWidgets('the_picked_pool_is_shown_and_sent', (tester) async {
    final hub = _hub();
    await _open(tester, hub);
    await _tap(tester, _key('create-volume'));
    await _tap(tester, _key('volume-pool:h-a'));
    await _tap(tester, find.text('slow').last);
    expect(
      find.descendant(of: _key('volume-pool:h-a'), matching: find.text('slow')),
      findsOne,
    );
    await _type(tester, 'volume-name', 'photos');
    await _confirm(tester);
    expect((_sent(hub, 'POST', _volumes)! as Map)['pool'], 'slow');
  });

  testWidgets('the_fields_are_off_while_the_job_runs', (tester) async {
    await _open(tester, _hub());
    await _tap(tester, _key('create-volume'));
    await _type(tester, 'volume-name', 'photos');
    await _confirm(tester);
    for (final key in ['volume-name', 'volume-size']) {
      expect(tester.widget<TextField>(_key(key)).enabled, isFalse, reason: key);
    }
    for (final key in ['volume-host', 'volume-pool:h-a', 'volume-unit']) {
      final dropdown = tester.widget(_key(key));
      expect((dropdown as dynamic).onChanged, isNull, reason: key);
    }
    final kind = tester.widget(
      find.byWidgetPredicate((w) => w is SegmentedButton),
    );
    expect((kind as dynamic).onSelectionChanged, isNull);
  });

  for (final failure in [null, 'no space left']) {
    testWidgets('a_job_that_ends_under_another_route ($failure)', (
      tester,
    ) async {
      final events = await _open(tester, _hub());
      await _tap(tester, _key('create-volume'));
      await _type(tester, 'volume-name', 'photos');
      await _confirm(tester);
      unawaited(
        showDialog<void>(
          context: tester.element(find.byType(AlertDialog)),
          builder: (_) => const Text('on top'),
        ),
      );
      await tester.pump(const Duration(seconds: 1));
      await _end(tester, events, 'volume.create', failure: failure);
      expect(find.text('on top'), findsOne);
      await tester.tapAt(const Offset(1, 1));
      await tester.pumpAndSettle();
      if (failure == null) {
        expect(find.byType(AlertDialog), findsNothing);
        expect(_key('create-volume'), findsOne);
      } else {
        expect(find.text(failure), findsOne);
        expect(
          tester.widget<FilledButton>(_key('confirm')).onPressed,
          isNotNull,
        );
      }
    });
  }

  testWidgets('the_delete_question_names_pool_and_host', (tester) async {
    await _open(tester, _hub());
    await _pick(tester, 'data', 'delete');
    expect(
      find.textContaining('the volume data of the pool default on alpha'),
      findsOne,
    );
  });

  testWidgets('the_delete_question_fits_over_the_keyboard', (tester) async {
    final name = 'n' * 63;
    final hub = _hub(volumes: [storedVolume(name)]);
    await _open(tester, hub, size: narrow);
    await _pick(tester, name, 'delete');
    tester.view.viewInsets = const FakeViewPadding(bottom: 500);
    addTearDown(tester.view.resetViewInsets);
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    await tester.enterText(find.byType(TextField), name);
    await tester.pump();
    await tester.ensureVisible(_key('confirm'));
    await tester.pumpAndSettle();
    expect(tester.getRect(_key('confirm')).bottom, lessThanOrEqualTo(300));
  });

  testWidgets('a_block_volume_only_grows', (tester) async {
    final hub = _hub(
      volumes: [
        storedVolume('disk', kind: 'block', size: 5 * 1024 * 1024 * 1024),
      ],
    );
    await _open(tester, hub);
    await _pick(tester, 'disk', 'resize');
    expect(_typed(tester, 'volume-size'), '5');
    await _type(tester, 'volume-size', '4');
    await _confirm(tester);
    expect(
      find.text('A block volume can only grow. It has 5.0 GiB.'),
      findsOne,
    );
    await _type(tester, 'volume-size', '');
    await _confirm(tester);
    expect(find.text('A block volume needs a size.'), findsOne);
    expect(hub.sent('PATCH', '$_pool/disk'), isEmpty);
    await _type(tester, 'volume-size', '6');
    await _confirm(tester);
    expect(_sent(hub, 'PATCH', '$_pool/disk'), {'size_mib': 6144});
  });

  testWidgets('a_filesystem_limit_can_be_removed', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    await _pick(tester, 'data', 'resize');
    await _type(tester, 'volume-size', '');
    await _confirm(tester);
    expect(_sent(hub, 'PATCH', '$_pool/data'), {'size_mib': 0});
    await _end(tester, events, 'volume.resize');
    expect(find.byType(AlertDialog), findsNothing);
  });

  testWidgets('rename', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    await _pick(tester, 'data', 'rename');
    expect(_typed(tester, 'volume-name'), 'data');
    await _type(tester, 'volume-name', 'a b');
    await _confirm(tester);
    expect(hub.sent('PATCH', '$_pool/data'), isEmpty);
    await _type(tester, 'volume-name', 'photos');
    await _confirm(tester);
    expect(_sent(hub, 'PATCH', '$_pool/data'), {'name': 'photos'});
    await _end(tester, events, 'volume.rename', failure: 'it is in use');
    expect(find.text('it is in use'), findsOne);
    expect(_typed(tester, 'volume-name'), 'photos');
  });

  testWidgets('no_rename_while_a_running_instance_uses_it', (tester) async {
    await _open(tester, _hub());
    await _tap(tester, _key('more-volume:h-a/default/used'));
    expect(_item(tester, 'rename').enabled, isFalse);
    expect(find.text('web1 is running'), findsOne);
    await tester.tapAt(Offset.zero);
    await tester.pumpAndSettle();
    // db1 is stopped.
    await _tap(tester, _key('more-volume:h-a/default/disk'));
    expect(_item(tester, 'rename').enabled, isTrue);
  });

  testWidgets('delete_is_off_while_used_and_says_by_whom', (tester) async {
    await _open(tester, _hub(), size: narrow);
    await _tap(tester, _key('more-volume:h-a/default/used'));
    expect(_item(tester, 'delete').enabled, isFalse);
    expect(find.text('Used by web1, profile lan'), findsOne);
    await tester.tapAt(Offset.zero);
    await tester.pumpAndSettle();
    // A profile counts.
    await _tap(tester, _key('more-volume:h-a/default/media'));
    expect(_item(tester, 'delete').enabled, isFalse);
  });

  testWidgets('delete_asks_for_the_name', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub, size: narrow);
    await _pick(tester, 'data', 'delete');
    expect(tester.widget<FilledButton>(_key('confirm')).onPressed, isNull);
    await tester.enterText(find.byType(TextField), 'data');
    await tester.pump();
    await _tap(tester, _key('confirm'));
    expect(hub.sent('DELETE', '$_pool/data'), hasLength(1));
    await _end(tester, events, 'volume.delete', failure: 'it is used');
    expect(find.text("Couldn't delete data: it is used"), findsOne);
  });

  testWidgets('a_block_volume_goes_only_to_a_vm', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    await _pick(tester, 'spare', 'attach');
    expect(_key('mount-path'), findsNothing);
    await _tap(tester, _key('attach-instance'));
    expect(find.text('web1'), findsNothing);
    await _tap(tester, find.text('db1').last);
    await _confirm(tester);
    expect(_sent(hub, 'POST', '$_db1/volumes'), {
      'pool': 'default',
      'volume': 'spare',
    });
    await _end(tester, events, 'volume.attach');
    expect(find.byType(AlertDialog), findsNothing);
  });

  testWidgets('a_filesystem_goes_to_any_instance_at_a_path', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub, size: narrow);
    await _pick(tester, 'data', 'attach');
    await _confirm(tester);
    expect(find.text('Pick an instance.'), findsOne);
    await _tap(tester, _key('attach-instance'));
    expect(find.text('db1'), findsWidgets);
    // Not one of another host.
    expect(find.text('cache1'), findsNothing);
    await _tap(tester, find.text('web1').last);
    for (final path in ['', '/', 'mnt', '/a/../b']) {
      await _type(tester, 'mount-path', path);
      await _confirm(tester);
      expect(
        find.text("Not an absolute path below '/' without '..'."),
        findsOne,
        reason: path,
      );
    }
    await _type(tester, 'mount-path', '/mnt/data');
    await _confirm(tester);
    expect(_sent(hub, 'POST', '$_web1/volumes'), {
      'path': '/mnt/data',
      'pool': 'default',
      'volume': 'data',
    });
    await _end(tester, events, 'volume.attach', failure: 'update running');
    expect(find.text('update running'), findsOne);
    expect(_typed(tester, 'mount-path'), '/mnt/data');
    expect(find.text('web1'), findsOne);
  });

  testWidgets('attach_is_off_where_nothing_can_take_it', (tester) async {
    final hub = _hub();
    await _open(tester, hub);
    await _tap(tester, _key('more-volume:h-a/default/disk'));
    expect(_item(tester, 'attach').enabled, isFalse);
    expect(find.text('A block volume goes to one VM at a time'), findsOne);
  });

  testWidgets('no_vm_no_attach_of_a_block_volume', (tester) async {
    final hub = _hub()
      ..reply(
        'GET',
        '/api/v1/instances',
        FakeReply(200, [instance('h-a', 'alpha', 'web1')]),
      );
    await _open(tester, hub);
    await _tap(tester, _key('more-volume:h-a/default/spare'));
    expect(_item(tester, 'attach').enabled, isFalse);
    expect(find.text('No VM on this host'), findsOne);
  });

  for (final width in [400.0, 840.0]) {
    testWidgets(
      'long_names_fit_the_dialogs_and_the_card ($width)',
      (tester) async {
        final name = 'n' * 63;
        final web = instance('h-a', 'alpha', name, status: 'Stopped');
        final hub = _hub(
          volumes: [
            storedVolume(name, pool: name),
            storedVolume('x$name', pool: name, profiles: [name]),
          ],
        );
        hub
          ..reply(
            'GET',
            _storage,
            FakeReply(
              200,
              hostStorage(
                pools: [storagePool(name)],
                volumes: [
                  storedVolume(name, pool: name),
                  storedVolume('x$name', pool: name, profiles: [name]),
                ],
              ),
            ),
          )
          ..reply('GET', '/api/v1/instances', FakeReply(200, [web]))
          ..reply(
            'GET',
            '/api/v1/hosts/h-a/instances/$name',
            FakeReply(200, {
              ...instanceDetail(
                web,
                devices: [
                  _disk('vol-0', source: name, pool: name, path: '/$name'),
                  _disk('p', source: 'x$name', pool: name, path: '/p/$name'),
                ],
              ),
              'profiles': [name],
            }),
          );
        await _open(tester, hub, size: Size(width, 800));
        await _tap(tester, _key('create-volume'));
        expect(tester.takeException(), isNull);
        await _tap(tester, find.text('Cancel'));
        for (final action in ['attach', 'resize', 'rename', 'delete']) {
          await _tap(tester, _key('more-volume:h-a/$name/$name'));
          await _tap(tester, _key('$action-volume'));
          expect(find.byType(AlertDialog), findsOne, reason: action);
          expect(tester.takeException(), isNull, reason: action);
          await _tap(tester, find.text('Cancel'));
        }
        // The reasons of what is off.
        await _tap(tester, _key('more-volume:h-a/$name/x$name'));
        expect(tester.takeException(), isNull);
        await tester.tapAt(Offset.zero);
        await tester.pumpAndSettle();
        GoRouter.of(tester.element(find.byType(Scaffold).first))
            .go('/hosts/h-a/instances/$name');
        await tester.pumpAndSettle();
        expect(_key('volume-device:p'), findsOne);
        expect(tester.takeException(), isNull);
        await _tap(tester, _key('detach:vol-0'));
        expect(tester.takeException(), isNull);
      },
      variant: const TargetPlatformVariant({
        TargetPlatform.linux,
        TargetPlatform.android,
      }),
    );
  }

  group('the instance', () {
    FakeHub hub({String status = 'Running'}) {
      final web1 = instance('h-a', 'alpha', 'web1', status: status);
      return _hub(
        volumes: [
          storedVolume('data', instances: ['web1']),
          storedVolume('shared', profiles: ['lan']),
          storedVolume('os.iso', kind: 'iso', instances: ['web1']),
        ],
      )..reply(
        'GET',
        _web1,
        FakeReply(200, {
          ...instanceDetail(
            web1,
            devices: [
              _disk('root', path: '/'),
              _disk('vol-0', source: 'data', path: '/mnt/data'),
              _disk(
                'shared',
                source: 'shared',
                path: '/mnt/shared',
                profile: 'lan',
              ),
              _disk('iso', source: 'os.iso'),
              // A folder of the host, not a volume.
              _disk('host', path: '/srv'),
            ],
          ),
          'profiles': ['default', 'lan'],
        }),
      );
    }

    const path = '/hosts/h-a/instances/web1';

    for (final size in [wide, narrow]) {
      testWidgets('lists_its_volumes (${size.width})', (tester) async {
        await _open(tester, hub(), path: path, size: size);
        for (final device in ['vol-0', 'shared', 'iso']) {
          expect(_key('volume-device:$device'), findsOne, reason: device);
        }
        expect(_key('volume-device:root'), findsNothing);
        expect(_key('volume-device:host'), findsNothing);
        expect(find.text('default · /mnt/data'), findsOne);
        expect(find.text('default · ISO'), findsOne);
        expect(_key('detach:vol-0'), findsOne);
        expect(find.text('from profile lan'), findsOne);
        expect(_key('detach:shared'), findsNothing);
      });
    }

    testWidgets('its_own_device_over_a_profile_s_can_be_detached', (
      tester,
    ) async {
      final web1 = instance('h-a', 'alpha', 'web1');
      final h =
          _hub(
            volumes: [
              storedVolume('data', profiles: ['lan']),
            ],
          )..reply(
            'GET',
            _web1,
            FakeReply(200, {
              ...instanceDetail(
                web1,
                devices: [
                  // Its own takes the place of the profile's.
                  _disk('vol-0', source: 'data', path: '/mnt/data'),
                ],
              ),
              'profiles': ['lan'],
            }),
          );
      await _open(tester, h, path: path);
      expect(_key('detach:vol-0'), findsOne);
      expect(find.textContaining('from profile'), findsNothing);
    });

    testWidgets('one_volume_on_two_devices', (tester) async {
      final web1 = instance('h-a', 'alpha', 'web1');
      final h = _hub()
        ..reply(
          'GET',
          _web1,
          FakeReply(
            200,
            instanceDetail(
              web1,
              devices: [
                _disk('vol-0', source: 'data', path: '/mnt/data'),
                _disk('far', source: 'data', path: '/far', profile: 'lan'),
              ],
            ),
          ),
        );
      await _open(tester, h, path: path);
      expect(_key('detach:vol-0'), findsOne);
      expect(_key('detach:far'), findsNothing);
      expect(inRow(tester, 'volume-device:far', 'from profile lan'), findsOne);
    });

    for (final now in ['other', null]) {
      testWidgets('nothing_is_sent_if_the_device_changed ($now)', (
        tester,
      ) async {
        final h = hub();
        final events = await _open(tester, h, path: path);
        await _tap(tester, _key('detach:vol-0'));
        h.reply(
          'GET',
          _web1,
          FakeReply(
            200,
            instanceDetail(
              instance('h-a', 'alpha', 'web1'),
              devices: [
                if (now != null) _disk('vol-0', source: now, path: '/mnt/data'),
              ],
            ),
          ),
        );
        events.emit({
          'type': 'instance.changed',
          'host_id': 'h-a',
          'name': 'web1',
        });
        await tester.pumpAndSettle();
        await _tap(tester, _key('confirm'));
        expect(h.sent('DELETE', '$_web1/volumes/vol-0'), isEmpty);
        expect(
          find.text('data changed meanwhile, so it was not detached.'),
          findsOne,
        );
      });
    }

    testWidgets('detach_asks_and_names_the_instance', (tester) async {
      final h = hub();
      final events = await _open(tester, h, path: path, size: narrow);
      await _tap(tester, _key('detach:vol-0'));
      expect(find.textContaining('Detach data from web1?'), findsOne);
      await _tap(tester, find.text('Cancel'));
      expect(h.sent('DELETE', '$_web1/volumes/vol-0'), isEmpty);
      await _tap(tester, _key('detach:vol-0'));
      await _confirm(tester);
      expect(h.sent('DELETE', '$_web1/volumes/vol-0'), hasLength(1));
      // Not twice while it runs.
      expect(tester.widget<TextButton>(_key('detach:vol-0')).onPressed, isNull);
      final reads = h.sent('GET', _web1).length;
      await _end(tester, events, 'volume.detach', failure: 'it is busy');
      expect(find.text("Couldn't detach data: it is busy"), findsOne);
      expect(h.sent('GET', _web1).length, greaterThan(reads));
      expect(
        tester.widget<TextButton>(_key('detach:vol-0')).onPressed,
        isNotNull,
      );
    });

    testWidgets('nothing_is_detached_on_an_offline_host', (tester) async {
      final h = hub();
      final events = await _open(tester, h, path: path);
      events.emit({
        'type': 'host.status',
        'host_id': 'h-a',
        'status': {'state': 'offline', 'last_seen': 1},
      });
      await tester.pumpAndSettle();
      expect(tester.widget<TextButton>(_key('detach:vol-0')).onPressed, isNull);
    });

    testWidgets('without_the_storage_it_says_why', (tester) async {
      final h = hub()
        ..reply('GET', _storage, FakeReply.error(502, 'incus_error', 'boom'));
      await _open(tester, h, path: path);
      expect(find.text("Couldn't load the volumes: boom"), findsOne);
      // The detail alone says which may be detached.
      expect(
        tester.widget<TextButton>(_key('detach:vol-0')).onPressed,
        isNotNull,
      );
      expect(_key('detach:shared'), findsNothing);
    });

    testWidgets('without_volumes_there_is_no_card', (tester) async {
      final h = hub()
        ..reply(
          'GET',
          _web1,
          FakeReply(200, instanceDetail(instance('h-a', 'alpha', 'web1'))),
        );
      await _open(tester, h, path: path);
      expect(find.text('Volumes'), findsNothing);
      expect(h.sent('GET', _storage), isEmpty);
    });
  });
}
