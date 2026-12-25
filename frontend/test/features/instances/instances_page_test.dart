import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/api/incus_ui_api.dart' show InstanceSummary;
import 'package:incusui/core/status_label.dart';
import 'package:incusui/features/instances/data/instance_view.dart';
import 'package:incusui/features/instances/widgets/instance_status.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _open = {
  'web1': 'open:h-a/web1',
  'db1': 'open:h-a/db1',
  'cache1': 'open:h-b/cache1',
};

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

    await tester.enterText(find.byType(TextField), '192.0.2');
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

  testWidgets('a_column_sorts_and_turns_round', (tester) async {
    List<String> names() {
      final found = [
        for (final name in ['web1', 'db1', 'cache1'])
          (name, tester.getTopLeft(find.byKey(ValueKey(_open[name]!))).dy),
      ]..sort((a, b) => a.$2.compareTo(b.$2));
      return [for (final (name, _) in found) name];
    }

    await pumpApp(tester, hub: signedInHub());
    expect(names(), ['cache1', 'db1', 'web1']);
    final header = find.descendant(
      of: find.byType(DataTable),
      matching: find.text('Type'),
    );
    await tester.tap(header);
    await tester.pumpAndSettle();
    expect(names(), ['web1', 'cache1', 'db1']); // Container, OCI, VM
    await tester.tap(header);
    await tester.pumpAndSettle();
    expect(names(), ['db1', 'cache1', 'web1']);
  });

  test('addresses_sort_by_number_and_none_last', () {
    InstanceSummary at(String name, List<String> ipv4) =>
        InstanceSummary.fromJson(instance('h', 'alpha', name, ipv4: ipv4));
    final sorted = sortInstances([
      at('none', []),
      at('ten', ['192.0.2.10']),
      at('nine', ['192.0.2.9']),
    ], InstanceSort.ipv4);
    expect([for (final i in sorted) i.name], ['nine', 'ten', 'none']);
    // By the one it shows, not by the first.
    final main = InstanceSummary.fromJson(
      instance(
        'h',
        'alpha',
        'main',
        networks: [
          ('br-1', '10.0.0.1', 'internal'),
          ('wt0', '100.64.0.1', 'vpn'),
          ('eth0', '192.0.2.99', 'main'),
        ],
      ),
    );
    expect(
      sortInstances([main, ...sorted], InstanceSort.ipv4).map((i) => i.name),
      ['nine', 'ten', 'main', 'none'],
    );
  });

  /// The main address isn't the first the hub names.
  FakeHub addressesHub() => signedInHub()
    ..reply(
      'GET',
      '/api/v1/instances',
      FakeReply(200, [
        instance(
          'h-a',
          'alpha',
          'web1',
          networks: [
            ('docker0', '172.17.0.1', 'internal'),
            ('eth0', '192.0.2.9', 'main'),
            ('wt0', '198.51.100.1', 'vpn'),
          ],
        ),
        instance(
          'h-a',
          'alpha',
          'web2',
          networks: [('docker0', '172.17.0.1', 'internal')],
        ),
        // From an older hub.
        instance('h-a', 'alpha', 'web3', ipv4: ['192.0.2.1', '192.0.2.2']),
      ]),
    );

  testWidgets('the_main_address_shows_and_how_many_more', (tester) async {
    await pumpApp(tester, hub: addressesHub());
    expect(find.text('192.0.2.9'), findsOneWidget);
    expect(find.byTooltip('wt0 198.51.100.1'), findsOneWidget);
    expect(find.text('192.0.2.1'), findsOneWidget);
    expect(find.byTooltip('192.0.2.2'), findsOneWidget);
    expect(find.text('+1'), findsNWidgets(2));
    expect(find.textContaining('172.17'), findsNothing);
  });

  testWidgets('an_address_that_was_searched_takes_the_place', (tester) async {
    await pumpApp(tester, hub: addressesHub());
    await tester.enterText(find.byType(TextField).first, '172.17');
    await tester.pumpAndSettle();
    expect(find.text('172.17.0.1'), findsNWidgets(2));
    expect(find.text('docker0'), findsNWidgets(2));
    expect(find.text('+2'), findsOneWidget);
    expect(find.text('192.0.2.9'), findsNothing);
    await tester.enterText(find.byType(TextField).first, '192.0');
    await tester.pumpAndSettle();
    expect(find.text('192.0.2.9'), findsOneWidget);
    expect(find.text('eth0'), findsNothing);
  });

  testWidgets('on_a_phone_the_address_says_how_many_more', (tester) async {
    await pumpApp(tester, hub: addressesHub(), size: narrow);
    expect(find.text('192.0.2.9 +1'), findsOneWidget);
    await tester.enterText(find.byType(TextField).first, '198.51');
    await tester.pumpAndSettle();
    expect(find.text('198.51.100.1 wt0 +1'), findsOneWidget);
  });

  for (final (width, images) in [(949.0, 0), (950.0, 1)]) {
    testWidgets('at $width px there are $images image columns', (tester) async {
      await pumpApp(tester, hub: signedInHub(), size: Size(width, 900));
      expect(find.text('Image'), findsNWidgets(images));
      expect(find.text('IPv4'), findsOneWidget);
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('on_a_phone_the_list_has_no_buttons', (tester) async {
    await pumpApp(tester, hub: signedInHub(), size: narrow);
    expect(find.text('web1'), findsOneWidget);
    expect(find.byKey(const ValueKey('stop:h-a/web1')), findsNothing);
    expect(find.byKey(const ValueKey('start:h-a/db1')), findsNothing);
  });

  testWidgets('counts_and_clears_filters', (tester) async {
    await pumpApp(tester, hub: signedInHub());
    expect(find.text('3'), findsOneWidget);
    await tester.enterText(find.byType(TextField), 'web');
    await tester.pumpAndSettle();
    expect(find.text('1 of 3'), findsOneWidget);
    await tester.enterText(find.byType(TextField), 'nothing like it');
    await tester.pumpAndSettle();
    expect(find.text('Nothing matches.'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('clear-filters')));
    await tester.pumpAndSettle();
    expect(find.text('web1'), findsOneWidget);
    expect(
      tester.widget<TextField>(find.byType(TextField)).controller!.text,
      isEmpty,
    );
  });

  testWidgets('rows_are_low_with_a_mouse', (tester) async {
    await pumpApp(tester, hub: signedInHub());
    double height(String name) => tester
        .getSize(
          find
              .ancestor(
                of: find.byKey(ValueKey(_open[name]!)),
                matching: find.byType(Container),
              )
              .first,
        )
        .height;
    expect(height('web1'), 36);
  }, variant: const TargetPlatformVariant({TargetPlatform.linux}));
}
