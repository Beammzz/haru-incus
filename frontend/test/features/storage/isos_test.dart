import 'dart:async';

import 'package:dio/dio.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/features/auth/providers/auth_controller.dart';
import 'package:incusui/features/storage/providers/storage_provider.dart';
import 'package:incusui/features/tasks/providers/tasks_provider.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_device.dart';
import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _storage = '/api/v1/hosts/h-a/storage';
const _isos = '/api/v1/hosts/h-a/isos';
const _upload = '/api/v1/hosts/h-a/pools/default/isos';
const _db1 = '/api/v1/hosts/h-a/instances/db1';

const _accepted = FakeReply(202, {'job_id': 'j1'});

Map<String, Object?> _disk(String name, String source, {String? profile}) => {
  'name': name,
  'profile': ?profile,
  'props': [
    {'key': 'type', 'value': 'disk'},
    {'key': 'pool', 'value': 'default'},
    {'key': 'source', 'value': source},
  ],
};

Map<String, Object?> _detail(
  List<Map<String, Object?>> devices, {
  String status = 'Stopped',
}) => instanceDetail(
  instance('h-a', 'alpha', 'db1', status: status, kind: 'vm'),
  devices: devices,
);

Map<String, Object?> _options({bool vms = true}) => {
  'pools': ['default'],
  'volumes': <Object>[],
  'vms': vms,
  'profiles': ['default'],
  'networks': <Object>[],
};

FakeHub _hub({List<Map<String, Object?>>? volumes}) => signedInHub()
  ..reply(
    'GET',
    _storage,
    FakeReply(
      200,
      hostStorage(
        // Spelled out: the web cuts the helper's shifts to 32 bits.
        pools: [storagePool('default', used: 10737418240, total: 107374182400)],
        volumes:
            volumes ??
            [
              storedVolume(
                'debian',
                kind: 'iso',
                size: 800 << 20,
                instances: ['db1'],
              ),
              storedVolume('spare', kind: 'iso', size: 1 << 20),
              storedVolume('data'),
            ],
      ),
    ),
  )
  ..reply('GET', '/api/v1/tasks', const FakeReply(200, {'tasks': <Object>[]}))
  ..reply('POST', _isos, _accepted)
  ..reply('GET', _db1, FakeReply(200, _detail([_disk('vol-3', 'debian')])))
  ..reply('POST', '$_db1/volumes', _accepted)
  ..reply('DELETE', '$_db1/volumes/vol-3', _accepted);

Future<FakeEvents> _open(
  WidgetTester tester,
  FakeHub hub, {
  String path = '/storage?tab=isos',
  Size size = wide,
  FakeDevice? device,
  List<bool>? unload,
  List<bool>? screen,
}) async {
  final events = FakeEvents();
  await pumpApp(
    tester,
    hub: hub,
    events: events,
    size: size,
    device: device,
    unload: unload,
    screen: screen,
  );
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

/// A running transfer's bar never settles.
Future<void> _press(WidgetTester tester, Finder finder) async {
  await tester.ensureVisible(finder);
  await tester.pump();
  await tester.tap(finder);
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 400));
}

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

Future<void> _job(
  WidgetTester tester,
  FakeEvents events,
  String state, {
  String kind = 'iso.download',
  String? message,
  int? done,
}) async {
  events.emit({
    'type': 'job.updated',
    'job': {
      'id': 'j1',
      'kind': kind,
      'host_id': 'h-a',
      'target': 'netinst',
      'state': state,
      'message': ?message,
      if (done != null) 'progress': {'done': done, 'total': 6 * (1 << 30)},
    },
  });
  await deliver(tester);
  await deliver(tester);
}

const _iso = FakeFile('Debian 13.iso', 6000000000);

Future<void> _openUpload(WidgetTester tester) async {
  await _tap(tester, _key('add-iso'));
  await _tap(tester, find.text('Upload'));
}

Future<void> _chooseAndSend(WidgetTester tester) async {
  await _tap(tester, _key('iso-file'));
  await _press(tester, _key('confirm'));
}

void main() {
  testWidgets('hosts_without_vms_are_not_offered', (tester) async {
    final hub = _hub()
      ..reply(
        'GET',
        '/api/v1/hosts',
        FakeReply(200, [host('h-a', 'alpha'), host('h-c', 'gamma')]),
      )
      ..reply('GET', '/api/v1/hosts/h-a/options', FakeReply(200, _options()))
      ..reply(
        'GET',
        '/api/v1/hosts/h-c/options',
        FakeReply(200, _options(vms: false)),
      )
      ..reply(
        'GET',
        '/api/v1/hosts/h-c/storage',
        FakeReply(200, hostStorage(pools: [storagePool('default')])),
      );
    await _open(tester, hub);

    await _tap(tester, _key('add-iso'));
    await _tap(tester, _key('iso-host'));
    expect(find.text('gamma'), findsNothing);
    expect(find.text('alpha'), findsWidgets);
  });

  testWidgets('no_host_with_vms_says_so', (tester) async {
    final hub = _hub()
      ..reply(
        'GET',
        '/api/v1/hosts/h-a/options',
        FakeReply(200, _options(vms: false)),
      );
    await _open(tester, hub);

    await _tap(tester, _key('add-iso'));
    expect(find.text('No online host can run VMs.'), findsOneWidget);
    expect(_key('iso-name'), findsNothing);
  });

  testWidgets('a_link_is_checked_and_sent', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);

    await _tap(tester, _key('add-iso'));
    await _type(tester, 'iso-name', 'spare');
    await _type(tester, 'iso-url', 'ftp://example.test/a.iso');
    await _type(tester, 'iso-sha256', 'ab12');
    await _tap(tester, _key('confirm'));
    expect(
      find.text('There is already a volume with this name in this pool.'),
      findsOneWidget,
    );
    expect(find.text('An http or https address.'), findsOneWidget);
    expect(find.text('64 hex digits, or nothing.'), findsOneWidget);
    expect(hub.sent('POST', _isos), isEmpty);

    await _type(tester, 'iso-name', 'netinst');
    await _type(tester, 'iso-url', ' https://example.test/a.iso ');
    await _type(tester, 'iso-sha256', 'g' * 64);
    await _tap(tester, _key('confirm'));
    expect(hub.sent('POST', _isos), isEmpty);

    await _type(tester, 'iso-sha256', 'AB' * 32);
    await _press(tester, _key('confirm'));
    expect(hub.sent('POST', _isos).single.json, {
      'pool': 'default',
      'name': 'netinst',
      'url': 'https://example.test/a.iso',
      'sha256': 'AB' * 32,
    });

    // Closed, it goes on, and the list shows it.
    await _job(tester, events, 'running', done: 3 << 30);
    await _press(tester, find.widgetWithText(TextButton, 'Close'));
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsNothing);
    expect(find.text('netinst · alpha'), findsOneWidget);
    expect(find.text('Downloading · 3.0 of 6.0 GiB'), findsOneWidget);

    await _job(tester, events, 'success');
    await tester.pumpAndSettle();
    expect(find.text('netinst · alpha'), findsNothing);
  });

  testWidgets('a_download_is_there_after_a_reload_and_its_failure_stays', (
    tester,
  ) async {
    final hub = _hub()
      ..reply(
        'GET',
        '/api/v1/tasks',
        const FakeReply(200, {
          'tasks': [
            {
              'id': 'j1',
              'kind': 'iso.download',
              'host_id': 'h-a',
              'host_name': 'alpha',
              'target': 'netinst',
              'state': 'running',
              'started_at': 1797742800,
            },
            {
              'id': 'old',
              'kind': 'iso.download',
              'host_id': 'h-a',
              'host_name': 'alpha',
              'target': 'older',
              'state': 'failure',
              'message': 'long ago',
              'started_at': 1797742000,
            },
          ],
        }),
      );
    final events = await _open(tester, hub);
    expect(find.text('netinst · alpha'), findsOneWidget);
    expect(find.text('Downloading…'), findsOneWidget);
    expect(find.text('older · alpha'), findsNothing);

    await _job(tester, events, 'failure', message: "this isn't an ISO");
    await tester.pumpAndSettle();
    expect(find.text("Failed: this isn't an ISO"), findsOneWidget);
    await _tap(tester, _key('dismiss:j1'));
    expect(find.text('netinst · alpha'), findsNothing);
  });

  testWidgets('an_upload_takes_its_name_from_the_file', (tester) async {
    final device = FakeDevice()..picks = [_iso];
    final gate = Completer<void>();
    device.gate = gate.future;
    final unload = <bool>[];
    final screen = <bool>[];
    await _open(tester, _hub(), device: device, unload: unload, screen: screen);
    await _openUpload(tester);
    expect(
      find.text('About 35 min for 6 GB from outside your network'),
      findsOneWidget,
    );

    await _tap(tester, _key('confirm'));
    expect(find.text('Pick a file.'), findsOneWidget);
    await _tap(tester, _key('iso-file'));
    expect(_typed(tester, 'iso-name'), 'Debian-13');
    // It can be changed.
    await _type(tester, 'iso-name', 'trixie');
    await _press(tester, _key('confirm'));

    expect(device.sends, ['$_upload/trixie']);
    expect(find.text('Uploading trixie'), findsOneWidget);
    expect(find.text('2.8 GiB of 5.6 GiB'), findsOneWidget);
    expect(unload, [true]);
    expect(screen, [true]);

    gate.complete();
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsNothing);
    expect(unload, [true, false]);
    expect(screen, [true, false]);
    expect(
      find.text('Uploaded trixie. The host moves it into the pool.'),
      findsOneWidget,
    );
  });

  testWidgets('leaving_an_upload_asks', (tester) async {
    final device = FakeDevice()..picks = [_iso];
    final gate = Completer<void>();
    device.gate = gate.future;
    final unload = <bool>[];
    await _open(tester, _hub(), device: device, unload: unload);
    await _openUpload(tester);
    await _chooseAndSend(tester);

    // Android's Back.
    await tester.binding.handlePopRoute();
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.text('Stop the upload?'), findsOneWidget);
    await _press(tester, find.text('Keep uploading'));
    expect(find.text('Uploading Debian-13'), findsOneWidget);

    // A press beside the dialog.
    await tester.tapAt(const Offset(5, 5));
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.text('Uploading Debian-13'), findsOneWidget);

    // The browser's Back changes the page below; the upload goes on.
    GoRouter.of(tester.element(find.text('Uploading Debian-13'))).go('/hosts');
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.text('Uploading Debian-13'), findsOneWidget);

    await _press(tester, _key('cancel-transfer'));
    expect(find.text('Stop the upload?'), findsOneWidget);
    await _press(tester, find.text('Stop'));
    await tester.pumpAndSettle();
    expect(find.text('Uploading Debian-13'), findsNothing);
    // Back to the form, with nothing lost.
    expect(_typed(tester, 'iso-name'), 'Debian-13');
    expect(unload.last, false);
  });

  testWidgets('an_upload_that_ends_closes_the_question', (tester) async {
    final device = FakeDevice()..picks = [_iso];
    final gate = Completer<void>();
    device.gate = gate.future;
    await _open(tester, _hub(), device: device);
    await _openUpload(tester);
    await _chooseAndSend(tester);
    await _press(tester, _key('cancel-transfer'));

    gate.complete();
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsNothing);
  });

  for (final (what, error, said) in [
    (
      'a_cut_one',
      DioException.connectionError(
        requestOptions: RequestOptions(),
        reason: 'cut',
      ),
      'The upload stopped. Nothing was kept.',
    ),
    (
      'one_that_the_hub_gave_up',
      _refused(408, 'timeout', 'the upload stopped'),
      'The upload stopped. Nothing was kept.',
    ),
    (
      'one_that_a_proxy_cut',
      DioException.badResponse(
        statusCode: 502,
        requestOptions: RequestOptions(),
        response: Response(requestOptions: RequestOptions(), statusCode: 502),
      ),
      'The upload stopped. Nothing was kept.',
    ),
    (
      'an_old_agent',
      _refused(409, 'agent_too_old', 'update HaruIncus on this host first'),
      'update HaruIncus on this host first',
    ),
  ]) {
    testWidgets('$what says why', (tester) async {
      final device = FakeDevice()
        ..picks = [_iso]
        ..failure = error;
      await _open(tester, _hub(), device: device);
      await _openUpload(tester);
      await _chooseAndSend(tester);
      await tester.pumpAndSettle();

      expect(find.text(said), findsOneWidget);
      expect(find.text('Add ISO'), findsWidgets);
      expect(_typed(tester, 'iso-name'), 'Debian-13');
    });
  }

  // The hub may have all of it then, and a whole ISO may be there.
  testWidgets('a_connection_lost_after_the_last_byte_does_not_promise', (
    tester,
  ) async {
    final device = FakeDevice()
      ..picks = [_iso]
      ..sentAll = true
      ..failure = DioException.connectionError(
        requestOptions: RequestOptions(),
        reason: 'cut',
      );
    await _open(tester, _hub(), device: device);
    await _openUpload(tester);
    await _chooseAndSend(tester);
    await tester.pumpAndSettle();

    expect(find.text('The upload stopped. Nothing was kept.'), findsNothing);
    expect(
      find.text(
        'The connection was lost after the whole file was sent. '
        'Look in the list before you upload it again.',
      ),
      findsOneWidget,
    );
  });

  testWidgets('stopping_once_all_is_sent_does_not_promise', (tester) async {
    final gate = Completer<void>();
    final device = FakeDevice()
      ..picks = [_iso]
      ..sentAll = true
      ..gate = gate.future
      ..answer = Completer<void>().future;
    await _open(tester, _hub(), device: device);
    await _openUpload(tester);
    await _chooseAndSend(tester);
    await _press(tester, _key('cancel-transfer'));
    expect(find.text('Nothing of it is kept on the host.'), findsOneWidget);

    // The last byte goes while the question is open.
    gate.complete();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.text('Nothing of it is kept on the host.'), findsNothing);
    expect(
      find.text('The whole file is sent, so the host may still keep it.'),
      findsOneWidget,
    );
    await _press(tester, find.text('Stop'));
    await tester.pumpAndSettle();
    expect(
      find.text(
        'Stopped after the whole file was sent. '
        'Look in the list before you upload it again.',
      ),
      findsOneWidget,
    );
  });

  testWidgets('the_dialog_reads_the_storage_as_it_is_now', (tester) async {
    final hub = _hub();
    final device = FakeDevice()..picks = [_iso];
    await _open(tester, hub, device: device);
    await _openUpload(tester);
    await _tap(tester, _key('iso-file'));

    // Since the dialog opened: the name was taken and the pool filled up.
    hub.reply(
      'GET',
      _storage,
      FakeReply(
        200,
        hostStorage(
          pools: [
            storagePool('default', used: 107374182400, total: 107374182400),
          ],
          volumes: [storedVolume('Debian-13', kind: 'iso', size: 1)],
        ),
      ),
    );
    ProviderScope.containerOf(tester.element(_key('iso-name')))
        .invalidate(storageProvider('h-a'));
    await tester.pumpAndSettle();
    await _tap(tester, _key('confirm'));

    expect(
      find.text('There is already a volume with this name in this pool.'),
      findsOneWidget,
    );
    expect(find.text('The pool has only 0 B free.'), findsOneWidget);
    expect(device.sends, isEmpty);
  });

  testWidgets('a_failure_is_still_there_after_another_tab', (tester) async {
    final events = await _open(tester, _hub());
    await _job(tester, events, 'running');
    await _job(tester, events, 'failure', message: "this isn't an ISO");
    await tester.pumpAndSettle();
    final router = GoRouter.of(tester.element(find.byType(Scaffold).first));
    router.go('/storage?tab=volumes');
    await tester.pumpAndSettle();
    router.go('/storage?tab=isos');
    await tester.pumpAndSettle();
    expect(find.text("Failed: this isn't an ISO"), findsOneWidget);

    await _tap(tester, _key('dismiss:j1'));
    router.go('/storage?tab=volumes');
    await tester.pumpAndSettle();
    router.go('/storage?tab=isos');
    await tester.pumpAndSettle();
    expect(find.text("Failed: this isn't an ISO"), findsNothing);
  });

  // What Incus says doesn't say what to do.
  const busy = 'Failed to detach block device after 10s';

  for (final status in ['Running', 'Stopped']) {
    final hint = status == 'Running' ? '. Stop db1 first.' : '';
    final running = _detail([_disk('vol-3', 'debian')], status: status);

    testWidgets('a_refused_eject_of_a_${status}_vm', (tester) async {
      final hub = _hub()..reply('GET', _db1, FakeReply(200, running));
      final events = await _open(tester, hub);
      await _tap(tester, _key('more-volume:h-a/default/debian'));
      await _tap(tester, _key('eject-volume:db1'));
      await _press(tester, _key('confirm'));
      await deliver(tester);
      await _job(
        tester,
        events,
        'failure',
        kind: 'volume.detach',
        message: busy,
      );
      await tester.pumpAndSettle();
      expect(find.text("Couldn't eject debian: $busy$hint"), findsOneWidget);
      // Until closed, as other failures are.
      await tester.pump(const Duration(minutes: 2));
      await tester.pumpAndSettle();
      expect(find.text("Couldn't eject debian: $busy$hint"), findsOneWidget);
    });

    testWidgets('a_refused_eject_on_the_page_of_a_${status}_vm', (
      tester,
    ) async {
      final hub = _hub()..reply('GET', _db1, FakeReply(200, running));
      final events = await _open(tester, hub, path: '/hosts/h-a/instances/db1');
      await _tap(tester, _key('detach:vol-3'));
      await _press(tester, _key('confirm'));
      await _job(
        tester,
        events,
        'failure',
        kind: 'volume.detach',
        message: busy,
      );
      await tester.pumpAndSettle();
      expect(find.text("Couldn't eject debian: $busy$hint"), findsOneWidget);
      // Until closed, as other failures are.
      await tester.pump(const Duration(minutes: 2));
      await tester.pumpAndSettle();
      expect(find.text("Couldn't eject debian: $busy$hint"), findsOneWidget);
    });
  }

  testWidgets('an_eject_shows_that_it_runs', (tester) async {
    final events = await _open(tester, _hub());
    await _tap(tester, _key('more-volume:h-a/default/debian'));
    await _tap(tester, _key('eject-volume:db1'));
    await _press(tester, _key('confirm'));
    await deliver(tester);

    await _press(tester, _key('more-volume:h-a/default/debian'));
    final eject = tester.widget<PopupMenuItem<Object?>>(
      _key('eject-volume:db1'),
    );
    expect(eject.enabled, false);
    expect(find.text('Ejecting…'), findsOneWidget);
    await tester.tapAt(const Offset(5, 5));
    await tester.pumpAndSettle();

    await _job(tester, events, 'success', kind: 'volume.detach');
    await tester.pumpAndSettle();
    await _tap(tester, _key('more-volume:h-a/default/debian'));
    expect(find.text('Ejecting…'), findsNothing);
  });

  testWidgets('an_iso_also_from_a_profile_stays_and_says_so', (tester) async {
    final hub = _hub()
      ..reply(
        'GET',
        _db1,
        FakeReply(
          200,
          _detail([
            _disk('vol-3', 'debian'),
            _disk('cd', 'debian', profile: 'lan'),
          ]),
        ),
      );
    final events = await _open(tester, hub);
    await _tap(tester, _key('more-volume:h-a/default/debian'));
    await _tap(tester, _key('eject-volume:db1'));
    await _press(tester, _key('confirm'));
    await deliver(tester);
    await _job(tester, events, 'success', kind: 'volume.detach');
    await tester.pumpAndSettle();
    expect(find.text('db1 still has debian from profile lan.'), findsOneWidget);
  });

  // Another user, or another hub, must see nothing of the last one's.
  for (final how in ['failing', 'slow']) {
    testWidgets('a_new_session_with_${how}_tasks_shows_no_old_failure', (
      tester,
    ) async {
      final hub = _hub()
        ..reply('POST', '/api/v1/auth/logout', const FakeReply(204, null))
        ..reply(
          'POST',
          '/api/v1/auth/login',
          const FakeReply(200, {
            'user': {'id': 2, 'username': 'other'},
          }),
        );
      final events = await _open(tester, hub);
      await _job(tester, events, 'running');
      await _job(tester, events, 'failure', message: "this isn't an ISO");
      await tester.pumpAndSettle();
      expect(find.text("Failed: this isn't an ISO"), findsOneWidget);

      final container = ProviderScope.containerOf(
        tester.element(find.byType(Scaffold).first),
      );
      final auth = container.read(authProvider.notifier);
      // From here on the hub doesn't say: what was read before must not stand.
      final never = Completer<void>();
      if (how == 'slow') {
        hub.hold('GET', '/api/v1/tasks', never.future);
      } else {
        hub.reply(
          'GET',
          '/api/v1/tasks',
          FakeReply.error(500, 'internal', 'no'),
        );
      }
      unawaited(auth.logout());
      await tester.pumpAndSettle();
      unawaited(auth.login(username: 'other', password: 'p', totp: '123456'));
      await tester.pump();
      await tester.pump(const Duration(seconds: 1));
      GoRouter.of(tester.element(find.byType(Scaffold).first))
          .go('/storage?tab=isos');
      for (var i = 0; i < 5; i++) {
        await tester.pump(const Duration(milliseconds: 400));
      }

      expect(_key('add-iso'), findsOneWidget);
      expect(find.text('netinst · alpha'), findsNothing);
      expect(container.read(tasksProvider).value, isNull);
      never.complete();
      await tester.pumpAndSettle(const Duration(seconds: 1));
    });
  }

  const taken = 'There is already a volume with this name in this pool.';

  /// The host has the ISO that the dialog is adding.
  Future<void> arrives(WidgetTester tester, FakeHub hub, String name) async {
    hub.reply(
      'GET',
      _storage,
      FakeReply(
        200,
        hostStorage(
          pools: [storagePool('default', used: 1, total: 107374182400)],
          volumes: [storedVolume(name, kind: 'iso', size: 1)],
        ),
      ),
    );
    ProviderScope.containerOf(tester.element(_key('iso-name')))
        .invalidate(storageProvider('h-a'));
    for (var i = 0; i < 3; i++) {
      await tester.pump(const Duration(milliseconds: 400));
    }
  }

  testWidgets('the_iso_being_downloaded_is_not_a_taken_name', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    await _tap(tester, _key('add-iso'));
    await _type(tester, 'iso-name', 'netinst');
    await _type(tester, 'iso-url', 'https://example.com/netinst.iso');
    await _press(tester, _key('confirm'));
    await deliver(tester);

    await arrives(tester, hub, 'netinst');
    expect(find.text(taken), findsNothing);
    await _job(tester, events, 'success');
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsNothing);
  });

  testWidgets('the_iso_being_uploaded_is_not_a_taken_name', (tester) async {
    final gate = Completer<void>();
    final hub = _hub();
    final device = FakeDevice()
      ..picks = [_iso]
      ..gate = gate.future;
    await _open(tester, hub, device: device);
    await _openUpload(tester);
    await _chooseAndSend(tester);

    await arrives(tester, hub, 'Debian-13');
    expect(find.text(taken), findsNothing);
    gate.complete();
    // Nor while the dialog goes.
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    expect(find.text(taken), findsNothing);
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsNothing);
  });

  // The hub's own reasons: the eject didn't fail on the host.
  for (final why in [
    'it was changed meanwhile; try again',
    "the host's agent is not connected",
    'no reply from the agent within 30 s',
    'gave up waiting for the operation',
  ]) {
    testWidgets('no_stop_it_first_for: $why', (tester) async {
      final running = _detail([_disk('vol-3', 'debian')], status: 'Running');
      final hub = _hub()..reply('GET', _db1, FakeReply(200, running));
      final events = await _open(tester, hub);
      await _tap(tester, _key('more-volume:h-a/default/debian'));
      await _tap(tester, _key('eject-volume:db1'));
      await _press(tester, _key('confirm'));
      await deliver(tester);
      await _job(
        tester,
        events,
        'failure',
        kind: 'volume.detach',
        message: why,
      );
      await tester.pumpAndSettle();
      expect(find.text("Couldn't eject debian: $why"), findsOneWidget);
    });
  }

  testWidgets('an_iso_that_does_not_fit_is_not_sent', (tester) async {
    final device = FakeDevice()
      ..picks = [const FakeFile('big.iso', 137438953472)];
    await _open(tester, _hub(), device: device);
    await _openUpload(tester);
    await _chooseAndSend(tester);

    expect(find.text('The pool has only 90.0 GiB free.'), findsOneWidget);
    expect(device.sends, isEmpty);
  });

  testWidgets('an_iso_row_has_no_size_change_and_attaches_to_a_vm', (
    tester,
  ) async {
    final hub = _hub();
    await _open(tester, hub);

    await _tap(tester, _key('more-volume:h-a/default/spare'));
    expect(_key('resize-volume'), findsNothing);
    expect(_key('rename-volume'), findsOneWidget);
    expect(_key('delete-volume'), findsOneWidget);
    await _tap(tester, _key('attach-volume'));
    // The only VM of the host; `web1` is a container.
    expect(_key('mount-path'), findsNothing);
    await _press(tester, _key('confirm'));
    expect(hub.sent('POST', '$_db1/volumes').single.json, {
      'pool': 'default',
      'volume': 'spare',
    });
  });

  testWidgets('a_vm_that_has_it_cannot_get_it_twice', (tester) async {
    await _open(tester, _hub());
    await _tap(tester, _key('more-volume:h-a/default/debian'));
    final attach = tester.widget<PopupMenuItem<Object?>>(_key('attach-volume'));
    expect(attach.enabled, false);
    expect(find.text('No other VM on this host'), findsOneWidget);
  });

  testWidgets('eject_takes_the_device_by_its_real_name', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);

    await _tap(tester, _key('more-volume:h-a/default/debian'));
    await _tap(tester, _key('eject-volume:db1'));
    expect(find.text('Eject debian?'), findsOneWidget);
    await _press(tester, _key('confirm'));
    await deliver(tester);
    expect(hub.sent('DELETE', '$_db1/volumes/vol-3'), hasLength(1));

    await _job(
      tester,
      events,
      'failure',
      kind: 'volume.detach',
      message: 'stop the instance first',
    );
    await tester.pumpAndSettle();
    expect(
      find.text("Couldn't eject debian: stop the instance first"),
      findsOneWidget,
    );
  });

  testWidgets('an_iso_from_a_profile_is_not_ejected', (tester) async {
    final hub = _hub()
      ..reply(
        'GET',
        _db1,
        FakeReply(200, _detail([_disk('cd', 'debian', profile: 'lan')])),
      );
    await _open(tester, hub);

    await _tap(tester, _key('more-volume:h-a/default/debian'));
    await _tap(tester, _key('eject-volume:db1'));
    await _tap(tester, _key('confirm'));
    expect(
      find.text(
        "db1 has debian from profile lan, so it can't be ejected there.",
      ),
      findsOneWidget,
    );
    expect(hub.requests.where((r) => r.method == 'DELETE'), isEmpty);
  });

  testWidgets('overview_ejects_an_iso_and_detaches_a_volume', (tester) async {
    final hub = _hub()
      ..reply(
        'GET',
        _db1,
        FakeReply(
          200,
          _detail([
            _disk('iso', 'debian'),
            _disk('vol-0', 'data'),
            _disk('cd', 'spare', profile: 'lan'),
          ]),
        ),
      )
      ..reply('DELETE', '$_db1/volumes/iso', _accepted);
    final events = await _open(tester, hub, path: '/hosts/h-a/instances/db1');

    expect(
      find.descendant(of: _key('detach:iso'), matching: find.text('Eject')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: _key('detach:vol-0'), matching: find.text('Detach')),
      findsOneWidget,
    );
    expect(_key('detach:cd'), findsNothing);
    await _tap(tester, _key('detach:iso'));
    expect(find.text('Eject debian?'), findsOneWidget);
    await _press(tester, _key('confirm'));
    expect(hub.sent('DELETE', '$_db1/volumes/iso'), hasLength(1));
    await _job(tester, events, 'success', kind: 'volume.detach');
    await tester.pumpAndSettle();
  });

  testWidgets('adding_and_ejecting_work_on_a_phone', (tester) async {
    final device = FakeDevice()..picks = [_iso];
    await _open(tester, _hub(), device: device, size: narrow);
    await _tap(tester, _key('more-volume:h-a/default/debian'));
    expect(_key('eject-volume:db1'), findsOneWidget);
    await tester.tapAt(const Offset(5, 5));
    await tester.pumpAndSettle();
    await _openUpload(tester);
    await _chooseAndSend(tester);
    await tester.pumpAndSettle();
    expect(device.sends, ['$_upload/Debian-13']);
    expect(tester.takeException(), isNull);
  });
}

DioException _refused(int status, String code, String message) {
  final options = RequestOptions();
  return DioException.badResponse(
    statusCode: status,
    requestOptions: options,
    response: Response(
      requestOptions: options,
      statusCode: status,
      data: <String, Object?>{
        'error': {'code': code, 'message': message},
      },
    ),
  );
}
