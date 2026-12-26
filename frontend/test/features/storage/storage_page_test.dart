import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/core/usage_bar.dart';
import 'package:incusui/features/storage/data/storage_view.dart';
import 'package:incusui/features/storage/widgets/storage_page.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _a = '/api/v1/hosts/h-a/storage';
const _c = '/api/v1/hosts/h-c/storage';

/// `alpha` and `gamma` online, `beta` offline, each online one with something.
FakeHub _hub() => signedInHub()
  ..reply(
    'GET',
    '/api/v1/hosts',
    FakeReply(200, [...defaultHosts(), host('h-c', 'gamma')]),
  )
  ..reply(
    'GET',
    _a,
    FakeReply(
      200,
      hostStorage(
        pools: [
          storagePool('default'),
          storagePool('slow', used: null, total: null),
        ],
        volumes: [
          storedVolume(
            'data',
            size: 5 * 1024 * 1024 * 1024,
            instances: ['web1'],
            profiles: ['default'],
          ),
          storedVolume('disk', kind: 'block'),
          storedVolume('debian.iso', kind: 'iso', size: 1 * 1024 * 1024 * 1024),
        ],
        buckets: [
          storedBucket(
            'photos',
            size: 2 * 1024 * 1024 * 1024,
            keys: 3,
            url: 'https://192.0.2.1:8555/photos',
          ),
        ],
      ),
    ),
  )
  ..reply(
    'GET',
    _c,
    FakeReply(200, hostStorage(volumes: [storedVolume('media')])),
  );

Future<FakeEvents> _open(
  WidgetTester tester,
  FakeHub hub, {
  String path = '/storage',
  Size size = wide,
}) async {
  final events = FakeEvents();
  await pumpApp(tester, hub: hub, events: events, size: size);
  _go(tester, path);
  await tester.pumpAndSettle();
  return events;
}

GoRouter _router(WidgetTester tester) =>
    GoRouter.of(tester.element(find.byType(Scaffold).first));

void _go(WidgetTester tester, String path) => _router(tester).go(path);

String _at(WidgetTester tester) => _router(tester).state.uri.toString();

Finder _row(String key) => find.byKey(ValueKey(key));

int _reads(FakeHub hub, String path) => hub.sent('GET', path).length;

void main() {
  test('a_missing_limit_is_said', () {
    expect(formatLimit(null), 'No limit');
    expect(formatLimit(5 * 1024 * 1024 * 1024), '5.0 GiB');
  });

  for (final size in [wide, narrow]) {
    testWidgets('two_hosts_in_one_list (${size.width})', (tester) async {
      await _open(tester, _hub(), size: size);
      expect(find.byType(DataTable), size == wide ? findsOne : findsNothing);
      for (final text in [
        'data',
        'alpha',
        'default',
        'Filesystem',
        '5.0 GiB',
      ]) {
        expect(
          inRow(tester, 'volume:h-a/default/data', text),
          findsOne,
          reason: text,
        );
      }
      expect(
        inRow(tester, 'volume:h-a/default/data', 'web1, profile default'),
        findsOne,
      );
      expect(inRow(tester, 'volume:h-a/default/disk', 'Block'), findsOne);
      expect(inRow(tester, 'volume:h-a/default/disk', 'No limit'), findsOne);
      expect(inRow(tester, 'volume:h-c/default/media', 'gamma'), findsOne);
      // ISOs have their own tab.
      expect(_row('volume:h-a/default/debian.iso'), findsNothing);
    });
  }

  testWidgets('isos_and_buckets_have_their_tabs_in_the_url', (tester) async {
    await _open(tester, _hub());
    await tester.tap(find.widgetWithText(Tab, 'ISOs'));
    await tester.pumpAndSettle();
    expect(_at(tester), '/storage?tab=isos');
    expect(inRow(tester, 'volume:h-a/default/debian.iso', '1.0 GiB'), findsOne);
    expect(_row('volume:h-a/default/data'), findsNothing);

    await tester.tap(find.widgetWithText(Tab, 'Buckets'));
    await tester.pumpAndSettle();
    expect(_at(tester), '/storage?tab=buckets');
    for (final text in [
      'alpha',
      'default',
      '2.0 GiB',
      '3',
      'https://192.0.2.1:8555/photos',
    ]) {
      expect(
        inRow(tester, 'bucket:h-a/default/photos', text),
        findsOne,
        reason: text,
      );
    }
  });

  // A bucket's address is longer than other cells: with the app's fonts it
  // takes some 230 px, and with a host's name far more.
  testWidgets('a_bucket_address_has_room_in_the_table', (tester) async {
    await _open(tester, _hub(), path: '/storage?tab=buckets');
    final address = find.descendant(
      of: find.byType(DataTable),
      matching: find.text('https://192.0.2.1:8555/photos'),
    );
    expect(tester.getSize(address).width, greaterThanOrEqualTo(320));
  });

  // Else the menu at the end of a row is out of view on a small window.
  testWidgets('other_cells_leave_room_for_the_menu', (tester) async {
    final name = 'n' * 63;
    final hub = _hub()
      ..reply(
        'GET',
        _a,
        FakeReply(200, hostStorage(volumes: [storedVolume(name)])),
      );
    await _open(tester, hub);
    final cell = find.descendant(
      of: find.byType(DataTable),
      matching: find.text(name),
    );
    expect(tester.getSize(cell).width, 220);
  });

  testWidgets('the_host_filter_is_in_the_url', (tester) async {
    await _open(tester, _hub());
    await tester.tap(find.byKey(const ValueKey('filter-host')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('gamma').last);
    await tester.pumpAndSettle();
    expect(_at(tester), '/storage?host=h-c');
    expect(_row('volume:h-c/default/media'), findsOne);
    expect(_row('volume:h-a/default/data'), findsNothing);
    // The other host is offline, but it wasn't asked for.
    expect(find.textContaining('Not shown'), findsNothing);
    await tester.tap(find.widgetWithText(Tab, 'Buckets'));
    await tester.pumpAndSettle();
    expect(_at(tester), '/storage?tab=buckets&host=h-c');
  });

  testWidgets('one_host_fails_and_the_other_shows', (tester) async {
    final hub = _hub()
      ..reply('GET', _c, FakeReply.error(502, 'incus_error', 'boom'));
    await _open(tester, hub);
    final error = find.text("Couldn't load gamma: boom");
    expect(error, findsOne);
    expect(
      tester.getTopLeft(error).dy,
      lessThan(tester.getTopLeft(_row('volume:h-a/default/data')).dy),
    );
    hub.reply(
      'GET',
      _c,
      FakeReply(200, hostStorage(volumes: [storedVolume('media')])),
    );
    await tester.tap(find.text('Try again'));
    await tester.pumpAndSettle();
    expect(error, findsNothing);
    expect(_row('volume:h-c/default/media'), findsOne);
    expect(_reads(hub, _a), 1);
  });

  testWidgets('a_slow_host_does_not_hold_up_the_others', (tester) async {
    final reply = Completer<void>();
    final hub = _hub()..hold('GET', _c, reply.future);
    await pumpApp(tester, hub: hub);
    _go(tester, '/storage');
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    expect(_row('volume:h-a/default/data'), findsOne);
    expect(find.byType(LinearProgressIndicator), findsWidgets);
    expect(find.text('No volumes yet.'), findsNothing);
    reply.complete();
    await tester.pumpAndSettle();
    expect(_row('volume:h-c/default/media'), findsOne);
  });

  testWidgets('an_offline_host_is_named_and_not_asked', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    expect(find.text('Not shown: beta is offline'), findsOne);
    expect(hub.sent('GET', '/api/v1/hosts/h-b/storage'), isEmpty);

    events.emit({
      'type': 'host.status',
      'host_id': 'h-c',
      'status': {'state': 'offline', 'last_seen': 1},
    });
    await tester.pumpAndSettle();
    expect(find.text('Not shown: beta is offline, gamma is offline'), findsOne);
    expect(_row('volume:h-c/default/media'), findsNothing);
  });

  testWidgets('no_online_host', (tester) async {
    final hub = _hub()
      ..reply('GET', '/api/v1/hosts', FakeReply(200, [defaultHosts().last]));
    await _open(tester, hub);
    expect(find.text('Not shown: beta is offline'), findsOne);
    expect(find.text('No host is online.'), findsOne);
    expect(find.text('No volumes yet.'), findsNothing);
  });

  testWidgets('pools_show_how_full_they_are', (tester) async {
    await _open(tester, _hub());
    final pool = _row('pool:h-a/default');
    expect(
      inRow(tester, 'pool:h-a/default', '10.0 GiB of 100.0 GiB'),
      findsOne,
    );
    final bar = tester.widget<UsageBar>(
      find.descendant(of: pool, matching: find.byType(UsageBar)),
    );
    expect(bar.label, 'alpha · default');
    expect(inRow(tester, 'pool:h-a/slow', '—'), findsOne);
    expect(
      find.descendant(
        of: _row('pool:h-a/slow'),
        matching: find.byType(UsageBar),
      ),
      findsNothing,
    );
    expect(
      tester.getTopLeft(pool).dy,
      lessThan(tester.getTopLeft(_row('volume:h-a/default/data')).dy),
    );
  });

  testWidgets('a_change_reads_just_that_host_again', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    hub.reply(
      'GET',
      _c,
      FakeReply(200, hostStorage(volumes: [storedVolume('new')])),
    );
    events.emit({'type': 'storage.changed', 'host_id': 'h-c'});
    await tester.pumpAndSettle();
    expect(_row('volume:h-c/default/new'), findsOne);
    expect((_reads(hub, _a), _reads(hub, _c)), (1, 2));

    events.emit({'type': 'resync'});
    await tester.pumpAndSettle();
    expect((_reads(hub, _a), _reads(hub, _c)), (2, 3));

    events.emit({
      'type': 'host.status',
      'host_id': 'h-c',
      'status': {'state': 'online'},
    });
    await tester.pumpAndSettle();
    expect((_reads(hub, _a), _reads(hub, _c)), (2, 4));
  });

  testWidgets('a_job_that_raises_no_event_reads_its_host_again', (
    tester,
  ) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    Future<void> job(String kind, String state) async {
      events.emit({
        'type': 'job.updated',
        'job': {'id': 'j', 'kind': kind, 'host_id': 'h-c', 'state': state},
      });
      await tester.pumpAndSettle();
    }

    var reads = 1;
    for (final kind in [
      's3.set',
      'network.update',
      'network.delete',
      'volume.attach',
      'volume.detach',
    ]) {
      await job(kind, 'running');
      expect(_reads(hub, _c), reads, reason: kind);
      await job(kind, 'failure');
      expect(_reads(hub, _c), ++reads, reason: kind);
    }
    await job('instance.action', 'success');
    expect(_reads(hub, _c), reads);
    expect(_reads(hub, _a), 1);
  });

  testWidgets('who_uses_what_follows_the_instances', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    Future<void> send(Map<String, Object?> event) async {
      events.emit(event);
      await tester.pumpAndSettle();
    }

    await send({'type': 'instance.changed', 'host_id': 'h-c', 'name': 'web1'});
    expect((_reads(hub, _a), _reads(hub, _c)), (1, 2));
    await send({'type': 'instance.removed', 'host_id': 'h-c', 'name': 'web1'});
    expect((_reads(hub, _a), _reads(hub, _c)), (1, 3));
    // Its state and its usage say nothing about who uses what.
    await send({
      'type': 'instance.updated',
      'instance': instance('h-c', 'gamma', 'web1', status: 'Stopped'),
    });
    await send({'type': 'host.stats', 'host_id': 'h-c', 'data': hostInfo()});
    expect((_reads(hub, _a), _reads(hub, _c)), (1, 3));
  });

  testWidgets('a_burst_of_events_reads_at_most_twice', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    final reply = Completer<void>();
    var call = 0;
    hub
      ..on(
        'GET',
        _c,
        (_) => FakeReply(
          200,
          hostStorage(volumes: [storedVolume('read${++call}')]),
        ),
      )
      ..hold('GET', _c, reply.future);
    for (var i = 0; i < 5; i++) {
      events.emit({'type': 'storage.changed', 'host_id': 'h-c'});
      await deliver(tester);
    }
    expect(_reads(hub, _c), 2);
    // The rows stay while it reads.
    expect(_row('volume:h-c/default/media'), findsOne);
    reply.complete();
    await tester.pumpAndSettle();
    expect(_reads(hub, _c), 3);
    expect(_row('volume:h-c/default/read2'), findsOne);
  });

  testWidgets('a_change_during_the_first_read_is_read_after_it', (
    tester,
  ) async {
    final reply = Completer<void>();
    final events = FakeEvents();
    final hub = _hub()..hold('GET', _c, reply.future);
    await pumpApp(tester, hub: hub, events: events);
    _go(tester, '/storage');
    await tester.pump();
    for (var i = 0; i < 3; i++) {
      events.emit({'type': 'storage.changed', 'host_id': 'h-c'});
      await deliver(tester);
    }
    expect(_reads(hub, _c), 1);
    reply.complete();
    await tester.pumpAndSettle();
    expect(_reads(hub, _c), 2);
    expect(_row('volume:h-c/default/media'), findsOne);
  });

  testWidgets('a_failed_read_keeps_the_rows_and_says_why', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    hub.reply('GET', _c, FakeReply.error(502, 'incus_error', 'boom'));
    events.emit({'type': 'storage.changed', 'host_id': 'h-c'});
    await tester.pumpAndSettle();
    expect(find.text("Couldn't load gamma: boom"), findsOne);
    expect(_row('volume:h-c/default/media'), findsOne);
  });

  testWidgets('an_unknown_host_in_the_url_is_all_hosts', (tester) async {
    await _open(tester, _hub(), path: '/storage?host=nope');
    expect(_row('volume:h-a/default/data'), findsOne);
    expect(_row('volume:h-c/default/media'), findsOne);
    expect(find.text('Not shown: beta is offline'), findsOne);
  });

  testWidgets('an_offline_host_in_the_url_is_only_named', (tester) async {
    final hub = _hub();
    await _open(tester, hub, path: '/storage?host=h-b');
    expect(find.text('Not shown: beta is offline'), findsOne);
    expect(_row('volume:h-a/default/data'), findsNothing);
    expect(find.text('No volumes yet.'), findsNothing);
    expect(find.byType(LinearProgressIndicator), findsNothing);
    expect(hub.requests.where((r) => r.path.endsWith('/storage')), isEmpty);
  });

  testWidgets('empty_lists_say_so', (tester) async {
    final hub = _hub()
      ..reply('GET', _a, FakeReply(200, hostStorage()))
      ..reply('GET', _c, FakeReply(200, hostStorage()));
    await _open(tester, hub);
    expect(find.text('No volumes yet.'), findsOne);
    _go(tester, '/storage?tab=isos');
    await tester.pumpAndSettle();
    expect(find.text('No ISOs yet.'), findsOne);
    _go(tester, '/storage?tab=buckets');
    await tester.pumpAndSettle();
    expect(find.text('No buckets yet.'), findsOne);
  });

  testWidgets('a_phone_gets_there_from_its_host_and_back', (tester) async {
    await pumpApp(tester, hub: _hub(), size: narrow);
    _go(tester, '/hosts/h-c');
    await tester.pumpAndSettle();
    await tester.ensureVisible(_row('to-storage'));
    await tester.pumpAndSettle();
    await tester.tap(_row('to-storage'));
    await tester.pumpAndSettle();
    expect(_at(tester), '/storage?host=h-c');
    expect(_row('volume:h-c/default/media'), findsOne);
    expect(_row('volume:h-a/default/data'), findsNothing);
    // The bar has no place for it: it marks Hosts.
    final bar = tester.widget<NavigationBar>(find.byType(NavigationBar));
    expect(bar.selectedIndex, 1);
    expect(bar.destinations, hasLength(5));

    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(_at(tester), '/hosts/h-c');

    await tester.ensureVisible(_row('to-storage'));
    await tester.pumpAndSettle();
    await tester.tap(_row('to-storage'));
    await tester.pumpAndSettle();
    await tester.tap(_row('back'));
    await tester.pumpAndSettle();
    expect(_at(tester), '/hosts/h-c');
  });

  testWidgets('wide_has_the_sidebar_and_no_rows_on_the_host', (tester) async {
    await _open(tester, _hub(), path: '/hosts/h-a');
    expect(_row('to-storage'), findsNothing);
    _go(tester, '/storage');
    await tester.pumpAndSettle();
    expect(find.byType(StoragePage), findsOne);
    expect(_row('back'), findsNothing);
  });

  for (final width in [400.0, 840.0, 950.0, 1600.0]) {
    testWidgets(
      'long_names_fit ($width)',
      (tester) async {
        final name = 'n' * 63;
        final hub = signedInHub()
          ..reply(
            'GET',
            '/api/v1/hosts',
            FakeReply(200, [
              host('h-a', name),
              host(
                'h-b',
                'b' * 63,
                status: {'state': 'offline', 'last_seen': 1},
              ),
              host('h-c', 'c' * 63),
            ]),
          )
          ..reply(
            'GET',
            _a,
            FakeReply(
              200,
              hostStorage(
                pools: [storagePool(name)],
                volumes: [
                  storedVolume(
                    name,
                    pool: name,
                    size: 1 * 1024 * 1024 * 1024 * 1024 * 1024,
                    instances: [name, 'x$name'],
                    profiles: [name],
                  ),
                  storedVolume(name, pool: 'iso', kind: 'iso'),
                ],
                buckets: [
                  storedBucket(
                    name,
                    pool: name,
                    url: 'https://192.0.2.1:8555/$name',
                  ),
                ],
              ),
            ),
          )
          ..reply('GET', _c, FakeReply.error(502, 'incus_error', name * 3));
        await _open(tester, hub, size: Size(width, 800));
        for (final tab in ['volumes', 'isos', 'buckets']) {
          _go(tester, '/storage?tab=$tab');
          await tester.pumpAndSettle();
          final long = tab == 'buckets'
              ? 'bucket:h-a/$name/$name'
              : 'volume:h-a/${tab == 'isos' ? 'iso' : name}/$name';
          expect(
            find.byKey(ValueKey(long), skipOffstage: false),
            findsWidgets,
            reason: tab,
          );
          expect(tester.takeException(), isNull, reason: tab);
        }
      },
      variant: const TargetPlatformVariant({
        TargetPlatform.linux,
        TargetPlatform.android,
      }),
    );
  }
}
