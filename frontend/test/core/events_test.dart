import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/fake_events.dart';
import '../support/fake_hub.dart';
import '../support/harness.dart';

void main() {
  testWidgets('events update the list live', (tester) async {
    final events = FakeEvents();
    await pumpApp(tester, hub: signedInHub(), events: events);
    expect(events.connects, 1);
    expect(
      events.uris.single.toString(),
      'wss://hub.test/api/v1/events?all_projects=true',
    );
    expect(events.bearers.single, isNull);

    events.emit({
      'type': 'instance.updated',
      'instance': instance('h-a', 'alpha', 'web2', status: 'Stopped'),
    });
    await deliver(tester);
    expect(find.text('web2'), findsOneWidget);

    events.emit({'type': 'instance.removed', 'host_id': 'h-a', 'name': 'web1'});
    await deliver(tester);
    expect(find.text('web1'), findsNothing);

    // alpha goes offline: its rows show "last seen" and lose their actions.
    events.emit({
      'type': 'host.status',
      'host_id': 'h-a',
      'status': {'state': 'offline', 'last_seen': fiveMinutesAgo()},
    });
    await deliver(tester);
    expect(find.textContaining('last seen'), findsNWidgets(3));
    expect(
      tester
          .widget<IconButton>(find.byKey(const ValueKey('start:h-a/db1')))
          .onPressed,
      isNull,
    );

    events.emit({'type': 'host.removed', 'host_id': 'h-b'});
    await deliver(tester);
    expect(find.text('cache1'), findsNothing);
  });

  testWidgets('reconnects with a banner, then reads the lists again', (
    tester,
  ) async {
    final events = FakeEvents();
    final hub = signedInHub();
    await pumpApp(tester, hub: hub, events: events);
    final reads = hub.sent('GET', '/api/v1/instances').length;
    expect(find.text('Reconnecting…'), findsNothing);

    await events.drop();
    await deliver(tester);
    expect(find.text('Reconnecting…'), findsOneWidget);
    expect(events.connects, 1);

    await tester.pump(const Duration(seconds: 1));
    await tester.pumpAndSettle();
    expect(events.connects, 2);
    expect(find.text('Reconnecting…'), findsNothing);
    expect(hub.sent('GET', '/api/v1/instances').length, reads + 1);
  });

  testWidgets('a first connect that failed at first reads the lists again', (
    tester,
  ) async {
    final events = FakeEvents()..refuse = true;
    final hub = signedInHub();
    await pumpApp(tester, hub: hub, events: events);
    expect(events.refused, greaterThan(0));
    final reads = hub.sent('GET', '/api/v1/instances').length;

    events.refuse = false;
    await tester.pump(const Duration(seconds: 4));
    await tester.pumpAndSettle();
    expect(events.connects, 1);
    expect(hub.sent('GET', '/api/v1/instances').length, reads + 1);
  });

  testWidgets('resync reads the lists again', (tester) async {
    final events = FakeEvents();
    final hub = signedInHub();
    await pumpApp(tester, hub: hub, events: events);
    final reads = hub.sent('GET', '/api/v1/hosts').length;

    events.emit({'type': 'resync'});
    await tester.pumpAndSettle();
    expect(hub.sent('GET', '/api/v1/hosts').length, reads + 1);
  });

  testWidgets('failing upgrades probe me, so an expired session signs out', (
    tester,
  ) async {
    final events = FakeEvents();
    final hub = signedInHub();
    await pumpApp(tester, hub: hub, events: events);
    final probes = hub.sent('GET', '/api/v1/auth/me').length;

    // The cookie expires while the socket is down: upgrades now fail.
    hub.reply(
      'GET',
      '/api/v1/auth/me',
      FakeReply.error(401, 'unauthorized', 'session expired'),
    );
    events.refuse = true;
    await events.drop();
    await deliver(tester);
    // Retries after 1 s and 2 s fail without asking `me`…
    await tester.pump(const Duration(seconds: 1));
    await tester.pump(const Duration(seconds: 2));
    expect(events.refused, 2);
    expect(hub.sent('GET', '/api/v1/auth/me').length, probes);
    expect(find.text('Reconnecting…'), findsOneWidget);

    // …the third (after 4 s) does, and its 401 goes to sign-in.
    await tester.pump(const Duration(seconds: 4));
    await tester.pumpAndSettle();
    expect(events.refused, 3);
    expect(hub.sent('GET', '/api/v1/auth/me').length, probes + 1);
    expect(find.widgetWithText(FilledButton, 'Sign in'), findsOneWidget);
    expect(find.text('Reconnecting…'), findsNothing);
  });
}
