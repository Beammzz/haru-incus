import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/fake_events.dart';
import '../support/harness.dart';

void main() {
  testWidgets('events update the list live', (tester) async {
    final events = FakeEvents();
    await pumpApp(tester, hub: signedInHub(), events: events);
    expect(events.connects, 1);
    expect(events.uris.single.toString(), 'wss://hub.test/api/v1/events');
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

  testWidgets('resync reads the lists again', (tester) async {
    final events = FakeEvents();
    final hub = signedInHub();
    await pumpApp(tester, hub: hub, events: events);
    final reads = hub.sent('GET', '/api/v1/hosts').length;

    events.emit({'type': 'resync'});
    await tester.pumpAndSettle();
    expect(hub.sent('GET', '/api/v1/hosts').length, reads + 1);
  });
}
