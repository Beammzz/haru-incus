import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/router.dart';
import 'package:incusui/core/usage_bar.dart';
import 'package:material_ui/material_ui.dart' show MaterialApp;

import '../../support/fake_hub.dart';
import '../../support/harness.dart';

Finder _host(String id) => find.byKey(ValueKey('host:$id'));

FakeHub _hub() => signedInHub()
  ..reply(
    'GET',
    '/api/v1/hosts',
    FakeReply(200, [
      host('h-a', 'alpha', info: hostInfo(cpu: .234, memory: 50, disk: 91)),
      host(
        'h-b',
        'beta',
        status: {
          'state': 'offline',
          'last_seen': DateTime.now().millisecondsSinceEpoch ~/ 1000 - 7200,
        },
        info: hostInfo(cpu: .5),
      ),
      // Its agent is from before the CPU.
      host('h-c', 'gamma', info: hostInfo(memory: 11, disk: 12)),
    ]),
  );

Future<void> _open(WidgetTester tester, String path, {Size size = wide}) async {
  await pumpApp(tester, hub: _hub(), size: size);
  ProviderScope.containerOf(tester.element(find.byType(MaterialApp)))
      .read(routerProvider)
      .go(path);
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('the_table_shows_use_instances_and_last_seen', (tester) async {
    await _open(tester, '/hosts');
    expect(find.text('23%'), findsOneWidget);
    expect(find.text('50%'), findsOneWidget);
    expect(find.text('91%'), findsOneWidget);
    expect(find.byTooltip('50.0 GiB of 100.0 GiB'), findsOneWidget);
    // Offline: no numbers that may be old.
    expect(find.byType(UsageBar), findsNWidgets(5));
    expect(find.text('—'), findsNWidgets(4));
    expect(find.textContaining('last seen 2 h ago'), findsOneWidget);
    expect(find.text('2'), findsWidgets); // instances on alpha
  });

  for (final (width, columns) in [(949.0, 0), (950.0, 1)]) {
    testWidgets('$columns of Incus, Agent and Arch at $width px', (
      tester,
    ) async {
      await _open(tester, '/hosts', size: Size(width, 900));
      expect(find.text('Agent'), findsNWidgets(columns));
      expect(find.text('Arch'), findsNWidgets(columns));
      expect(find.text('Incus'), findsNWidgets(columns));
      expect(find.text('CPU'), findsOneWidget);
    });
  }

  testWidgets('phone_cards_have_bars', (tester) async {
    await _open(tester, '/hosts', size: narrow);
    Finder bars(String id) =>
        find.descendant(of: _host(id), matching: find.byType(UsageBar));
    expect(bars('h-a'), findsNWidgets(3));
    expect(bars('h-c'), findsNWidgets(2));
    expect(bars('h-b'), findsNothing);
    expect(find.text('91.0 GiB of 100.0 GiB'), findsOneWidget);
    expect(find.textContaining('2 instances'), findsOneWidget);
    expect(find.textContaining('1 instance ·'), findsOneWidget);
  });

  for (final size in [wide, narrow]) {
    testWidgets('overview_has_usage_only_while_online ($size)', (tester) async {
      await _open(tester, '/hosts/h-a', size: size);
      expect(find.text('Usage'), findsOneWidget);
      expect(find.text('CPU'), findsOneWidget);
      expect(find.text('23%'), findsOneWidget);
      expect(find.text('CPU load'), findsOneWidget);
      expect(find.text('0.40'), findsOneWidget);
      await _open(tester, '/hosts/h-b', size: size);
      expect(find.text('Details'), findsOneWidget);
      expect(find.text('Usage'), findsNothing);
      expect(find.text('CPU load'), findsNothing);
    });
  }
}
