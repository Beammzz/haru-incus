import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/status_label.dart';
import 'package:incusui/features/instances/widgets/instance_status.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_hub.dart';
import '../../support/harness.dart';

IconButton button(WidgetTester tester, String key) =>
    tester.widget<IconButton>(find.byKey(ValueKey(key)));

void main() {
  testWidgets('instances_table_shows_columns', (tester) async {
    await pumpApp(tester, hub: signedInHub());

    expect(find.byType(DataTable), findsOneWidget);
    for (final column in ['Name', 'Host', 'Type', 'Status', 'IPv4', 'Image']) {
      expect(
        find.descendant(
          of: find.byType(DataTable),
          matching: find.text(column),
        ),
        findsOneWidget,
        reason: column,
      );
    }
    // One row per instance, with its values.
    expect(find.text('web1'), findsOneWidget);
    expect(find.text('192.0.2.10'), findsOneWidget);
    expect(find.text('Debian bookworm amd64'), findsOneWidget);
    expect(find.text('Container'), findsOneWidget);
    expect(find.text('VM'), findsOneWidget);
    expect(find.text('OCI'), findsOneWidget);
    expect(find.text('Running'), findsWidgets);
    expect(find.text('Stopped'), findsOneWidget);
  });

  testWidgets('filter_by_host', (tester) async {
    await pumpApp(tester, hub: signedInHub());
    expect(find.text('cache1'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('filter-host')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('alpha').last);
    await tester.pumpAndSettle();

    expect(find.text('web1'), findsOneWidget);
    expect(find.text('db1'), findsOneWidget);
    expect(find.text('cache1'), findsNothing);

    await tester.tap(find.byKey(const ValueKey('filter-host')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('beta').last);
    await tester.pumpAndSettle();

    expect(find.text('web1'), findsNothing);
    expect(find.text('cache1'), findsOneWidget);
  });

  testWidgets('status, type and search filters narrow the list', (
    tester,
  ) async {
    await pumpApp(tester, hub: signedInHub());

    await tester.tap(find.byKey(const ValueKey('filter-type')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('VM').last);
    await tester.pumpAndSettle();
    expect(find.text('db1'), findsOneWidget);
    expect(find.text('web1'), findsNothing);

    await tester.tap(find.byKey(const ValueKey('filter-type')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('All types').last);
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('filter-status')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Stopped').last);
    await tester.pumpAndSettle();
    expect(find.text('db1'), findsOneWidget);
    expect(find.text('web1'), findsNothing);

    await tester.tap(find.byKey(const ValueKey('filter-status')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('All statuses').last);
    await tester.pumpAndSettle();

    await tester.enterText(find.widgetWithText(TextField, 'Search'), '192.0.2');
    await tester.pumpAndSettle();
    expect(find.text('web1'), findsOneWidget);
    expect(find.text('db1'), findsNothing);
    expect(find.text('cache1'), findsNothing);
  });

  testWidgets('offline_host_rows_disabled', (tester) async {
    await pumpApp(tester, hub: signedInHub());

    // cache1 is on beta, which is offline.
    expect(find.textContaining('last seen'), findsOneWidget);
    expect(find.textContaining('5 min ago'), findsOneWidget);
    expect(button(tester, 'stop:h-b/cache1').onPressed, isNull);
    expect(button(tester, 'restart:h-b/cache1').onPressed, isNull);
    // Instances on the online host still work.
    expect(button(tester, 'stop:h-a/web1').onPressed, isNotNull);
    expect(button(tester, 'start:h-a/db1').onPressed, isNotNull);
  });

  testWidgets('stale data on an online host is amber', (tester) async {
    final hub = signedInHub()
      ..reply(
        'GET',
        '/api/v1/instances',
        FakeReply(200, [
          instance('h-a', 'alpha', 'web1'),
          instance('h-a', 'alpha', 'old1', stale: true),
        ]),
      );
    await pumpApp(tester, hub: hub);

    StatusTone toneOf(String name) => tester
        .widget<StatusLabel>(
          find.descendant(
            of: find.byWidgetPredicate(
              (w) => w is InstanceStatus && w.instance.name == name,
            ),
            matching: find.byType(StatusLabel),
          ),
        )
        .tone;
    expect(toneOf('web1'), StatusTone.running);
    expect(toneOf('old1'), StatusTone.offline);
    expect(find.text('out of date'), findsOneWidget);
    // The host is online, so its actions still work.
    expect(button(tester, 'stop:h-a/old1').onPressed, isNotNull);
  });
}
