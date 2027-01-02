import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/core/device_store.dart';
import 'package:incusui/features/instances/data/instance_op.dart';
import 'package:incusui/features/instances/providers/instance_actions.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const web = '/api/v1/hosts/h-a/instances/web1';
const db = '/api/v1/hosts/h-a/instances/db1';

final web1 = instance('h-a', 'alpha', 'web1', ipv4: ['192.0.2.10']);
final db1 = instance('h-a', 'alpha', 'db1', status: 'Stopped', kind: 'vm');

FakeHub detailHub({bool ephemeral = false}) => signedInHub()
  ..reply(
    'GET',
    web,
    FakeReply(200, instanceDetail(web1, ephemeral: ephemeral)),
  )
  ..reply('GET', db, FakeReply(200, instanceDetail(db1)));

Finder key(String value) => find.byKey(ValueKey(value));

Future<void> open(WidgetTester tester, String instanceKey) async {
  await tester.tap(key('open:$instanceKey'));
  await tester.pumpAndSettle();
}

Map<String, Object?> changed(String name) => {
  'type': 'instance.changed',
  'host_id': 'h-a',
  'name': name,
};

Map<String, Object?> hostStatus(String state) => {
  'type': 'host.status',
  'host_id': 'h-a',
  'status': {
    'state': state,
    if (state == 'offline') 'last_seen': fiveMinutesAgo(),
  },
};

Map<String, Object?> job(String id, String state) => {
  'type': 'job.updated',
  'job': {'id': id, 'kind': 'x', 'host_id': 'h-a', 'state': state},
};

bool enabled(WidgetTester tester, String value) =>
    switch (tester.widget(key(value))) {
      final ButtonStyleButton button => button.onPressed != null,
      final IconButton button => button.onPressed != null,
      final PopupMenuItem<VoidCallback> item => item.enabled,
      final other => throw StateError('$other'),
    };

/// Opens the menu of the instance in [value], `<op>:<host>/<name>`.
Future<void> openMenu(WidgetTester tester, String value) async {
  await tester.tap(key('more:${value.substring(value.indexOf(':') + 1)}'));
  await tester.pumpAndSettle();
}

Future<void> tapMenu(WidgetTester tester, String value) async {
  await openMenu(tester, value);
  await tester.tap(key(value));
}

void main() {
  for (final (label, size) in [('wide', wide), ('narrow', narrow)]) {
    testWidgets('tapping_a_row_opens_the_detail ($label)', (tester) async {
      final hub = detailHub();
      await pumpApp(tester, hub: hub, size: size);
      await open(tester, 'h-a/web1');
      expect(hub.sent('GET', web), hasLength(1));
      expect(find.text('web1'), findsOneWidget);
      expect(find.textContaining('alpha'), findsOneWidget);
      expect(find.text('512.0 MiB of 1.0 GiB'), findsOneWidget);
      // No limit known: the amount without a bar.
      expect(find.text('256.0 MiB'), findsOneWidget);
      expect(find.text('192.0.2.10'), findsOneWidget);
      expect(tester.takeException(), isNull);

      await tester.tap(key('back'));
      await tester.pumpAndSettle();
      expect(key('open:h-a/web1'), findsOneWidget);
    });
  }

  testWidgets('devices_of_an_older_hub', (tester) async {
    // It doesn't say which profile one is from.
    final hub = detailHub()
      ..reply(
        'GET',
        web,
        FakeReply(200, {
          ...instanceDetail(web1),
          'devices': [
            {
              'name': 'media',
              'props': [
                {'key': 'type', 'value': 'disk'},
                {'key': 'source', 'value': 'media'},
                {'key': 'pool', 'value': 'default'},
                {'key': 'path', 'value': '/media'},
              ],
            },
          ],
        }),
      );
    await pumpApp(tester, hub: hub);
    await open(tester, 'h-a/web1');
    expect(find.text('512.0 MiB of 1.0 GiB'), findsOneWidget);
    expect(find.textContaining('/media'), findsOneWidget);
    expect(find.textContaining('from profile'), findsNothing);
  });

  testWidgets('detail_highlights_instances_in_the_sidebar', (tester) async {
    await pumpApp(tester, hub: detailHub());
    await open(tester, 'h-a/web1');
    expect(sidebarSelected(tester), 0);
  });

  testWidgets('deep_link_opens_the_page', (tester) async {
    final hub = detailHub();
    await pumpApp(tester, hub: hub);
    GoRouter.of(tester.element(key('open:h-a/web1')))
        .go('/hosts/h-a/instances/web1?tab=nonsense');
    await tester.pumpAndSettle();
    expect(hub.sent('GET', web), hasLength(1));
    expect(find.text('512.0 MiB of 1.0 GiB'), findsOneWidget);
  });

  testWidgets('changed_event_reads_the_detail_again', (tester) async {
    final hub = detailHub();
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await open(tester, 'h-a/web1');
    events.emit(changed('db1'));
    await deliver(tester);
    expect(hub.sent('GET', web), hasLength(1));
    events.emit(changed('web1'));
    await deliver(tester);
    expect(hub.sent('GET', web), hasLength(2));
    events.emit({'type': 'resync'});
    await deliver(tester);
    expect(hub.sent('GET', web), hasLength(3));
  });

  testWidgets('event_burst_makes_one_more_request', (tester) async {
    final hub = detailHub();
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await open(tester, 'h-a/web1');
    for (var i = 0; i < 10; i++) {
      events.emit(changed('web1'));
    }
    await tester.pump(const Duration(milliseconds: 50));
    // One that was running, and one for everything asked meanwhile.
    expect(hub.sent('GET', web).length, inInclusiveRange(2, 3));
  });

  testWidgets('overview_polls_while_running', (tester) async {
    final hub = detailHub();
    var polls = 0;
    hub.on('GET', web, (_) {
      polls++;
      return FakeReply(
        200,
        // Half a CPU: 2.5 s of CPU time every 5 s.
        instanceDetail(
          web1,
          cpuNs: polls * 2500000000,
          sampledAtMs: polls * 5000,
        ),
      );
    });
    await pumpApp(tester, hub: hub);
    await open(tester, 'h-a/web1');
    expect(polls, 1);
    await tester.pump(const Duration(seconds: 5));
    await tester.pumpAndSettle();
    expect(polls, 2);
    expect(find.text('50%'), findsOneWidget);

    await tester.tap(key('back'));
    await tester.pumpAndSettle();
    await tester.pump(const Duration(seconds: 20));
    expect(polls, 2);
  });

  testWidgets('a stopped instance is not polled', (tester) async {
    final hub = detailHub();
    await pumpApp(tester, hub: hub);
    await open(tester, 'h-a/db1');
    await tester.pump(const Duration(seconds: 20));
    expect(hub.sent('GET', db), hasLength(1));
    expect(find.text('CPU'), findsNothing);
    expect(find.text('512.0 MiB of 1.0 GiB'), findsOneWidget);
  });

  testWidgets('beside the window in use it is polled', (tester) async {
    final hub = detailHub();
    await pumpApp(tester, hub: hub);
    await open(tester, 'h-a/web1');
    // What a browser says when another window has the focus.
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    await tester.pump(const Duration(seconds: 5));
    expect(hub.sent('GET', web), hasLength(2));
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
  });

  testWidgets('in the background nothing is polled', (tester) async {
    final hub = detailHub();
    await pumpApp(tester, hub: hub);
    await open(tester, 'h-a/web1');
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    await tester.pump(const Duration(seconds: 20));
    expect(hub.sent('GET', web), hasLength(1));
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump(const Duration(seconds: 5));
    expect(hub.sent('GET', web), hasLength(2));
  });

  testWidgets('host_going_offline_keeps_the_data_and_disables_buttons', (
    tester,
  ) async {
    final hub = detailHub();
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await open(tester, 'h-a/web1');
    expect(enabled(tester, 'stop:h-a/web1'), isTrue);

    hub.reply('GET', web, FakeReply.error(409, 'host_offline', 'offline'));
    events.emit(hostStatus('offline'));
    await deliver(tester);
    await tester.pump(const Duration(seconds: 20));
    expect(hub.sent('GET', web), hasLength(1));
    expect(find.text('512.0 MiB of 1.0 GiB'), findsOneWidget);
    expect(find.textContaining('Out of date'), findsOneWidget);
    await openMenu(tester, 'more:h-a/web1');
    for (final op in ['stop', 'restart', 'forceStop', 'delete']) {
      expect(enabled(tester, '$op:h-a/web1'), isFalse, reason: op);
    }
    await tester.tapAt(Offset.zero);
    await tester.pumpAndSettle();

    hub.reply('GET', web, FakeReply(200, instanceDetail(web1)));
    events.emit(hostStatus('online'));
    await deliver(tester);
    await deliver(tester);
    expect(hub.sent('GET', web), hasLength(2));
    expect(find.textContaining('Out of date'), findsNothing);
    expect(enabled(tester, 'stop:h-a/web1'), isTrue);
  });

  testWidgets('an offline host still shows what the list knows', (
    tester,
  ) async {
    final hub = detailHub()
      ..reply(
        'GET',
        '/api/v1/hosts/h-b/instances/cache1',
        FakeReply.error(409, 'host_offline', 'offline'),
      );
    await pumpApp(tester, hub: hub);
    await open(tester, 'h-b/cache1');
    expect(find.text('cache1'), findsOneWidget);
    expect(find.textContaining('last seen'), findsOneWidget);
    expect(find.text('Details need the host online.'), findsOneWidget);
  });

  testWidgets('a failed read shows why and heals', (tester) async {
    final hub = detailHub()
      ..reply('GET', web, FakeReply.error(502, 'incus_error', 'disk on fire'));
    await pumpApp(tester, hub: hub);
    await open(tester, 'h-a/web1');
    expect(find.textContaining('disk on fire'), findsOneWidget);
    hub.reply('GET', web, FakeReply(200, instanceDetail(web1)));
    await tester.pump(const Duration(seconds: 5));
    await tester.pumpAndSettle();
    expect(find.textContaining('disk on fire'), findsNothing);
    expect(find.text('512.0 MiB of 1.0 GiB'), findsOneWidget);
  });

  testWidgets('removed_elsewhere_shows_gone', (tester) async {
    final hub = detailHub();
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await open(tester, 'h-a/web1');
    hub.reply('GET', web, FakeReply.error(404, 'not_found', 'no such'));
    events.emit({'type': 'instance.removed', 'host_id': 'h-a', 'name': 'web1'});
    await deliver(tester);
    expect(find.text('This instance no longer exists.'), findsOneWidget);
    events.emit(changed('web1'));
    await tester.pump(const Duration(seconds: 10));
    expect(hub.sent('GET', web), hasLength(1));
    await tester.tap(find.text('Back to instances'));
    await tester.pumpAndSettle();
    expect(key('open:h-a/db1'), findsOneWidget);
  });

  // During a swap the name is missing for some seconds, too short for the
  // list to notice.
  testWidgets('page_comes_back_after_a_swap', (tester) async {
    final hub = detailHub();
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await open(tester, 'h-a/web1');
    hub.reply('GET', web, FakeReply.error(404, 'not_found', 'no such'));
    events.emit(changed('web1'));
    await deliver(tester);
    expect(find.text('This instance no longer exists.'), findsOneWidget);
    // Another failure says nothing about whether it is there.
    hub.reply('GET', web, FakeReply.error(504, 'timeout', 'too slow'));
    events.emit(changed('web1'));
    await deliver(tester);
    expect(find.text('This instance no longer exists.'), findsNothing);
    expect(find.text('too slow'), findsOneWidget);
    hub.reply('GET', web, FakeReply(200, instanceDetail(web1)));
    await tester.tap(find.text('Try again'));
    await tester.pumpAndSettle();
    expect(find.text('This instance no longer exists.'), findsNothing);
    expect(find.text('512.0 MiB of 1.0 GiB'), findsOneWidget);
    expect(hub.sent('GET', web), hasLength(4));
  });

  // The `instance.updated` that says it is back can get lost with the socket.
  testWidgets('a removed one that is back shows after a resync', (
    tester,
  ) async {
    final hub = detailHub();
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await open(tester, 'h-a/web1');
    events.emit({'type': 'instance.removed', 'host_id': 'h-a', 'name': 'web1'});
    await deliver(tester);
    expect(find.text('This instance no longer exists.'), findsOneWidget);
    events.emit({'type': 'resync'});
    await tester.pumpAndSettle();
    expect(find.text('This instance no longer exists.'), findsNothing);
    expect(find.text('512.0 MiB of 1.0 GiB'), findsOneWidget);

    // One that is really gone still says so.
    events.emit({'type': 'instance.removed', 'host_id': 'h-a', 'name': 'web1'});
    hub.reply('GET', web, FakeReply.error(404, 'not_found', 'no such'));
    events.emit({'type': 'resync'});
    await tester.pumpAndSettle();
    expect(find.text('This instance no longer exists.'), findsOneWidget);
  });

  testWidgets('delete_needs_the_name_typed', (tester) async {
    final hub = detailHub()
      ..reply('DELETE', db, const FakeReply(202, {'job_id': 'd1'}));
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await open(tester, 'h-a/db1');
    await tapMenu(tester, 'delete:h-a/db1');
    await tester.pumpAndSettle();
    expect(
      find.textContaining('This deletes db1 and its snapshots.'),
      findsOneWidget,
    );
    expect(find.textContaining('force-stopped first'), findsNothing);
    FilledButton confirm() => tester.widget(key('confirm'));
    expect(confirm().onPressed, isNull);
    await tester.enterText(find.byType(TextField), 'db');
    await tester.pump();
    expect(confirm().onPressed, isNull);
    await tester.enterText(find.byType(TextField), 'db1');
    await tester.pump();
    await tester.tap(key('confirm'));
    await tester.pump(const Duration(milliseconds: 500));
    expect(hub.sent('DELETE', db), hasLength(1));
    events.emit(job('d1', 'success'));
    await deliver(tester);
    await tester.pumpAndSettle();
    expect(key('open:h-a/web1'), findsOneWidget);
  });

  testWidgets('a failed delete stays on the page', (tester) async {
    final hub = detailHub()
      ..reply('DELETE', db, FakeReply.error(409, 'host_offline', 'went away'));
    await pumpApp(tester, hub: hub);
    await open(tester, 'h-a/db1');
    await tapMenu(tester, 'delete:h-a/db1');
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), 'db1');
    await tester.pump();
    await tester.tap(key('confirm'));
    await tester.pumpAndSettle();
    expect(find.text('Delete db1: went away'), findsOneWidget);
    expect(key('back'), findsOneWidget);
  });

  testWidgets('deleting a running instance says it stops first', (
    tester,
  ) async {
    await pumpApp(tester, hub: detailHub());
    await open(tester, 'h-a/web1');
    await tapMenu(tester, 'delete:h-a/web1');
    await tester.pumpAndSettle();
    expect(find.textContaining('force-stopped first'), findsOneWidget);
  });

  testWidgets('force_stop_asks_first', (tester) async {
    final hub = detailHub()
      ..reply('POST', '$web/actions', const FakeReply(202, {'job_id': 'f'}));
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await open(tester, 'h-a/web1');
    await tapMenu(tester, 'forceStop:h-a/web1');
    await tester.pumpAndSettle();
    expect(find.textContaining('unsaved data can be lost'), findsOneWidget);
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    expect(hub.sent('POST', '$web/actions'), isEmpty);
    await tapMenu(tester, 'forceStop:h-a/web1');
    await tester.pumpAndSettle();
    await tester.tap(key('confirm'));
    await tester.pump(const Duration(milliseconds: 500));
    expect(hub.sent('POST', '$web/actions').single.json, {
      'action': 'stop',
      'force': true,
    });
    events.emit(job('f', 'success'));
    await deliver(tester);
  });

  testWidgets('one confirmed while another runs says it was not done', (
    tester,
  ) async {
    final hub = detailHub()
      ..reply('POST', '$web/actions', const FakeReply(202, {'job_id': 'f'}));
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await open(tester, 'h-a/web1');
    final container = ProviderScope.containerOf(tester.element(key('back')));
    await tapMenu(tester, 'forceStop:h-a/web1');
    await tester.pumpAndSettle();
    // Started elsewhere in the app while the question was open.
    final restart = container.read(instanceActionsProvider.notifier).run((
      hostId: 'h-a',
      project: 'default',
      name: 'web1',
    ), InstanceOp.restart);
    await tester.pump();
    await tester.tap(key('confirm'));
    await tester.pump(const Duration(milliseconds: 500));
    expect(hub.sent('POST', '$web/actions'), hasLength(1));
    expect(
      find.text('Force stop web1: something else is running on it; try again'),
      findsOneWidget,
    );
    events.emit(job('f', 'success'));
    await deliver(tester);
    expect(await restart, isTrue);
  });

  testWidgets('an ephemeral instance says so', (tester) async {
    await pumpApp(tester, hub: detailHub(ephemeral: true));
    await open(tester, 'h-a/web1');
    expect(find.textContaining('deleted when it stops'), findsOneWidget);
  });

  testWidgets('android_back_returns_to_the_list', (tester) async {
    await pumpApp(tester, hub: detailHub(), size: narrow);
    await open(tester, 'h-a/web1');
    await tester.tap(find.widgetWithText(Tab, 'Config'));
    await tester.pumpAndSettle();
    // Back closes an open dialog first.
    await tapMenu(tester, 'delete:h-a/web1');
    await tester.pumpAndSettle();
    expect(await tester.binding.handlePopRoute(), isTrue);
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsNothing);
    expect(key('back'), findsOneWidget);

    expect(await tester.binding.handlePopRoute(), isTrue);
    await tester.pumpAndSettle();
    expect(key('open:h-a/web1'), findsOneWidget);
  });

  testWidgets('a running one is paused from the menu', (tester) async {
    final hub = detailHub()
      ..reply('POST', '$web/actions', const FakeReply(202, {'job_id': 'p'}));
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await open(tester, 'h-a/web1');
    await tapMenu(tester, 'pause:h-a/web1');
    await deliver(tester);
    expect(hub.sent('POST', '$web/actions').single.json, {
      'action': 'freeze',
      'force': false,
    });
    events.emit(job('p', 'success'));
    await deliver(tester);
  });

  testWidgets('a paused one is resumed, or stopped', (tester) async {
    final paused = instance('h-a', 'alpha', 'web1', status: 'Frozen');
    final hub = detailHub()
      ..reply('GET', '/api/v1/instances', FakeReply(200, [paused]))
      ..reply('GET', web, FakeReply(200, instanceDetail(paused)))
      ..reply('POST', '$web/actions', const FakeReply(202, {'job_id': 'r'}));
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await open(tester, 'h-a/web1');
    expect(key('stop:h-a/web1'), findsOneWidget);
    expect(key('start:h-a/web1'), findsNothing);
    expect(key('restart:h-a/web1'), findsNothing);
    await openMenu(tester, 'more:h-a/web1');
    expect(key('pause:h-a/web1'), findsNothing);
    expect(key('restart:h-a/web1'), findsNothing);
    await tester.tapAt(Offset.zero);
    await tester.pumpAndSettle();
    await tester.tap(key('resume:h-a/web1'));
    await deliver(tester);
    expect(hub.sent('POST', '$web/actions').single.json, {
      'action': 'unfreeze',
      'force': false,
    });
    events.emit(job('r', 'success'));
    await deliver(tester);
  });

  testWidgets('a stopped one has no pause', (tester) async {
    final stopped = instance('h-a', 'alpha', 'web1', status: 'Stopped');
    final hub = detailHub()
      ..reply('GET', '/api/v1/instances', FakeReply(200, [stopped]))
      ..reply('GET', web, FakeReply(200, instanceDetail(stopped)));
    await pumpApp(tester, hub: hub);
    await open(tester, 'h-a/web1');
    await openMenu(tester, 'more:h-a/web1');
    expect(key('delete:h-a/web1'), findsOneWidget);
    expect(key('pause:h-a/web1'), findsNothing);
  });

  for (final status in ['Frozen', 'Error']) {
    testWidgets('$status can be force-stopped', (tester) async {
      final odd = instance('h-a', 'alpha', 'web1', status: status);
      final hub = detailHub()
        ..reply('GET', '/api/v1/instances', FakeReply(200, [odd]))
        ..reply('GET', web, FakeReply(200, instanceDetail(odd)));
      await pumpApp(tester, hub: hub);
      await open(tester, 'h-a/web1');
      await openMenu(tester, 'more:h-a/web1');
      expect(enabled(tester, 'forceStop:h-a/web1'), isTrue);
      await tester.tap(key('delete:h-a/web1'));
      await tester.pumpAndSettle();
      // Incus deletes no paused instance; one in Error may not run at all,
      // and then a stop would fail.
      expect(
        find.textContaining('force-stopped first'),
        status == 'Frozen' ? findsOneWidget : findsNothing,
      );
    });
  }

  testWidgets('stopped while the name is typed: only deletes', (tester) async {
    final hub = detailHub()
      ..reply('DELETE', web, const FakeReply(202, {'job_id': 'd'}));
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await open(tester, 'h-a/web1');
    await tapMenu(tester, 'delete:h-a/web1');
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), 'web1');
    final stopped = instance('h-a', 'alpha', 'web1', status: 'Stopped');
    hub.reply('GET', web, FakeReply(200, instanceDetail(stopped)));
    events.emit({'type': 'instance.updated', 'instance': stopped});
    await deliver(tester);
    await tester.tap(key('confirm'));
    await tester.pump(const Duration(milliseconds: 500));
    expect(hub.sent('POST', '$web/actions'), isEmpty);
    expect(hub.sent('DELETE', web), hasLength(1));
    events.emit(job('d', 'success'));
    await deliver(tester);
  });

  testWidgets('gone while the name is typed: counts as deleted', (
    tester,
  ) async {
    final hub = detailHub(ephemeral: true);
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await open(tester, 'h-a/web1');
    await tapMenu(tester, 'delete:h-a/web1');
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), 'web1');
    events.emit({'type': 'instance.removed', 'host_id': 'h-a', 'name': 'web1'});
    await deliver(tester);
    await tester.tap(key('confirm'));
    await tester.pumpAndSettle();
    expect(hub.sent('POST', '$web/actions'), isEmpty);
    expect(hub.sent('DELETE', web), isEmpty);
    expect(find.byType(SnackBar), findsNothing);
    expect(key('open:h-a/db1'), findsOneWidget);
  });

  testWidgets('a failed reload of a stopped instance heals', (tester) async {
    final hub = detailHub();
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await open(tester, 'h-a/db1');
    hub.reply('GET', db, FakeReply.error(504, 'timeout', 'too slow'));
    events.emit(changed('db1'));
    await deliver(tester);
    expect(find.textContaining('Out of date: too slow'), findsOneWidget);
    hub.reply('GET', db, FakeReply(200, instanceDetail(db1)));
    await tester.pump(const Duration(seconds: 5));
    await tester.pumpAndSettle();
    expect(find.textContaining('Out of date'), findsNothing);
  });

  testWidgets('a failed reload can be retried on any tab', (tester) async {
    final hub = detailHub()
      ..reply('GET', '$db/editable', FakeReply(200, editable()));
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await open(tester, 'h-a/db1');
    await tester.tap(find.widgetWithText(Tab, 'Config'));
    await tester.pumpAndSettle();
    hub.reply('GET', db, FakeReply.error(504, 'timeout', 'too slow'));
    events.emit(changed('db1'));
    await deliver(tester);
    hub.reply('GET', db, FakeReply(200, instanceDetail(db1)));
    await tester.tap(find.text('Try again'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Out of date'), findsNothing);
  });

  for (final (label, size) in [('wide', wide), ('narrow', narrow)]) {
    testWidgets('buttons_and_menu ($label)', (tester) async {
      await pumpApp(tester, hub: detailHub(), size: size);
      await open(tester, 'h-a/web1');
      final wideOnly = size == wide ? findsOneWidget : findsNothing;
      expect(key('stop:h-a/web1'), findsOneWidget);
      expect(key('restart:h-a/web1'), wideOnly);
      await openMenu(tester, 'more:h-a/web1');
      expect(key('restart:h-a/web1'), findsOneWidget);
      expect(key('pin:h-a/web1'), wideOnly);
      await tester.tapAt(Offset.zero);
      await tester.pumpAndSettle();

      await tester.tap(key('back'));
      await tester.pumpAndSettle();
      await open(tester, 'h-a/db1');
      expect(key('start:h-a/db1'), findsOneWidget);
      await openMenu(tester, 'more:h-a/db1');
      expect(key('forceStop:h-a/db1'), findsNothing);
    });
  }

  testWidgets('pin_from_the_menu', (tester) async {
    final choices = MemoryDeviceStore();
    await pumpApp(tester, hub: detailHub(), choices: choices);
    await open(tester, 'h-a/web1');
    await tapMenu(tester, 'pin:h-a/web1');
    await tester.pumpAndSettle();
    expect(key('pin-h-a/web1'), findsOneWidget);
    expect(choices.values['pins:$webOrigin'], contains('web1'));
    await openMenu(tester, 'more:h-a/web1');
    expect(find.text('Unpin from sidebar'), findsOneWidget);
    await tester.tap(key('pin:h-a/web1'));
    await tester.pumpAndSettle();
    expect(key('pin-h-a/web1'), findsNothing);
  });

  testWidgets('network_lists_each_address_with_its_interface', (tester) async {
    final copied = <Object?>[];
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') copied.add(call.arguments);
        return null;
      },
    );
    addTearDown(
      () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        null,
      ),
    );
    Map<String, Object?> address(String nic, String at, String role) => {
      'nic': nic,
      'family': 'inet',
      'address': at,
      'role': role,
    };
    final hub = detailHub()
      ..reply(
        'GET',
        web,
        FakeReply(200, {
          ...instanceDetail(web1),
          'addresses': [
            address('a-vpn', '198.51.100.7', 'vpn'),
            address('docker0', '172.17.0.1', 'internal'),
            address('br-4f2c81d0a9e3', '172.18.0.1', 'internal'),
            address('br-lan', '192.0.2.10', 'main'),
            address('eth1', '203.0.113.10', 'nic'),
            address('tap3', '203.0.113.11', 'other'),
          ],
        }),
      );
    await pumpApp(tester, hub: hub);
    await open(tester, 'h-a/web1');
    double top(String text) => tester.getTopLeft(find.text(text)).dy;
    expect(top('192.0.2.10'), lessThan(top('198.51.100.7')));
    expect(top('Main'), closeTo(top('192.0.2.10'), 8));
    expect(top('VPN'), closeTo(top('198.51.100.7'), 8));
    expect(top('NIC'), closeTo(top('203.0.113.10'), 8));
    expect(find.text('tap3'), findsOneWidget);
    expect(find.text('172.17.0.1'), findsNothing);
    expect(find.text('2 internal bridges'), findsOneWidget);
    await tester.tap(key('internal-bridges'));
    await tester.pumpAndSettle();
    expect(find.text('172.17.0.1'), findsOneWidget);
    await tester.tap(key('copy:198.51.100.7'));
    await tester.pumpAndSettle();
    expect(copied, [
      {'text': '198.51.100.7'},
    ]);
  });
}
