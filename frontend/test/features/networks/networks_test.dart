import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _list = '/api/v1/hosts/h-a/networks';
const _one = '$_list/incusbr0';
const _storage = '/api/v1/hosts/h-a/storage';

const _accepted = FakeReply(202, {'job_id': 'j1'});

Map<String, Object?> _bridge({
  String? ipv4 = '192.0.2.1/24',
  List<String> instances = const [],
  List<String> profiles = const [],
}) => {
  ...hostNetwork(
    'incusbr0',
    ipv4: ipv4,
    instances: instances,
    profiles: profiles,
  ),
  'other': {'bridge.mtu': '1400'},
};

FakeHub _hub({
  Map<String, Object?>? bridge,
  String? s3Network,
  String s3Address = '192.0.2.1:8555',
}) => signedInHub()
  ..reply(
    'GET',
    _list,
    FakeReply(200, [bridge ?? _bridge(), hostNetwork('br0', managed: false)]),
  )
  ..reply(
    'GET',
    _storage,
    FakeReply(200, {
      ...hostStorage(),
      if (s3Network != null)
        's3': {
          'mode': 'bridge',
          'address': s3Address,
          'network': s3Network,
          'certificate': null,
          'server_name': 'alpha',
        },
    }),
  )
  ..reply('POST', _list, _accepted)
  ..reply('PATCH', _one, _accepted)
  ..reply('DELETE', _one, _accepted);

Future<FakeEvents> _open(
  WidgetTester tester,
  FakeHub hub, {
  Size size = wide,
}) async {
  final events = FakeEvents();
  await pumpApp(tester, hub: hub, events: events, size: size);
  GoRouter.of(tester.element(find.byType(Scaffold).first)).go('/networks');
  await tester.pumpAndSettle();
  return events;
}

Finder _key(String key) => find.byKey(ValueKey(key));

Future<void> _tap(WidgetTester tester, Finder finder) async {
  await tester.ensureVisible(finder);
  await tester.pumpAndSettle();
  await tester.tap(finder);
  await tester.pumpAndSettle();
}

Future<void> _press(WidgetTester tester) async {
  await tester.ensureVisible(_key('confirm'));
  await tester.tap(_key('confirm'));
  await deliver(tester);
  await deliver(tester);
}

Future<void> _type(WidgetTester tester, String key, String text) async {
  await tester.ensureVisible(_key(key));
  await tester.enterText(_key(key), text);
  await tester.pump();
}

Future<void> _menu(WidgetTester tester, String action) async {
  await _tap(tester, _key('more-network:h-a/incusbr0'));
  await _tap(tester, _key('$action-network'));
}

Future<void> _mode(WidgetTester tester, String family, String label) async {
  await _tap(tester, _key('$family-mode'));
  await _tap(tester, find.text(label).last);
}

Future<void> _end(
  WidgetTester tester,
  FakeEvents events,
  String kind, {
  String? failure,
}) async {
  events.emit({
    'type': 'job.updated',
    'job': {
      'id': 'j1',
      'kind': kind,
      'host_id': 'h-a',
      'state': failure == null ? 'success' : 'failure',
      'message': ?failure,
    },
  });
  await tester.pumpAndSettle();
}

Object? _patched(FakeHub hub) => hub.sent('PATCH', _one).single.json;

void main() {
  for (final size in [wide, narrow]) {
    testWidgets('an_edit_sends_the_address_it_has (${size.width})', (
      tester,
    ) async {
      final hub = _hub();
      final events = await _open(tester, hub, size: size);
      await _menu(tester, 'edit');
      await _tap(tester, _key('ipv4-nat'));
      await _press(tester);
      // The family that wasn't touched, and the description, stay.
      expect(_patched(hub), {
        'ipv4': {'address': '192.0.2.1/24', 'nat': false, 'dhcp': true},
      });
      final reads = hub.sent('GET', _list).length;
      // Even if the event of the change gets lost.
      await _end(tester, events, 'network.update');
      expect(find.byType(AlertDialog), findsNothing);
      expect(hub.sent('GET', _list).length, greaterThan(reads));
    });
  }

  testWidgets('auto_only_when_picked', (tester) async {
    final hub = _hub();
    await _open(tester, hub);
    await _menu(tester, 'edit');
    await _mode(tester, 'ipv4', 'Automatic (a new subnet)');
    expect(_key('ipv4-address'), findsNothing);
    expect(find.textContaining('Incus picks a new subnet'), findsOne);
    await _press(tester);
    expect(_patched(hub), {
      'ipv4': {'address': 'auto', 'nat': true, 'dhcp': true},
    });
  });

  testWidgets('saved_unchanged_sends_nothing', (tester) async {
    final hub = _hub();
    await _open(tester, hub);
    await _menu(tester, 'edit');
    await _type(tester, 'ipv4-address', '192.0.2.9/24');
    await _type(tester, 'ipv4-address', '192.0.2.1/24');
    await _press(tester);
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsNothing);
    expect(hub.sent('PATCH', _one), isEmpty);
  });

  testWidgets('only_the_description_and_off', (tester) async {
    final hub = _hub();
    await _open(tester, hub);
    await _menu(tester, 'edit');
    await _type(tester, 'network-description', 'Lab');
    await _press(tester);
    expect(_patched(hub), {'description': 'Lab'});
  });

  testWidgets('ranges_and_plain_mistakes', (tester) async {
    final hub = _hub();
    await _open(tester, hub);
    await _menu(tester, 'edit');
    await _type(tester, 'ipv4-address', '192.0.2.1');
    await _type(tester, 'ipv4-ranges', '192.0.2.100');
    await _press(tester);
    expect(hub.sent('PATCH', _one), isEmpty);
    expect(find.textContaining('with its prefix length'), findsOne);
    expect(find.textContaining('FIRST-LAST'), findsWidgets);
    await _type(tester, 'ipv4-address', '198.51.100.1/24');
    await _type(tester, 'ipv4-ranges', '198.51.100.10-198.51.100.20');
    await _mode(tester, 'ipv6', 'Own address');
    await _type(tester, 'ipv6-address', '2001:db8::1/64');
    await _press(tester);
    expect(_patched(hub), {
      'ipv4': {
        'address': '198.51.100.1/24',
        'nat': true,
        'dhcp': true,
        'ranges': '198.51.100.10-198.51.100.20',
      },
      'ipv6': {'address': '2001:db8::1/64', 'nat': true, 'dhcp': true},
    });
  });

  testWidgets('says_who_uses_it_before_save_and_lists_the_rest', (
    tester,
  ) async {
    await _open(
      tester,
      _hub(
        bridge: _bridge(instances: ['web1', 'db1'], profiles: ['default']),
      ),
      size: narrow,
    );
    await _menu(tester, 'edit');
    expect(
      find.textContaining('Used by web1, db1, profile default.'),
      findsOne,
    );
    expect(find.textContaining('can lose their connection'), findsOne);
    expect(find.textContaining('way in from outside'), findsOne);
    expect(find.text('bridge.mtu'), findsOne);
    expect(find.text('1400'), findsOne);
    expect(find.widgetWithText(TextField, '1400'), findsNothing);
  });

  testWidgets('s3_on_this_bridge_moves_with_the_address', (tester) async {
    await _open(tester, _hub(s3Network: 'incusbr0'));
    await _menu(tester, 'edit');
    expect(find.textContaining('S3 moves'), findsNothing);
    await _tap(tester, _key('ipv4-nat'));
    expect(find.textContaining('S3 moves'), findsNothing);
    await _type(tester, 'ipv4-address', '198.51.100.1/24');
    expect(find.textContaining('S3 moves to the new address'), findsOne);
    await _mode(tester, 'ipv4', 'Off');
    expect(find.textContaining('S3 moves'), findsNothing);
    expect(find.textContaining('S3 is turned off'), findsOne);
  });

  testWidgets('another_prefix_is_no_new_address_for_s3', (tester) async {
    await _open(tester, _hub(s3Network: 'incusbr0'));
    await _menu(tester, 'edit');
    await _type(tester, 'ipv4-address', '192.0.2.1/16');
    expect(find.textContaining('S3 '), findsNothing);
  });

  testWidgets('s3_on_ipv6_is_off_without_a_host_part', (tester) async {
    await _open(
      tester,
      _hub(
        bridge: hostNetwork(
          'incusbr0',
          ipv4: '192.0.2.1/24',
          ipv6: '2001:db8::1/64',
        ),
        s3Network: 'incusbr0',
        s3Address: '[2001:db8::1]:8555',
      ),
    );
    await _menu(tester, 'edit');
    await _type(tester, 'ipv6-address', '2001:db8:1::/64');
    expect(find.textContaining('S3 moves'), findsNothing);
    expect(find.textContaining('S3 is turned off'), findsOne);
    await _type(tester, 'ipv6-address', '2001:db8:1::5/64');
    expect(find.textContaining('S3 moves to the new address'), findsOne);
    await _type(tester, 'ipv6-address', '2001:DB8:0::1/48');
    expect(find.textContaining('S3 '), findsNothing);
  });

  testWidgets('says_that_s3_could_not_be_read', (tester) async {
    final hub = _hub()
      ..reply('GET', _storage, FakeReply.error(500, 'internal', 'no'));
    await _open(tester, hub);
    await _menu(tester, 'edit');
    expect(find.textContaining("S3's state"), findsNothing);
    await _type(tester, 'ipv4-address', '198.51.100.1/24');
    expect(find.textContaining("S3's state couldn't be read"), findsOne);
    await _tap(tester, find.text('Cancel'));
    await _menu(tester, 'delete');
    expect(find.textContaining("S3's state couldn't be read"), findsOne);
  });

  testWidgets('says_that_s3_is_still_being_read', (tester) async {
    final hub = _hub()..hold('GET', _storage, Completer<void>().future);
    await _open(tester, hub);
    await _menu(tester, 'delete');
    expect(find.textContaining("S3's state is still being read"), findsOne);
  });

  testWidgets('turning_a_family_off_sends_none', (tester) async {
    final hub = _hub();
    await _open(tester, hub);
    await _menu(tester, 'edit');
    await _mode(tester, 'ipv4', 'Off');
    await _press(tester);
    expect(_patched(hub), {
      'ipv4': {'address': 'none', 'nat': true, 'dhcp': true},
    });
  });

  testWidgets('clearing_a_range_leaves_it_out', (tester) async {
    final bridge = _bridge();
    final hub = _hub(
      bridge: {
        ...bridge,
        'ipv4': {
          ...bridge['ipv4']! as Map<String, Object?>,
          'ranges': '192.0.2.10-192.0.2.20',
        },
      },
    );
    await _open(tester, hub);
    await _menu(tester, 'edit');
    await _type(tester, 'ipv4-ranges', '');
    await _press(tester);
    expect(_patched(hub), {
      'ipv4': {'address': '192.0.2.1/24', 'nat': true, 'dhcp': true},
    });
  });

  testWidgets('not_saved_over_a_change_made_meanwhile', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    await _menu(tester, 'edit');
    await _tap(tester, _key('ipv4-nat'));
    hub.reply('GET', _list, FakeReply(200, [_bridge(ipv4: '203.0.113.1/24')]));
    events.emit({'type': 'networks.changed', 'host_id': 'h-a'});
    await tester.pumpAndSettle();
    await _press(tester);
    expect(hub.sent('PATCH', _one), isEmpty);
    expect(find.textContaining('changed meanwhile'), findsOne);
  });

  testWidgets('an_unmanaged_one_has_no_buttons', (tester) async {
    await _open(tester, _hub(), size: narrow);
    expect(find.text('Not managed by Incus'), findsOne);
    expect(_key('more-network:h-a/br0'), findsNothing);
    expect(_key('more-network:h-a/incusbr0'), findsOne);
  });

  testWidgets('delete_is_off_while_used', (tester) async {
    await _open(tester, _hub(bridge: _bridge(profiles: ['default'])));
    await _tap(tester, _key('more-network:h-a/incusbr0'));
    final item = tester.widget<PopupMenuItem<Object?>>(_key('delete-network'));
    expect(item.enabled, isFalse);
    expect(find.text('Used by profile default'), findsOne);
  });

  testWidgets('delete_asks_for_the_name', (tester) async {
    final hub = _hub(s3Network: 'incusbr0');
    final events = await _open(tester, hub);
    await _menu(tester, 'delete');
    expect(find.textContaining('S3 is on this bridge'), findsOne);
    expect(tester.widget<FilledButton>(_key('confirm')).onPressed, isNull);
    await tester.enterText(
      find.widgetWithText(TextField, 'Type incusbr0 to confirm'),
      'incusbr0',
    );
    await tester.pump();
    await _press(tester);
    expect(hub.sent('DELETE', _one), hasLength(1));
    const why =
        'the bridge is busy, and S3 is off: turn it on again under Storage';
    await _end(tester, events, 'network.delete', failure: why);
    expect(find.textContaining(why), findsOne);
    await tester.pump(const Duration(minutes: 2));
    await tester.pumpAndSettle();
    expect(find.textContaining(why), findsOne);
  });

  testWidgets('create_a_bridge', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub, size: narrow);
    await _tap(tester, _key('create-network'));
    await _type(tester, 'network-name', '1x');
    await _press(tester);
    expect(hub.sent('POST', _list), isEmpty);
    expect(find.textContaining('2 to 15'), findsOne);
    await _type(tester, 'network-name', 'lab');
    await _mode(tester, 'ipv6', 'Off');
    await _press(tester);
    expect(hub.sent('POST', _list).single.json, {
      'name': 'lab',
      'ipv4': {'address': 'auto', 'nat': true, 'dhcp': true},
      'ipv6': {'address': 'none', 'nat': true, 'dhcp': true},
    });
    await _end(tester, events, 'network.create');
    expect(find.byType(AlertDialog), findsNothing);
  });

  testWidgets('a_long_failure_is_whole_in_the_phones_tasks', (tester) async {
    const why =
        "The network wasn't changed: no reply from the agent, and S3 may be "
        'off: look under Storage';
    final hub = _hub()
      ..reply(
        'GET',
        '/api/v1/tasks',
        const FakeReply(200, {
          'tasks': [
            {
              'id': 'j9',
              'kind': 'network.update',
              'host_id': 'h-a',
              'host_name': 'alpha',
              'target': 'incusbr0',
              'state': 'failure',
              'message': why,
              'started_at': 1797742800,
              'finished_at': 1797742801,
            },
          ],
        }),
      );
    await _open(tester, hub, size: narrow);
    await _tap(tester, _key('tasks'));
    final message = find.descendant(
      of: _key('task:j9'),
      matching: find.textContaining(why),
    );
    expect(tester.widget<Text>(message).maxLines, isNull);
  });
}
