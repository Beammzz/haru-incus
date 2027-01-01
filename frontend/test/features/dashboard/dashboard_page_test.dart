import 'dart:ui' show PointerDeviceKind;

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/dashboard/widgets/dashboard_page.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _path = '/api/v1/metrics/hosts';

Finder _chart(String measure, String host) =>
    find.byKey(ValueKey('chart-$measure-$host'));

/// A hub whose hosts used [history] in every range but Live, which has [live].
FakeHub _hub(
  List<Map<String, Object?>> hosts, {
  required List<Map<String, Object?>> history,
  List<Map<String, Object?>>? live,
}) => signedInHub()
  ..reply('GET', '/api/v1/hosts', FakeReply(200, hosts))
  ..on(
    'GET',
    _path,
    (request) => FakeReply(
      200,
      metricsHistory(
        '${request.query['range']}'.contains('live')
            ? live ?? history
            : history,
      ),
    ),
  );

Future<void> _open(WidgetTester tester, FakeHub hub, {Size size = wide}) async {
  await pumpApp(tester, hub: hub, size: size);
  await tester.tap(
    size == narrow
        ? find.descendant(
            of: find.byType(NavigationBar),
            matching: find.text('Dashboard'),
          )
        : sidebarPage('Dashboard'),
  );
  await tester.pumpAndSettle();
}

/// How often the hub was asked for [range].
int _asked(FakeHub hub, String range) => hub.requests
    .where((r) => r.path == _path && '${r.query['range']}' == range)
    .length;

final _two = [
  host('h-a', 'alpha', info: hostInfo(cpu: .2)),
  host('h-b', 'beta', info: hostInfo(cpu: .3)),
];

void main() {
  testWidgets('dashboard_is_in_the_centre_of_the_bottom_bar', (tester) async {
    await _open(tester, _hub(_two, history: []), size: narrow);
    final bar = tester.widget<NavigationBar>(find.byType(NavigationBar));
    expect(bar.selectedIndex, 2);
    expect(bar.destinations, hasLength(5));
    expect(find.byType(DashboardPage), findsOneWidget);
  });

  testWidgets('graphs_and_values_of_now', (tester) async {
    final hub = _hub(
      [
        ..._two,
        host(
          'h-c',
          'gamma',
          status: {'state': 'offline', 'last_seen': fiveMinutesAgo()},
        ),
        host('h-d', 'delta', status: {'state': 'pending'}),
      ],
      history: [
        hostHistory(
          'h-a',
          4,
          cpu: [.1, null, .3, .2],
          memory: [.5, .5, .5, .5],
          net: [3e6, 1e6, 1e6, 1e6],
        ),
        hostHistory('h-b', 4),
        hostHistory('h-c', 4, cpu: [.4, .4, null, null]),
      ],
      live: [
        hostHistory('h-a', 3, cpu: [.1, .1, .23], net: [1, 1, 2097152]),
        // An agent that doesn't send its network yet.
        hostHistory('h-b', 3, cpu: [.7, .8, null], memory: [.4, .4, .4]),
        hostHistory('h-c', 3, cpu: [.4, .4, null]),
      ],
    );
    await _open(tester, hub);
    expect(_chart('cpu', 'h-a'), findsOneWidget);
    expect(find.text('23%'), findsOneWidget);
    expect(find.text('2.0 MiB/s'), findsOneWidget);
    expect(find.text('80%'), findsOneWidget);
    expect(find.text('0 to 5.0 MiB/s'), findsOneWidget);
    expect(find.text('Update the agent to see this.'), findsOneWidget);
    expect(find.text('Offline'), findsNWidgets(3));
    expect(find.text('delta'), findsNothing);
    expect(
      tester.getSemantics(_chart('cpu', 'h-a')).label,
      'CPU of alpha: on average 20%, at most 30%',
    );
  });

  testWidgets('a_battery_is_shown_for_the_hosts_that_have_one', (tester) async {
    final phone = host(
      'h-b',
      'beta',
      info: {
        ...hostInfo(cpu: .3),
        'battery_percent': 81.6,
        'battery_status': 'Discharging',
      },
    );
    final history = [
      hostHistory('h-a', 2, cpu: [.1, .1]),
      hostHistory('h-b', 2, battery: [.9, .8]),
    ];
    await _open(tester, _hub([_two.first, phone], history: history));
    expect(_chart('battery', 'h-b'), findsOneWidget);
    expect(_chart('battery', 'h-a'), findsNothing);
    expect(find.text('82% · Discharging'), findsWidgets);
  });

  testWidgets('without_a_battery_there_is_no_graph_of_one', (tester) async {
    final history = [
      hostHistory('h-a', 2, cpu: [.1, .1]),
      hostHistory('h-b', 2),
    ];
    await _open(tester, _hub(_two, history: history));
    expect(_chart('cpu', 'h-a'), findsOneWidget);
    expect(find.text('Battery'), findsNothing);
  });

  testWidgets('pointing_shows_one_time_in_every_graph', (tester) async {
    final hub = _hub(
      _two,
      history: [
        hostHistory(
          'h-a',
          5,
          cpu: [.1, .2, .3, .4, .5],
          cpuMax: [1, 1, 1, 1, 1],
        ),
        hostHistory('h-b', 5, cpu: [.6, null, .7, .8, .9]),
      ],
      live: [
        hostHistory('h-a', 1, cpu: [.11]),
        hostHistory('h-b', 1, cpu: [.12]),
      ],
    );
    await _open(tester, hub);
    expect(find.text('11%'), findsOneWidget);
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: Offset.zero);
    addTearDown(mouse.removePointer);
    await mouse.moveTo(tester.getCenter(_chart('cpu', 'h-a')));
    await tester.pump();
    expect(find.text('30%, max 100%'), findsOneWidget);
    expect(find.text('70%'), findsOneWidget);
    expect(find.text('11%'), findsNothing);

    await mouse.moveTo(Offset.zero);
    await tester.pump();
    expect(find.text('11%'), findsOneWidget);

    // The keys do the same.
    Focus.of(tester.element(_chart('cpu', 'h-a'))).requestFocus();
    await tester.pump();
    for (var i = 0; i < 4; i++) {
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
    }
    await tester.pump();
    expect(find.text('20%, max 100%'), findsOneWidget);
    expect(find.text('No data'), findsWidgets);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(find.text('11%'), findsOneWidget);
  });

  testWidgets('a_finger_shows_it_while_it_drags', (tester) async {
    final hub = _hub(
      _two,
      history: [
        hostHistory('h-a', 3, cpu: [.1, .2, .3]),
        hostHistory('h-b', 3),
      ],
      live: [
        hostHistory('h-a', 1, cpu: [.11]),
        hostHistory('h-b', 1),
      ],
    );
    await _open(tester, hub, size: narrow);
    await tester.ensureVisible(_chart('cpu', 'h-a'));
    await tester.pumpAndSettle();
    final box = tester.getRect(_chart('cpu', 'h-a'));
    final finger = await tester.startGesture(box.centerLeft);
    await finger.moveBy(const Offset(30, 0));
    await finger.moveTo(box.center);
    await tester.pump();
    expect(find.text('20%'), findsOneWidget);
    await finger.up();
    await tester.pump();
    expect(find.text('11%'), findsOneWidget);
  });

  testWidgets('ranges_go_as_far_as_the_history_is_kept', (tester) async {
    final hub = _hub(_two, history: []);
    await _open(tester, hub);
    expect(find.text('30 d'), findsOneWidget);
    expect(find.text('90 d'), findsNothing);
    expect(_asked(hub, '7d'), 0);
    await tester.tap(find.text('7 d'));
    await tester.pumpAndSettle();
    expect(_asked(hub, '7d'), 1);

    // It is the same after a look at another page.
    await tester.tap(sidebarPage('Hosts'));
    await tester.pumpAndSettle();
    await tester.tap(sidebarPage('Dashboard'));
    await tester.pumpAndSettle();
    expect(_asked(hub, '7d'), 2);
  });

  testWidgets('reads_again_only_while_it_is_seen', (tester) async {
    final hub = _hub(_two, history: []);
    await _open(tester, hub);
    await tester.tap(find.text('1 h'));
    await tester.pumpAndSettle();
    final (live, hour) = (_asked(hub, 'live'), _asked(hub, '1h'));
    await tester.pump(const Duration(seconds: 30));
    await tester.pump(const Duration(seconds: 30));
    await tester.pumpAndSettle();
    expect(_asked(hub, 'live'), greaterThan(live));
    expect(_asked(hub, '1h'), hour + 1);

    final binding = tester.binding
      ..handleAppLifecycleStateChanged(AppLifecycleState.inactive)
      ..handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    final before = hub.requests.length;
    await tester.pump(const Duration(minutes: 2));
    expect(hub.requests, hasLength(before));
    binding
      ..handleAppLifecycleStateChanged(AppLifecycleState.inactive)
      ..handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpAndSettle();
    expect(_asked(hub, '1h'), hour + 2);
  });

  testWidgets('goes_on_beside_the_window_in_use', (tester) async {
    final hub = _hub(_two, history: []);
    await _open(tester, hub);
    final before = _asked(hub, 'live');
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    await tester.pump(const Duration(seconds: 30));
    expect(_asked(hub, 'live'), greaterThan(before));
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpAndSettle();
  });

  for (final list in ['instances', 'updates', null]) {
    testWidgets('all_clear_only_if_everything_was_read ($list)', (
      tester,
    ) async {
      final hub = _hub([_two.first], history: []);
      if (list != null) {
        hub.reply(
          'GET',
          '/api/v1/$list',
          FakeReply.error(500, 'internal', 'broken'),
        );
      }
      await _open(tester, hub);
      final ok = list == null;
      expect(
        find.text('Nothing needs attention'),
        ok ? findsOne : findsNothing,
      );
      expect(
        find.textContaining("Couldn't check everything"),
        ok ? findsNothing : findsOne,
      );
    });
  }

  testWidgets('old_values_are_not_those_of_now', (tester) async {
    final hub =
        _hub(
          [_two.first],
          history: [
            hostHistory('h-a', 2, cpu: [.1, .3]),
          ],
          live: [
            hostHistory('h-a', 1, cpu: [.42]),
          ],
        )..reply(
          'GET',
          '/api/v1/metrics/instances',
          const FakeReply(200, [
            {
              'host_id': 'h-a',
              'name': 'web',
              'cpu': .77,
              'memory_used': 1,
              'memory_total': null,
            },
          ]),
        );
    await _open(tester, hub);
    expect(find.text('42%'), findsOne);
    expect(find.text('77%'), findsOne);
    final failed = FakeReply.error(500, 'internal', 'broken');
    hub
      ..on('GET', _path, (_) => failed)
      ..reply('GET', '/api/v1/metrics/instances', failed);
    await tester.pump(const Duration(seconds: 15));
    await tester.pump(const Duration(seconds: 15));
    await tester.pumpAndSettle();
    expect(find.text('42%'), findsNothing);
    expect(find.text('77%'), findsNothing);
    expect(find.textContaining("Couldn't load usage"), findsWidgets);
  });

  testWidgets('a_range_that_is_no_longer_kept_gives_way', (tester) async {
    final hub = _hub(_two, history: []);
    await _open(tester, hub);
    await tester.tap(find.text('30 d'));
    await tester.pumpAndSettle();
    await tester.tap(sidebarPage('Hosts'));
    await tester.pumpAndSettle();
    hub.reply(
      'GET',
      '/api/v1/settings/metrics',
      FakeReply(200, metricsSettings(keepDays: 7)),
    );
    await tester.tap(sidebarPage('Dashboard'));
    await tester.pumpAndSettle();
    expect(find.text('30 d'), findsNothing);
    expect(_asked(hub, '7d'), 1);
  });

  testWidgets('the_table_has_the_numbers', (tester) async {
    final hub = _hub(
      [_two.first],
      history: [
        hostHistory('h-a', 2, cpu: [.1, .3], cpuMax: [.1, .97]),
      ],
      live: [
        hostHistory('h-a', 1, cpu: [.11]),
      ],
    );
    await _open(tester, hub);
    await tester.tap(find.byKey(const ValueKey('dashboard-table')));
    await tester.pumpAndSettle();
    expect(_chart('cpu', 'h-a'), findsNothing);
    for (final text in ['11%', '20%', '97%']) {
      expect(find.text(text), findsOneWidget);
    }
  });

  testWidgets('the_busiest_four_of_many_hosts', (tester) async {
    final hosts = [
      for (var i = 0; i < 6; i++)
        host('h-$i', 'host-$i', info: hostInfo(cpu: (6 - i) / 10, memory: 1)),
    ];
    await _open(tester, _hub(hosts, history: []));
    // Once per box of graphs.
    expect(find.text('host-3'), findsNWidgets(3));
    expect(find.text('host-4'), findsNothing);
    final all = find.byKey(const ValueKey('dashboard-all'));
    await tester.ensureVisible(all);
    await tester.pumpAndSettle();
    await tester.tap(all);
    await tester.pumpAndSettle();
    expect(find.text('host-5'), findsNWidgets(3));
    expect(find.text('Show the 4 busiest hosts'), findsOneWidget);
  });

  testWidgets('top_instances_by_cpu_or_memory', (tester) async {
    final hub = _hub(_two, history: [])
      ..reply(
        'GET',
        '/api/v1/metrics/instances',
        FakeReply(200, [
          for (final (name, cpu, memory) in [
            ('web', .34, 1 << 20),
            ('db', .12, 3 << 20),
            ('new', null, 2 << 20),
          ])
            {
              'host_id': 'h-a',
              'name': name,
              'cpu': cpu,
              'memory_used': memory,
              'memory_total': null,
            },
        ]),
      );
    await _open(tester, hub);
    double y(String name) =>
        tester.getTopLeft(find.byKey(ValueKey('top-h-a/$name'))).dy;
    expect(y('web'), lessThan(y('db')));
    expect(find.byKey(const ValueKey('top-h-a/new')), findsNothing);
    await tester.tap(
      find.descendant(
        of: find.byType(SegmentedButton<bool>),
        matching: find.text('Memory'),
      ),
    );
    await tester.pumpAndSettle();
    expect(y('db'), lessThan(y('new')));
    expect(y('new'), lessThan(y('web')));
    expect(find.text('3.0 MiB'), findsOneWidget);
  });

  testWidgets('attention_leads_to_its_page', (tester) async {
    await _open(
      tester,
      _hub([host('h-a', 'alpha', info: hostInfo(memory: 91))], history: []),
    );
    await tester.tap(find.text('Memory 91%'));
    await tester.pumpAndSettle();
    expect(find.byType(DashboardPage), findsNothing);
    expect(find.text('alpha'), findsOneWidget);
  });

  testWidgets('an_older_hub_is_said', (tester) async {
    await _open(
      tester,
      signedInHub()..reply(
        'GET',
        _path,
        FakeReply.error(404, 'not_found', 'no such endpoint'),
      ),
    );
    expect(find.textContaining('older than the app'), findsOneWidget);
  });
}
