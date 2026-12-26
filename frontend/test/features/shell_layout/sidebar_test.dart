import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/core/device_store.dart';
import 'package:incusui/core/usage_bar.dart';
import 'package:incusui/features/shell_layout/widgets/sidebar.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

Finder _in(Finder finder) =>
    find.descendant(of: find.byType(Sidebar), matching: finder);
Finder _key(String key) => _in(find.byKey(ValueKey(key)));
Finder _of(String key, Finder finder) =>
    find.descendant(of: _key(key), matching: finder);

FakeHub _hub(
  List<Map<String, Object?>> hosts, [
  List<Map<String, Object?>> instances = const [],
]) => signedInHub()
  ..reply('GET', '/api/v1/hosts', FakeReply(200, hosts))
  ..reply('GET', '/api/v1/instances', FakeReply(200, instances));

Map<String, Object?> _offline(int seen) => {
  'state': 'offline',
  'last_seen': seen,
};

const _pinWeb1 = '[{"host":"h-a","name":"web1"}]';
const _pins = 'pins:https://hub.test';

void main() {
  testWidgets('pages_say_how_many_run_and_are_online', (tester) async {
    await pumpApp(
      tester,
      hub: _hub(
        [host('h-a', 'alpha'), host('h-b', 'beta', status: _offline(1))],
        [
          instance('h-a', 'alpha', 'web1'),
          instance('h-a', 'alpha', 'db1', status: 'Stopped'),
          // Ran when its host was last heard from.
          instance('h-b', 'beta', 'cache1', stale: true),
        ],
      ),
      choices: MemoryDeviceStore(),
    );
    expect(_of('nav-instances', find.text('1/3')), findsOne);
    expect(_of('nav-hosts', find.text('1/2')), findsOne);
    expect(_of('side-host-h-a', find.text('1 running')), findsOne);
  });

  testWidgets('hosts_show_memory_and_disk', (tester) async {
    final now = DateTime.now().millisecondsSinceEpoch ~/ 1000;
    await pumpApp(
      tester,
      hub: _hub([
        host('h-a', 'alpha', info: hostInfo(memory: 88, disk: 66)),
        host('h-b', 'beta', status: _offline(now - 7200), info: hostInfo()),
        // Online, but its agent has sent nothing yet.
        host('h-c', 'gamma'),
      ]),
      choices: MemoryDeviceStore(),
    );
    expect(_of('side-host-h-a', find.text('Disk 66%')), findsOne);
    final high = _of('side-host-h-a', find.text('Mem 88%'));
    final scheme = Theme.of(tester.element(high)).colorScheme;
    expect(tester.widget<Text>(high).style!.color, scheme.onSurface);
    expect(_of('side-host-h-a', find.byType(UsageBar)), findsNWidgets(2));

    expect(_of('side-host-h-b', find.text('2 h ago')), findsOne);
    expect(_of('side-host-h-b', find.byType(UsageBar)), findsNothing);
    expect(_of('side-host-h-c', find.byType(UsageBar)), findsNothing);
  });

  for (final (count, bars) in [(1, 2), (4, 8), (5, 0)]) {
    testWidgets('$count hosts have $bars bars', (tester) async {
      await pumpApp(
        tester,
        hub: _hub([
          for (var i = 0; i < count; i++)
            host('h-$i', 'host$i', info: hostInfo(memory: 20, disk: 90)),
        ]),
        choices: MemoryDeviceStore(),
      );
      expect(_in(find.byType(UsageBar)), findsNWidgets(bars));
      expect(
        _of('side-host-h-0', find.text('Disk 90%')),
        findsOne, // the higher one when it is a single line
      );
      expect(_in(find.textContaining('Mem')), findsNWidgets(bars ~/ 2));
    });
  }

  testWidgets('the_cpu_comes_first_and_counts_as_the_highest', (tester) async {
    Future<void> show(int count) => pumpApp(
      tester,
      hub: _hub([
        for (var i = 0; i < count; i++)
          host('h-$i', 'host$i', info: hostInfo(cpu: .9, memory: 20, disk: 30)),
      ]),
      choices: MemoryDeviceStore(),
    );
    await show(1);
    expect(_in(find.byType(UsageBar)), findsNWidgets(3));
    double left(String text) => tester.getTopLeft(_in(find.text(text))).dx;
    expect(left('CPU 90%'), lessThan(left('Mem 20%')));
    // None wraps, and the bars are on one line.
    expect(tester.getSize(_in(find.text('Mem 20%'))).height, lessThan(24));
    final bars = _in(find.byType(UsageBar));
    expect({
      for (var i = 0; i < 3; i++) tester.getTopLeft(bars.at(i)).dy,
    }, hasLength(1));
    await show(5);
    expect(_of('side-host-h-0', find.text('CPU 90%')), findsOne);
  });

  testWidgets('usage_is_live_and_goes_with_the_host', (tester) async {
    final events = FakeEvents();
    final hub = _hub([host('h-a', 'alpha', info: hostInfo())]);
    await pumpApp(
      tester,
      hub: hub,
      events: events,
      choices: MemoryDeviceStore(),
    );
    expect(_in(find.text('Mem 50%')), findsOne);
    events.emit({
      'type': 'host.stats',
      'host_id': 'h-a',
      'data': hostInfo(memory: 91),
    });
    await tester.pumpAndSettle();
    expect(_in(find.text('Mem 91%')), findsOne);

    events.emit({
      'type': 'host.status',
      'host_id': 'h-a',
      'status': _offline(1),
    });
    await tester.pumpAndSettle();
    expect(_in(find.byType(UsageBar)), findsNothing);
    // Back, but its agent has sent nothing yet.
    hub.reply('GET', '/api/v1/hosts', FakeReply(200, [host('h-a', 'alpha')]));
    events.emit({
      'type': 'host.status',
      'host_id': 'h-a',
      'status': {'state': 'online'},
    });
    await tester.pumpAndSettle();
    expect(_in(find.byType(UsageBar)), findsNothing);
  });

  testWidgets('a_host_opens_its_page', (tester) async {
    await pumpApp(tester, hub: signedInHub(), choices: MemoryDeviceStore());
    await tester.tap(_key('side-host-h-a'));
    await tester.pumpAndSettle();
    final router = GoRouter.of(tester.element(find.byType(Sidebar)));
    expect(router.state.uri.path, '/hosts/h-a');
    expect(sidebarSelected(tester), 1);
  });

  testWidgets('folded_lists_stay_folded', (tester) async {
    final choices = MemoryDeviceStore();
    await pumpApp(tester, hub: signedInHub(), choices: choices);
    expect(_key('side-host-h-a'), findsOne);
    await tester.tap(_key('fold-hosts'));
    await tester.pumpAndSettle();
    expect(_key('side-host-h-a'), findsNothing);

    await tester.pumpWidget(const SizedBox());
    await pumpApp(tester, hub: signedInHub(), choices: choices);
    expect(_key('side-host-h-a'), findsNothing);
  });

  testWidgets('pins_open_the_instance_and_its_terminal', (tester) async {
    final hub = _hub(
      [host('h-a', 'alpha')],
      [
        instance('h-a', 'alpha', 'web1'),
        instance('h-a', 'alpha', 'db1', status: 'Stopped'),
      ],
    );
    await pumpApp(
      tester,
      hub: hub,
      choices: MemoryDeviceStore({
        _pins: '[{"host":"h-a","name":"web1"},{"host":"h-a","name":"db1"}]',
      }),
    );
    IconButton terminal(String name) =>
        tester.widget(_key('pin-terminal-h-a/$name'));
    expect(terminal('web1').onPressed, isNotNull);
    expect(terminal('db1').onPressed, isNull);
    await tester.tap(_key('pin-terminal-h-a/web1'));
    await tester.pumpAndSettle();
    final router = GoRouter.of(tester.element(find.byType(Sidebar)));
    expect(router.state.uri.toString(), endsWith('/web1?tab=terminal'));
  });

  testWidgets('without_pins_it_says_how', (tester) async {
    await pumpApp(
      tester,
      hub: signedInHub(),
      choices: MemoryDeviceStore({'pins:https://other.test': _pinWeb1}),
    );
    expect(
      _in(find.text('Pin an instance from its menu to keep it here.')),
      findsOne,
    );
  });

  group('a pin', () {
    late MemoryDeviceStore choices;
    late FakeEvents events;
    late FakeHub hub;

    Future<void> start(WidgetTester tester, {String status = 'online'}) async {
      choices = MemoryDeviceStore({_pins: _pinWeb1});
      events = FakeEvents();
      hub = _hub(
        [
          host(
            'h-a',
            'alpha',
            status: status == 'online' ? {'state': status} : _offline(1),
          ),
        ],
        [
          instance('h-a', 'alpha', 'web1', stale: status != 'online'),
          instance('h-a', 'alpha', 'db1'),
        ],
      );
      await pumpApp(tester, hub: hub, events: events, choices: choices);
      expect(_key('pin-h-a/web1'), findsOne);
    }

    Future<void> list(
      WidgetTester tester,
      List<Map<String, Object?>> instances,
    ) async {
      hub.reply('GET', '/api/v1/instances', FakeReply(200, instances));
      events.emit({'type': 'resync'});
      await tester.pumpAndSettle();
    }

    testWidgets('goes with its instance', (tester) async {
      await start(tester);
      await list(tester, [instance('h-a', 'alpha', 'db1')]);
      expect(_key('pin-h-a/web1'), findsNothing);
      expect(choices.values[_pins], '[]');
    });

    testWidgets('stays while its host is offline', (tester) async {
      await start(tester, status: 'offline');
      await list(tester, [instance('h-a', 'alpha', 'db1', stale: true)]);
      expect(choices.values[_pins], _pinWeb1);
    });

    testWidgets('stays while the hub knows no instance of its host', (
      tester,
    ) async {
      await start(tester);
      await list(tester, []);
      expect(choices.values[_pins], _pinWeb1);
      await list(tester, [instance('h-a', 'alpha', 'web1')]);
      expect(_key('pin-h-a/web1'), findsOne);
    });

    testWidgets('stays while an update has it under another name', (
      tester,
    ) async {
      await start(tester);
      await list(tester, [
        {...instance('h-a', 'alpha', 'web1-old'), 'previous_of': 'web1'},
      ]);
      expect(choices.values[_pins], _pinWeb1);
    });

    testWidgets('stays while a restarted hub reads its host again', (
      tester,
    ) async {
      await start(tester);
      await list(tester, []);
      // One event per instance, and web1 isn't the first.
      events.emit({
        'type': 'instance.updated',
        'instance': instance('h-a', 'alpha', 'db1'),
      });
      await tester.pumpAndSettle();
      expect(choices.values[_pins], _pinWeb1);
      events.emit({
        'type': 'instance.updated',
        'instance': instance('h-a', 'alpha', 'web1'),
      });
      await tester.pumpAndSettle();
      expect(_key('pin-h-a/web1'), findsOne);
    });

    testWidgets('goes when its instance is removed', (tester) async {
      await start(tester);
      events.emit({
        'type': 'instance.removed',
        'host_id': 'h-a',
        'name': 'web1',
      });
      await tester.pumpAndSettle();
      expect(choices.values[_pins], '[]');
    });

    testWidgets('goes with its host', (tester) async {
      await start(tester);
      hub.reply('GET', '/api/v1/hosts', FakeReply(200, <Object>[]));
      await list(tester, []);
      expect(choices.values[_pins], '[]');
    });
  });

  testWidgets('storage_and_networks_are_under_hosts', (tester) async {
    await pumpApp(tester, hub: signedInHub());
    double top(String label) => tester.getTopLeft(sidebarPage(label)).dy;
    final tops = [
      for (final label in ['Hosts', 'Storage', 'Networks', 'Dashboard'])
        top(label),
    ];
    expect(tops, [...tops]..sort());
    for (final label in ['Storage', 'Networks']) {
      await tester.tap(sidebarPage(label));
      await tester.pumpAndSettle();
      final router = GoRouter.of(tester.element(find.byType(Sidebar)));
      expect(router.state.uri.path, '/${label.toLowerCase()}');
      expect(sidebarSelected(tester), label == 'Storage' ? 2 : 3);
    }
  });

  testWidgets('the_bottom_bar_has_neither', (tester) async {
    await pumpApp(tester, hub: signedInHub(), size: narrow);
    final bar = find.byType(NavigationBar);
    for (final label in ['Storage', 'Networks']) {
      expect(
        find.descendant(of: bar, matching: find.text(label)),
        findsNothing,
      );
    }
    expect(tester.widget<NavigationBar>(bar).destinations, hasLength(5));
  });

  testWidgets(
    'every_low_window_fits',
    (tester) async {
      for (var height = 300.0; height <= 520; height += 10) {
        await pumpApp(
          tester,
          hub: signedInHub(),
          size: Size(900, height),
          choices: MemoryDeviceStore(),
        );
        expect(tester.takeException(), isNull, reason: '$height');
        await tester.pumpWidget(const SizedBox());
      }
    },
    variant: const TargetPlatformVariant({
      TargetPlatform.linux,
      TargetPlatform.android,
    }),
  );

  testWidgets('large_text_fits_on_a_low_screen', (tester) async {
    tester.platformDispatcher.textScaleFactorTestValue = 1.9;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    await pumpApp(tester, hub: signedInHub(), size: const Size(900, 360));
    expect(tester.takeException(), isNull);
  });

  testWidgets('says_when_the_hub_is_lost', (tester) async {
    final events = FakeEvents();
    await pumpApp(tester, hub: signedInHub(), events: events);
    expect(_in(find.text('Hub connected')), findsOne);
    events.refuse = true;
    await events.drop();
    await deliver(tester);
    expect(_in(find.text('Reconnecting…')), findsOne);
    events.refuse = false;
    await tester.pump(const Duration(seconds: 2));
    await tester.pumpAndSettle();
    expect(_in(find.text('Hub connected')), findsOne);
  });

  for (final size in [
    const Size(840, 360),
    const Size(840, 200),
    const Size(1600, 900),
  ]) {
    testWidgets('long names fit at ${size.width} x ${size.height}', (
      tester,
    ) async {
      final name = 'n' * 63;
      await pumpApp(
        tester,
        hub: _hub(
          [
            host('h-a', name, info: hostInfo(memory: 100, disk: 100)),
            host('h-b', name, status: _offline(1)),
          ],
          [for (var i = 0; i < 120; i++) instance('h-a', name, '$name$i')],
        ),
        size: size,
        choices: MemoryDeviceStore({
          _pins: '[{"host":"h-a","name":"${name}0"}]',
        }),
      );
      expect(tester.takeException(), isNull);
      expect(tester.getSize(find.byType(Sidebar)).width, Sidebar.width);
    });
  }
}
