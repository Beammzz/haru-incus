import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

Future<void> openHosts(WidgetTester tester) async {
  await tester.tap(sidebarPage('Hosts'));
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('hosts page shows status, arch, version and last seen', (
    tester,
  ) async {
    await pumpApp(tester, hub: signedInHub());
    await openHosts(tester);

    for (final column in [
      'Name',
      'Status',
      'Arch',
      'Incus',
      'Agent',
      'Memory',
      'Disk',
      'Instances',
    ]) {
      expect(
        find.descendant(
          of: find.byType(DataTable),
          matching: find.text(column),
        ),
        findsOneWidget,
        reason: column,
      );
    }
    expect(find.text('alpha'), findsOneWidget);
    expect(find.text('Online'), findsOneWidget);
    expect(find.text('Offline'), findsOneWidget);
    expect(find.text('aarch64'), findsNWidgets(2));
    expect(find.text('6.20'), findsNWidgets(2));
    expect(find.text('last seen 5 min ago'), findsOneWidget);
  });

  for (final (label, size, updated, old) in [
    ('table', wide, '0.2.0', '0.1.0'),
    ('cards', narrow, 'Agent 0.2.0', 'Agent 0.1.0'),
  ]) {
    testWidgets('hosts $label show the agent version of each host', (
      tester,
    ) async {
      final hub = signedInHub()
        ..reply(
          'GET',
          '/api/v1/hosts',
          FakeReply(200, [
            host('h-a', 'alpha'),
            host('h-b', 'beta', agentVersion: '0.1.0'),
            host('h-c', 'gamma', agentVersion: null),
          ]),
        );
      await pumpApp(tester, hub: hub, size: size);
      await tester.tap(find.text('Hosts').first);
      await tester.pumpAndSettle();

      expect(find.textContaining(updated), findsOneWidget);
      expect(find.textContaining(old), findsOneWidget);
      if (size == wide) {
        expect(find.text('—'), findsWidgets);
      } else {
        expect(find.textContaining('Agent —'), findsOneWidget);
      }
    });
  }

  testWidgets('add_host_shows_install_command', (tester) async {
    String? copied;
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') {
          copied = (call.arguments as Map<Object?, Object?>)['text'] as String?;
        }
        return null;
      },
    );
    addTearDown(
      () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        null,
      ),
    );
    final hub = signedInHub()
      ..reply(
        'POST',
        '/api/v1/hosts',
        const FakeReply(201, {
          'host_id': 'h-g',
          'token': 'tok123',
          'install_command': 'incus-ui-agent enroll tok123',
        }),
      );
    await pumpApp(tester, hub: hub);
    await openHosts(tester);

    await tester.tap(find.text('Add host'));
    await tester.pumpAndSettle();
    await tester.enterText(find.widgetWithText(TextField, 'Name'), 'gamma');
    await tester.tap(find.widgetWithText(FilledButton, 'Create'));
    await tester.pumpAndSettle();

    final sent = hub.sent('POST', '/api/v1/hosts').single;
    expect(sent.json, {'name': 'gamma'});
    expect(sent.header('X-Incus-UI'), '1');
    expect(find.text('incus-ui-agent enroll tok123'), findsOneWidget);

    await tester.tap(find.byTooltip('Copy'));
    await tester.pumpAndSettle();
    expect(copied, 'incus-ui-agent enroll tok123');
    // The host list is read again, so the new pending host shows up.
    expect(hub.sent('GET', '/api/v1/hosts').length, greaterThanOrEqualTo(2));

    // The command is shown once: neither a tap beside it nor Back loses it.
    await tester.tapAt(const Offset(5, 5));
    await tester.pumpAndSettle();
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.text('incus-ui-agent enroll tok123'), findsOneWidget);
    await tester.tap(find.text('Done'));
    await tester.pumpAndSettle();
    expect(find.text('incus-ui-agent enroll tok123'), findsNothing);
  });

  testWidgets('a host that connects is read again for its version', (
    tester,
  ) async {
    final hub = signedInHub();
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await openHosts(tester);
    expect(find.text('0.3.0'), findsNothing);

    hub.reply(
      'GET',
      '/api/v1/hosts',
      FakeReply(200, [host('h-a', 'alpha', agentVersion: '0.3.0')]),
    );
    events.emit({
      'type': 'host.status',
      'host_id': 'h-a',
      'status': {'state': 'online'},
    });
    await deliver(tester);
    await tester.pumpAndSettle();
    expect(find.text('0.3.0'), findsOneWidget);
  });
}
