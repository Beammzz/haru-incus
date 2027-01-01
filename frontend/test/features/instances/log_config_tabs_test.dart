import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const web = '/api/v1/hosts/h-a/instances/web1';
const log = '$web/log';

FakeHub hubWithLog(String text, {bool truncated = false}) => signedInHub()
  ..reply(
    'GET',
    web,
    FakeReply(
      200,
      instanceDetail(
        instance('h-a', 'alpha', 'web1'),
        config: [
          {'key': 'cloud-init.user-data', 'value': 'chpasswd: root:tops3cret'},
          {'key': 'environment.DB_PASSWORD', 'value': 'hunter2'},
          {'key': 'limits.memory', 'value': '384MB'},
          {'key': 'user.vendor-data', 'value': 'v3ndor'},
        ],
        devices: [
          {
            'name': 'root',
            'props': [
              {'key': 'pool', 'value': 'nvme'},
            ],
          },
        ],
      ),
    ),
  )
  ..reply(
    'GET',
    '$web/editable',
    FakeReply(
      200,
      editable(
        config: {
          'cloud-init.user-data': 'chpasswd: root:tops3cret',
          'environment.DB_PASSWORD': 'hunter2',
          'limits.memory': '384MB',
          'user.vendor-data': 'v3ndor',
        },
        devices: {
          'root': {'type': 'disk', 'path': '/', 'pool': 'nvme'},
        },
      ),
    ),
  )
  ..reply('GET', log, FakeReply(200, {'text': text, 'truncated': truncated}));

Finder key(String value) => find.byKey(ValueKey(value));

String location(WidgetTester tester) =>
    GoRouter.of(tester.element(key('back')))
        .routerDelegate
        .currentConfiguration
        .uri
        .toString();

/// Open web1 at [tab] by its URL.
Future<void> openTab(WidgetTester tester, String tab) async {
  GoRouter.of(tester.element(key('open:h-a/web1')))
      .go('/hosts/h-a/instances/web1?tab=$tab');
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('log_shows_text_without_escapes', (tester) async {
    await pumpApp(tester, hub: hubWithLog('\x1B[32mready\x1B[0m\r\nlistening'));
    await openTab(tester, 'log');
    expect(find.text('ready'), findsOneWidget);
    expect(find.text('listening'), findsOneWidget);
    expect(find.textContaining('256 KiB'), findsNothing);
  });

  testWidgets('a long log starts at its end', (tester) async {
    final lines = [for (var i = 0; i < 2000; i++) 'line $i'].join('\n');
    await pumpApp(tester, hub: hubWithLog(lines, truncated: true));
    await openTab(tester, 'log');
    expect(find.text('line 1999'), findsOneWidget);
    expect(find.text('line 0'), findsNothing);
    expect(find.text('Only the last 256 KiB.'), findsOneWidget);
  });

  testWidgets('an empty log says so', (tester) async {
    await pumpApp(tester, hub: hubWithLog(''));
    await openTab(tester, 'log');
    expect(find.text('The log is empty.'), findsOneWidget);
  });

  testWidgets('log_does_not_reload_on_events', (tester) async {
    final hub = hubWithLog('hello');
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await openTab(tester, 'log');
    events.emit({'type': 'instance.changed', 'host_id': 'h-a', 'name': 'web1'});
    await deliver(tester);
    await tester.pump(const Duration(seconds: 20));
    expect(hub.sent('GET', log), hasLength(1));
  });

  testWidgets('log_refresh_reads_again', (tester) async {
    final hub = hubWithLog('hello');
    await pumpApp(tester, hub: hub);
    await openTab(tester, 'log');
    hub.reply(
      'GET',
      log,
      const FakeReply(200, {'text': 'new', 'truncated': false}),
    );
    await tester.tap(key('log-refresh'));
    await tester.pumpAndSettle();
    expect(find.text('new'), findsOneWidget);
    expect(find.text('hello'), findsNothing);
  });

  testWidgets('log_error_shows_the_message', (tester) async {
    final hub = hubWithLog('')
      ..reply('GET', log, FakeReply.error(502, 'incus_error', 'no console'));
    await pumpApp(tester, hub: hub);
    await openTab(tester, 'log');
    expect(find.text('no console'), findsOneWidget);
  });

  testWidgets('copy puts the clean log on the clipboard', (tester) async {
    String? copied;
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') {
          copied = (call.arguments as Map)['text'] as String;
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
    await pumpApp(tester, hub: hubWithLog('\x1B[1ma\x1B[0m\r\nb'));
    await openTab(tester, 'log');
    await tester.tap(key('log-copy'));
    await tester.pump();
    expect(copied, 'a\nb');
  });

  testWidgets('config_hides_secrets_until_tapped', (tester) async {
    await pumpApp(tester, hub: hubWithLog(''));
    await openTab(tester, 'config');

    await tester.tap(key('section-resources'));
    await tester.pumpAndSettle();
    expect(find.text('384MB'), findsOneWidget);

    await tester.tap(key('section-devices'));
    await tester.pumpAndSettle();
    expect(find.textContaining('nvme'), findsOneWidget);

    await tester.tap(key('section-cloud-init'));
    await tester.pumpAndSettle();
    expect(find.textContaining('tops3cret'), findsNothing);
    expect(find.text('••••••'), findsOneWidget);

    await tester.tap(key('section-other-settings'));
    await tester.pumpAndSettle();
    expect(find.textContaining('v3ndor'), findsNothing);
    expect(find.text('••••••'), findsOneWidget);

    await tester.tap(key('section-environment'));
    await tester.pumpAndSettle();
    expect(find.textContaining('hunter2'), findsNothing);
    expect(find.text('••••••'), findsOneWidget);

    await tester.ensureVisible(key('reveal:environment.DB_PASSWORD'));
    await tester.pump();
    await tester.tap(key('reveal:environment.DB_PASSWORD'));
    await tester.pump();
    expect(find.text('hunter2'), findsOneWidget);
    expect(find.textContaining('tops3cret'), findsNothing);
    await tester.tap(key('reveal:environment.DB_PASSWORD'));
    await tester.pump();
    expect(find.text('hunter2'), findsNothing);
  });

  testWidgets('tab_is_in_the_url', (tester) async {
    final hub = hubWithLog('hello');
    await pumpApp(tester, hub: hub, size: narrow);
    await openTab(tester, 'log');
    expect(find.text('hello'), findsOneWidget);
    await tester.tap(find.widgetWithText(Tab, 'Config'));
    await tester.pumpAndSettle();
    expect(location(tester), '/hosts/h-a/instances/web1?tab=config');
    await tester.ensureVisible(key('section-resources'));
    await tester.tap(key('section-resources'));
    await tester.pumpAndSettle();
    expect(find.text('384MB'), findsOneWidget);
    // Switching tabs does not read the detail again.
    expect(hub.sent('GET', web), hasLength(1));
    expect(tester.takeException(), isNull);
  });
}
