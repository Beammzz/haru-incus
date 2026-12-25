import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _a = '/api/v1/hosts/h-a/networks';
const _c = '/api/v1/hosts/h-c/networks';

FakeHub _hub() => signedInHub()
  ..reply(
    'GET',
    '/api/v1/hosts',
    FakeReply(200, [...defaultHosts(), host('h-c', 'gamma')]),
  )
  ..reply(
    'GET',
    _a,
    FakeReply(200, [
      hostNetwork(
        'incusbr0',
        ipv4: '192.0.2.1/24',
        ipv6: '2001:db8::1/64',
        instances: ['web1', 'db1'],
        profiles: ['default'],
      ),
      hostNetwork('br0', managed: false, ipv4: '198.51.100.1/24'),
    ]),
  )
  ..reply('GET', _c, FakeReply(200, [hostNetwork('lab')]));

GoRouter _router(WidgetTester tester) =>
    GoRouter.of(tester.element(find.byType(Scaffold).first));

String _at(WidgetTester tester) => _router(tester).state.uri.toString();

Future<FakeEvents> _open(
  WidgetTester tester,
  FakeHub hub, {
  String path = '/networks',
  Size size = wide,
}) async {
  final events = FakeEvents();
  await pumpApp(tester, hub: hub, events: events, size: size);
  _router(tester).go(path);
  await tester.pumpAndSettle();
  return events;
}

Finder _row(String key) => find.byKey(ValueKey(key));

void main() {
  for (final size in [wide, narrow]) {
    testWidgets('two_hosts_in_one_list (${size.width})', (tester) async {
      await _open(tester, _hub(), size: size);
      for (final text in [
        'incusbr0',
        'alpha',
        'bridge',
        '192.0.2.1/24',
        '2001:db8::1/64',
        'Yes',
        'web1, db1, profile default',
      ]) {
        expect(
          inRow(tester, 'network:h-a/incusbr0', text),
          findsOne,
          reason: text,
        );
      }
      // Nothing is said about the addresses of one Incus doesn't manage.
      expect(inRow(tester, 'network:h-a/br0', 'No'), findsOne);
      expect(find.text('198.51.100.1/24'), findsNothing);
      expect(inRow(tester, 'network:h-c/lab', 'gamma'), findsOne);
      expect(find.text('Not shown: beta is offline'), findsOne);
    });
  }

  testWidgets('the_host_filter_is_in_the_url', (tester) async {
    final hub = _hub();
    await _open(tester, hub, path: '/networks?host=h-c');
    expect(_row('network:h-c/lab'), findsOne);
    expect(_row('network:h-a/incusbr0'), findsNothing);
    expect(hub.sent('GET', _a), isEmpty);
    await tester.tap(find.byKey(const ValueKey('filter-host')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('All hosts').last);
    await tester.pumpAndSettle();
    expect(_at(tester), '/networks');
    expect(_row('network:h-a/incusbr0'), findsOne);
  });

  testWidgets('one_host_fails_and_the_other_shows', (tester) async {
    final hub = _hub()
      ..reply('GET', _c, FakeReply.error(502, 'incus_error', 'boom'));
    await _open(tester, hub);
    expect(find.text("Couldn't load gamma: boom"), findsOne);
    expect(_row('network:h-a/incusbr0'), findsOne);
    hub.reply('GET', _c, FakeReply(200, [hostNetwork('lab')]));
    await tester.tap(find.text('Try again'));
    await tester.pumpAndSettle();
    expect(_row('network:h-c/lab'), findsOne);
  });

  testWidgets('a_change_reads_just_that_host_again', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    int reads(String path) => hub.sent('GET', path).length;
    events.emit({'type': 'networks.changed', 'host_id': 'h-c'});
    await tester.pumpAndSettle();
    expect((reads(_a), reads(_c)), (1, 2));
    events.emit({'type': 'storage.changed', 'host_id': 'h-c'});
    await tester.pumpAndSettle();
    expect((reads(_a), reads(_c)), (1, 2));
    events.emit({'type': 'resync'});
    await tester.pumpAndSettle();
    expect((reads(_a), reads(_c)), (2, 3));
    events.emit({
      'type': 'host.status',
      'host_id': 'h-a',
      'status': {'state': 'online'},
    });
    await tester.pumpAndSettle();
    expect((reads(_a), reads(_c)), (3, 3));
  });

  testWidgets('no_networks', (tester) async {
    final hub = _hub()
      ..reply('GET', _a, const FakeReply(200, <Object>[]))
      ..reply('GET', _c, const FakeReply(200, <Object>[]));
    await _open(tester, hub);
    expect(find.text('No networks yet.'), findsOne);
  });

  testWidgets('a_phone_gets_there_from_its_host_and_back', (tester) async {
    await pumpApp(tester, hub: _hub(), size: narrow);
    _router(tester).go('/hosts/h-c');
    await tester.pumpAndSettle();
    await tester.ensureVisible(_row('to-networks'));
    await tester.pumpAndSettle();
    await tester.tap(_row('to-networks'));
    await tester.pumpAndSettle();
    expect(_at(tester), '/networks?host=h-c');
    expect(
      tester.widget<NavigationBar>(find.byType(NavigationBar)).selectedIndex,
      1,
    );
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(_at(tester), '/hosts/h-c');
  });

  for (final width in [400.0, 840.0, 950.0, 1600.0]) {
    testWidgets(
      'long_names_fit ($width)',
      (tester) async {
        final name = 'n' * 63;
        final hub = signedInHub()
          ..reply('GET', '/api/v1/hosts', FakeReply(200, [host('h-a', name)]))
          ..reply(
            'GET',
            _a,
            FakeReply(200, [
              hostNetwork(
                name,
                kind: name,
                ipv4: '192.0.2.1/24',
                ipv6: '2001:db8:1111:2222:3333:4444:5555:6666/64',
                instances: [name, 'x$name'],
              ),
            ]),
          );
        await _open(tester, hub, size: Size(width, 800));
        expect(tester.takeException(), isNull);
      },
      variant: const TargetPlatformVariant({
        TargetPlatform.linux,
        TargetPlatform.android,
      }),
    );
  }

  testWidgets('who_uses_one_follows_the_instances', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    for (final (event, reads) in [
      ({'type': 'instance.changed', 'host_id': 'h-c', 'name': 'web1'}, 2),
      ({'type': 'instance.removed', 'host_id': 'h-c', 'name': 'web1'}, 3),
      (
        {
          'type': 'instance.updated',
          'instance': instance('h-c', 'gamma', 'web1'),
        },
        3,
      ),
    ]) {
      events.emit(event);
      await tester.pumpAndSettle();
      expect(hub.sent('GET', _c), hasLength(reads), reason: '${event['type']}');
    }
    expect(hub.sent('GET', _a), hasLength(1));
  });

  testWidgets('a_burst_of_events_reads_at_most_twice', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    final reply = Completer<void>();
    var call = 0;
    hub
      ..on('GET', _c, (_) => FakeReply(200, [hostNetwork('read${++call}')]))
      ..hold('GET', _c, reply.future);
    for (var i = 0; i < 5; i++) {
      events.emit({'type': 'networks.changed', 'host_id': 'h-c'});
      await deliver(tester);
    }
    expect(hub.sent('GET', _c), hasLength(2));
    expect(_row('network:h-c/lab'), findsOne);
    reply.complete();
    await tester.pumpAndSettle();
    expect(hub.sent('GET', _c), hasLength(3));
    expect(_row('network:h-c/read2'), findsOne);
  });

  testWidgets('a_failed_read_keeps_the_rows_and_says_why', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    hub.reply('GET', _c, FakeReply.error(502, 'incus_error', 'boom'));
    events.emit({'type': 'networks.changed', 'host_id': 'h-c'});
    await tester.pumpAndSettle();
    expect(find.text("Couldn't load gamma: boom"), findsOne);
    expect(_row('network:h-c/lab'), findsOne);
  });

  testWidgets('an_unknown_or_offline_host_in_the_url', (tester) async {
    final hub = _hub();
    await _open(tester, hub, path: '/networks?host=nope');
    expect(_row('network:h-a/incusbr0'), findsOne);
    expect(_row('network:h-c/lab'), findsOne);
    final asked = hub.requests.length;
    _router(tester).go('/networks?host=h-b');
    await tester.pumpAndSettle();
    expect(find.text('Not shown: beta is offline'), findsOne);
    expect(_row('network:h-a/incusbr0'), findsNothing);
    expect(find.text('No networks yet.'), findsNothing);
    expect(
      hub.requests.skip(asked).where((r) => r.path.endsWith('/networks')),
      isEmpty,
    );
  });
}
