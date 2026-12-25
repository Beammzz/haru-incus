import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const web = '/api/v1/hosts/h-a/instances/web1';
const old = '/api/v1/hosts/h-a/instances/web1-old';
const db = '/api/v1/hosts/h-a/instances/db1';
const list = '/api/v1/instances';
const check = '$web/oci/update-check';
const update = '$web/oci/update';
const rollback = '$web/oci/rollback';
const image = 'docker.io/library/redis:7';

final web1 = instance('h-a', 'alpha', 'web1', kind: 'oci');
final web1Old = instance(
  'h-a',
  'alpha',
  'web1-old',
  kind: 'oci',
  status: 'Stopped',
  previousOf: 'web1',
);
final db1 = instance('h-a', 'alpha', 'db1', status: 'Stopped', kind: 'vm');

FakeReply checked({bool available = false}) => FakeReply(200, {
  'image': image,
  'running_digest': 'sha256:${'a' * 64}',
  'latest_digest': 'sha256:${(available ? 'b' : 'a') * 64}',
  'update_available': available,
});

FakeReply detail(Map<String, Object?> summary, {String? ociImage = image}) =>
    FakeReply(200, instanceDetail(summary, ociImage: ociImage));

/// `web1` while it carries a mark.
Map<String, Object?> marked({String? previousOf, String? newFor}) => instance(
  'h-a',
  'alpha',
  'web1',
  kind: 'oci',
  previousOf: previousOf,
  newFor: newFor,
);

/// `web1` was made from an image; [kept] adds the version before it.
FakeHub ociHub({
  bool available = false,
  bool kept = false,
  bool cutShort = false,
}) => signedInHub()
  ..reply(
    'GET',
    list,
    FakeReply(200, [
      db1,
      cutShort ? marked(newFor: 'web1') : web1,
      if (kept) web1Old,
    ]),
  )
  ..reply('GET', web, detail(cutShort ? marked(newFor: 'web1') : web1))
  ..reply('GET', old, detail(web1Old))
  ..reply('GET', db, detail(db1, ociImage: null))
  ..reply('GET', check, checked(available: available))
  ..reply('POST', update, const FakeReply(202, {'job_id': 'u'}))
  ..reply('POST', rollback, const FakeReply(202, {'job_id': 'r'}));

Finder key(String value) => find.byKey(ValueKey(value));

Future<FakeEvents> openPage(
  WidgetTester tester,
  FakeHub hub, {
  String name = 'web1',
  Size size = wide,
}) async {
  final events = FakeEvents();
  await pumpApp(tester, hub: hub, events: events, size: size);
  await tester.tap(key('open:h-a/$name'));
  await tester.pumpAndSettle();
  return events;
}

Future<void> tap(WidgetTester tester, String value) async {
  await tester.tap(key(value));
  // Not pumpAndSettle: a spinner may be turning.
  await tester.pump(const Duration(milliseconds: 500));
}

Future<void> jobEnds(
  WidgetTester tester,
  FakeEvents events,
  String id, [
  String? failure,
]) async {
  events.emit({
    'type': 'job.updated',
    'job': {
      'id': id,
      'kind': 'x',
      'host_id': 'h-a',
      'state': failure == null ? 'success' : 'failure',
      'message': ?failure,
    },
  });
  await deliver(tester);
  await tester.pumpAndSettle();
}

bool enabled(WidgetTester tester, String value) =>
    tester.widget<ButtonStyleButton>(key(value)).onPressed != null;

void main() {
  for (final (label, size) in [('wide', wide), ('narrow', narrow)]) {
    testWidgets('image_card_only_for_oci_made_here ($label)', (tester) async {
      final hub = ociHub();
      await openPage(tester, hub, name: 'db1', size: size);
      expect(key('image-card'), findsNothing);
      await tester.tap(key('back'));
      await tester.pumpAndSettle();
      await tester.tap(key('open:h-a/web1'));
      await tester.pumpAndSettle();
      expect(key('image-card'), findsOneWidget);
      expect(find.text(image), findsOneWidget);
      expect(hub.sent('GET', check), hasLength(1));
      expect(hub.sent('GET', '$db/oci/update-check'), isEmpty);
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('shows_up_to_date', (tester) async {
    await openPage(tester, ociHub());
    expect(find.text('Up to date'), findsOneWidget);
    expect(find.text('a' * 12), findsOneWidget);
    expect(find.text('Update available'), findsNothing);
  });

  testWidgets('shows_update_available', (tester) async {
    await openPage(tester, ociHub(available: true));
    expect(find.text('Update available'), findsOneWidget);
    expect(find.text('Digest'), findsOneWidget);
    expect(find.text('a' * 12), findsOneWidget);
    expect(find.text('Up to date'), findsNothing);
    final badge = tester.widget<Badge>(find.byType(Badge));
    final colors = Theme.of(tester.element(find.byType(Badge))).colorScheme;
    expect(badge.backgroundColor, colors.primary);
    expect(badge.textColor, colors.onPrimary);
  });

  testWidgets('shows_why_the_check_failed', (tester) async {
    final hub = ociHub()
      ..reply(
        'GET',
        check,
        FakeReply.error(429, 'rate_limited', 'the registry says slow down'),
      );
    await openPage(tester, hub);
    expect(find.text('the registry says slow down'), findsOneWidget);
    hub.reply('GET', check, checked());
    await tester.tap(key('check-again'));
    await tester.pumpAndSettle();
    expect(find.text('Up to date'), findsOneWidget);
    expect(find.text('the registry says slow down'), findsNothing);
    expect(hub.sent('GET', check), hasLength(2));
  });

  testWidgets('update_asks_then_sends', (tester) async {
    final hub = ociHub(available: true);
    final events = await openPage(tester, hub);
    await tap(tester, 'update');
    expect(find.text('Update web1?'), findsOneWidget);
    expect(
      find.text(
        "The new image is downloaded first, then it's down for a few seconds. "
        'Its volumes, env and ports stay. Files outside a volume, and its '
        'snapshots, stay in web1-old.',
      ),
      findsOneWidget,
    );
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    expect(hub.sent('POST', update), isEmpty);

    await tap(tester, 'update');
    await tap(tester, 'confirm');
    expect(hub.sent('POST', update), hasLength(1));
    expect(find.text('Updating…'), findsOneWidget);
    expect(key('update'), findsNothing);
    expect(key('busy:h-a/web1'), findsOneWidget);
    await jobEnds(tester, events, 'u');
    expect(enabled(tester, 'update'), isTrue);
    expect(find.byType(SnackBar), findsNothing);
  });

  testWidgets('update_warns_about_the_old_version', (tester) async {
    await openPage(tester, ociHub(available: true, kept: true));
    await tap(tester, 'update');
    expect(
      find.textContaining(
        'stay in web1-old. This replaces the current web1-old and its '
        'snapshots.',
      ),
      findsOneWidget,
    );
  });

  testWidgets('check_runs_again_after_an_update', (tester) async {
    final hub = ociHub(available: true);
    final events = await openPage(tester, hub);
    await tap(tester, 'update');
    await tap(tester, 'confirm');
    expect(hub.sent('GET', check), hasLength(1));
    // Elsewhere on the page when it ends.
    await tester.tap(find.widgetWithText(Tab, 'Config'));
    await tester.pump(const Duration(milliseconds: 500));
    hub.reply('GET', check, checked());
    await jobEnds(tester, events, 'u');
    expect(hub.sent('GET', check), hasLength(2));
    await tester.tap(find.widgetWithText(Tab, 'Overview'));
    await tester.pumpAndSettle();
    expect(find.text('Up to date'), findsOneWidget);
    expect(hub.sent('GET', check), hasLength(2));
  });

  /// `web1` made again, as an update or rollback does.
  FakeReply replaced() => FakeReply(200, {
    ...instanceDetail(web1, ociImage: image),
    'created_at': 1790000000,
  });

  for (final (label, removed) in [('in place', false), ('after a gap', true)]) {
    testWidgets('an update from another device is checked once ($label)', (
      tester,
    ) async {
      final hub = ociHub(available: true);
      final events = await openPage(tester, hub);
      expect(find.text('Update available'), findsOneWidget);
      hub
        ..reply('GET', web, replaced())
        ..reply('GET', check, checked());
      if (removed) {
        events.emit({
          'type': 'instance.removed',
          'host_id': 'h-a',
          'name': 'web1',
        });
        await deliver(tester);
      }
      for (var i = 0; i < 3; i++) {
        events.emit({'type': 'instance.updated', 'instance': web1});
        await deliver(tester);
        await tester.pumpAndSettle();
      }
      expect(find.text('Up to date'), findsOneWidget);
      expect(hub.sent('GET', check), hasLength(2));
    });
  }

  testWidgets('an update from here is checked once, at its end', (
    tester,
  ) async {
    final hub = ociHub(available: true);
    final events = await openPage(tester, hub);
    await tap(tester, 'update');
    await tap(tester, 'confirm');
    hub
      ..reply('GET', web, replaced())
      ..reply('GET', check, checked());
    events.emit({'type': 'instance.changed', 'host_id': 'h-a', 'name': 'web1'});
    await deliver(tester);
    await tester.pump(const Duration(milliseconds: 500));
    expect(hub.sent('GET', check), hasLength(1));
    await jobEnds(tester, events, 'u');
    expect(find.text('Up to date'), findsOneWidget);
    expect(hub.sent('GET', check), hasLength(2));
  });

  testWidgets('check_does_not_run_on_events', (tester) async {
    final hub = ociHub();
    final events = await openPage(tester, hub);
    for (final event in [
      {'type': 'instance.changed', 'host_id': 'h-a', 'name': 'web1'},
      {'type': 'instance.updated', 'instance': web1},
      {'type': 'resync'},
      {
        'type': 'host.status',
        'host_id': 'h-a',
        'status': {'state': 'online'},
      },
    ]) {
      events.emit(event);
      await deliver(tester);
    }
    // Metrics ticks.
    await tester.pump(const Duration(seconds: 20));
    await tester.pumpAndSettle();
    for (final tab in ['Config', 'Overview']) {
      await tester.tap(find.widgetWithText(Tab, tab));
      await tester.pumpAndSettle();
    }
    // Gone for a moment, as during a swap.
    hub.reply('GET', web, FakeReply.error(404, 'not_found', 'no such'));
    events.emit({'type': 'instance.changed', 'host_id': 'h-a', 'name': 'web1'});
    await deliver(tester);
    hub.reply('GET', web, detail(web1));
    events.emit({'type': 'instance.changed', 'host_id': 'h-a', 'name': 'web1'});
    await tester.pumpAndSettle();
    expect(find.text('Up to date'), findsOneWidget);
    expect(hub.sent('GET', check), hasLength(1));

    // Opening the page again does check.
    await tester.tap(key('back'));
    await tester.pumpAndSettle();
    await tester.tap(key('open:h-a/web1'));
    await tester.pumpAndSettle();
    expect(hub.sent('GET', check), hasLength(2));
  });

  testWidgets('rollback_only_with_a_kept_version', (tester) async {
    final hub = ociHub();
    final events = await openPage(tester, hub);
    expect(key('rollback'), findsNothing);
    events.emit({'type': 'instance.updated', 'instance': web1Old});
    await deliver(tester);
    await tap(tester, 'rollback');
    expect(find.text('Roll web1 back?'), findsOneWidget);
    expect(
      find.text('The version running now is kept as web1-old.'),
      findsOneWidget,
    );
    await tap(tester, 'confirm');
    expect(hub.sent('POST', rollback), hasLength(1));
    expect(find.text('Rolling back…'), findsOneWidget);
    expect(key('rollback'), findsNothing);
    await jobEnds(tester, events, 'r');
    expect(hub.sent('GET', check), hasLength(2));
  });

  for (final (label, size) in [('wide', wide), ('narrow', narrow)]) {
    testWidgets('previous_version_offers_restore ($label)', (tester) async {
      final hub = ociHub(kept: true);
      final events = FakeEvents();
      await pumpApp(tester, hub: hub, events: events, size: size);
      expect(find.text('Previous version of web1'), findsOneWidget);
      await tester.tap(key('open:h-a/web1-old'));
      await tester.pumpAndSettle();
      expect(find.text('Previous version of web1'), findsOneWidget);
      expect(find.text('Restore as web1'), findsOneWidget);
      for (final other in ['update', 'rollback', 'check-again']) {
        expect(key(other), findsNothing, reason: other);
      }
      expect(hub.sent('GET', '$old/oci/update-check'), isEmpty);

      await tap(tester, 'restore');
      expect(find.text('Roll web1 back?'), findsOneWidget);
      expect(
        find.text('The version running now is kept as web1-old.'),
        findsOneWidget,
      );
      await tap(tester, 'confirm');
      expect(hub.sent('POST', rollback), hasLength(1));
      expect(find.text('Rolling back…'), findsOneWidget);
      expect(key('restore'), findsNothing);
      await jobEnds(tester, events, 'r');
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('restore_of_a_missing_one_says_what_is_deleted', (tester) async {
    final hub = ociHub()..reply('GET', list, FakeReply(200, [web1Old]));
    final events = await openPage(tester, hub, name: 'web1-old');
    await tap(tester, 'restore');
    expect(find.text('Restore web1?'), findsOneWidget);
    expect(
      find.text(
        'It is missing. This version becomes web1 again, and an unfinished '
        'new version is deleted.',
      ),
      findsOneWidget,
    );
    await tap(tester, 'confirm');
    expect(hub.sent('POST', rollback), hasLength(1));
    await jobEnds(tester, events, 'r', 'web1 is in the way');
    expect(find.text('Roll back web1: web1 is in the way'), findsOneWidget);
  });

  testWidgets('restore says the unfinished new version is deleted', (
    tester,
  ) async {
    final hub = ociHub()
      ..reply('GET', list, FakeReply(200, [marked(newFor: 'web1'), web1Old]));
    final events = await openPage(tester, hub, name: 'web1-old');
    await tap(tester, 'restore');
    expect(
      find.text(
        'This version becomes web1 again. The unfinished new version that is '
        'web1 now is deleted, with its files outside a volume.',
      ),
      findsOneWidget,
    );
    expect(find.textContaining('is kept as'), findsNothing);
    await tap(tester, 'confirm');
    expect(hub.sent('POST', rollback), hasLength(1));
    await jobEnds(tester, events, 'r');
  });

  testWidgets('a version that kept its name can be restored', (tester) async {
    final self = marked(previousOf: 'web1');
    final hub = ociHub()
      ..reply('GET', list, FakeReply(200, [self]))
      ..reply('GET', web, detail(self));
    final events = await openPage(tester, hub);
    expect(key('update'), findsNothing);
    await tap(tester, 'restore');
    expect(find.textContaining('This version stays web1'), findsOneWidget);
    await tap(tester, 'confirm');
    expect(hub.sent('POST', rollback), hasLength(1));
    await jobEnds(tester, events, 'r');
  });

  testWidgets('cut_short_update_offers_only_roll_back', (tester) async {
    final hub = ociHub(cutShort: true);
    final events = await openPage(tester, hub);
    expect(
      find.text('An update is running, or was cut short.'),
      findsOneWidget,
    );
    for (final other in ['update', 'restore', 'check-again']) {
      expect(key(other), findsNothing, reason: other);
    }
    expect(hub.sent('GET', check), isEmpty);
    await tap(tester, 'rollback');
    expect(find.text('Finish or undo the update of web1?'), findsOneWidget);
    expect(
      find.text(
        'If the version before it is still there, it comes back and the new '
        'one is deleted.',
      ),
      findsOneWidget,
    );
    await tap(tester, 'confirm');
    expect(hub.sent('POST', rollback), hasLength(1));
    // Repaired: an ordinary container again.
    hub.reply('GET', web, detail(web1));
    events
      ..emit({'type': 'instance.updated', 'instance': web1})
      ..emit({'type': 'instance.changed', 'host_id': 'h-a', 'name': 'web1'});
    await jobEnds(tester, events, 'r');
    expect(find.text('Up to date'), findsOneWidget);
    expect(hub.sent('GET', check), hasLength(1));
  });

  testWidgets('an unfinished new version has no buttons', (tester) async {
    final unfinished = instance(
      'h-a',
      'alpha',
      'web1-new',
      kind: 'oci',
      status: 'Stopped',
      newFor: 'web1',
    );
    final hub = ociHub()
      ..reply('GET', list, FakeReply(200, [web1, unfinished]))
      ..reply('GET', '$web-new', detail(unfinished));
    await pumpApp(tester, hub: hub);
    expect(find.text('Unfinished new version of web1'), findsOneWidget);
    await tester.tap(key('open:h-a/web1-new'));
    await tester.pumpAndSettle();
    expect(find.text('Unfinished new version of web1'), findsOneWidget);
    expect(key('image-card'), findsOneWidget);
    for (final button in ['update', 'rollback', 'restore', 'check-again']) {
      expect(key(button), findsNothing, reason: button);
    }
    expect(hub.sent('GET', '$web-new/oci/update-check'), isEmpty);
  });

  for (final (label, size) in [('wide', wide), ('narrow', narrow)]) {
    testWidgets('the marks changing under an update stay quiet ($label)', (
      tester,
    ) async {
      final hub = ociHub(available: true, kept: true);
      final events = await openPage(tester, hub, size: size);
      await tap(tester, 'update');
      await tap(tester, 'confirm');

      Future<void> becomes(Map<String, Object?> now) async {
        hub.reply('GET', web, detail(now));
        events
          ..emit({'type': 'instance.updated', 'instance': now})
          ..emit({
            'type': 'instance.changed',
            'host_id': 'h-a',
            'name': 'web1',
          });
        await deliver(tester);
        await tester.pump(const Duration(milliseconds: 500));
      }

      // The old version is marked first, then the new one takes the name.
      for (final now in [marked(previousOf: 'web1'), marked(newFor: 'web1')]) {
        await becomes(now);
        expect(find.text('Updating…'), findsOneWidget);
        expect(find.text('Previous version of web1'), findsNothing);
        expect(
          find.text('An update is running, or was cut short.'),
          findsNothing,
        );
        for (final button in ['update', 'rollback', 'restore', 'check-again']) {
          expect(key(button), findsNothing, reason: button);
        }
      }

      // The list, and the card of the other version.
      await becomes(marked(previousOf: 'web1'));
      await tester.tap(key('back'));
      await tester.pump(const Duration(milliseconds: 500));
      // Only web1-old's line.
      expect(find.text('Previous version of web1'), findsOneWidget);
      await tester.tap(key('open:h-a/web1-old'));
      await tester.pumpAndSettle();
      expect(find.text('Updating…'), findsOneWidget);
      expect(key('restore'), findsNothing);

      await jobEnds(tester, events, 'u');
      expect(find.text('Updating…'), findsNothing);
      expect(key('restore'), findsOneWidget);
    });
  }

  for (final (label, fail) in [('loading', false), ('failed', true)]) {
    testWidgets('card buttons are off while the list is $label', (
      tester,
    ) async {
      final hub = ociHub(available: true, kept: true);
      // On a wide screen the sidebar keeps the list.
      await pumpApp(tester, hub: hub, size: narrow);
      final router = GoRouter.of(tester.element(key('open:h-a/web1')));
      // Leaving the list drops it; then it is read afresh.
      router.go('/settings');
      await tester.pumpAndSettle();
      if (fail) {
        hub.reply('GET', list, FakeReply.error(500, 'internal', 'boom'));
      } else {
        hub.hang('GET', list);
      }
      router.go('/hosts/h-a/instances/web1');
      await tester.pumpAndSettle();
      expect(enabled(tester, 'update'), isFalse);
      expect(enabled(tester, 'check-again'), isFalse);
      expect(find.text("The instance list isn't loaded."), findsOneWidget);
    });
  }

  testWidgets('card buttons are off after a failed reload of the list', (
    tester,
  ) async {
    final hub = ociHub(available: true);
    final events = await openPage(tester, hub);
    expect(enabled(tester, 'update'), isTrue);
    hub.reply('GET', list, FakeReply.error(500, 'internal', 'boom'));
    events.emit({'type': 'resync'});
    await tester.pumpAndSettle();
    expect(enabled(tester, 'update'), isFalse);
    expect(find.text("The instance list isn't loaded."), findsOneWidget);

    // An event brings one instance up to date, not what was missed.
    events.emit({'type': 'instance.updated', 'instance': db1});
    await tester.pumpAndSettle();
    expect(enabled(tester, 'update'), isFalse);

    hub.reply('GET', list, FakeReply(200, [db1, web1, web1Old]));
    events.emit({'type': 'resync'});
    await tester.pumpAndSettle();
    await tap(tester, 'update');
    expect(find.textContaining('replaces the current web1-old'), findsOne);
  });

  testWidgets('card buttons are off while the list is reloaded', (
    tester,
  ) async {
    final hub = ociHub(available: true);
    final events = await openPage(tester, hub);
    hub.hang('GET', list);
    events.emit({'type': 'resync'});
    await deliver(tester);
    expect(enabled(tester, 'update'), isFalse);
    // Nor does an event end the reload.
    events.emit({'type': 'instance.updated', 'instance': db1});
    await deliver(tester);
    expect(enabled(tester, 'update'), isFalse);
  });

  testWidgets('an event does not turn the card buttons off', (tester) async {
    final events = await openPage(tester, ociHub(available: true));
    events.emit({'type': 'instance.updated', 'instance': web1Old});
    await deliver(tester);
    expect(enabled(tester, 'update'), isTrue);
    expect(enabled(tester, 'rollback'), isTrue);
  });

  for (final (label, digest, shown) in [
    ('short', 'sha256:abc', 'abc'),
    ('empty', '', null),
  ]) {
    testWidgets('a $label digest is shown as it is', (tester) async {
      final hub = ociHub()
        ..reply(
          'GET',
          check,
          FakeReply(200, {
            'image': image,
            'running_digest': digest,
            'latest_digest': digest,
            'update_available': false,
          }),
        );
      await openPage(tester, hub);
      expect(tester.takeException(), isNull);
      expect(find.text('Up to date'), findsOneWidget);
      expect(key('digest'), shown == null ? findsNothing : findsOneWidget);
      if (shown != null) expect(find.text(shown), findsOneWidget);
    });
  }

  testWidgets('failed_update_shows_the_message', (tester) async {
    final hub = ociHub(available: true);
    final events = await openPage(tester, hub);
    await tap(tester, 'update');
    await tap(tester, 'confirm');
    await jobEnds(tester, events, 'u', 'it stopped right after it started');
    expect(
      find.text('Update web1: it stopped right after it started'),
      findsOneWidget,
    );
    expect(enabled(tester, 'update'), isTrue);
  });

  testWidgets('card buttons are off while the host is offline', (tester) async {
    final hub = ociHub(kept: true);
    final events = await openPage(tester, hub);
    events.emit({
      'type': 'host.status',
      'host_id': 'h-a',
      'status': {'state': 'offline', 'last_seen': fiveMinutesAgo()},
    });
    await deliver(tester);
    for (final button in ['update', 'rollback', 'check-again']) {
      expect(enabled(tester, button), isFalse, reason: button);
    }
    expect(find.text('The host is not online.'), findsOneWidget);
    expect(hub.sent('GET', check), hasLength(1));
  });

  testWidgets('card buttons are off while the data is out of date', (
    tester,
  ) async {
    final hub = ociHub(kept: true);
    final events = await openPage(tester, hub);
    hub.reply('GET', web, FakeReply.error(504, 'timeout', 'too slow'));
    events.emit({'type': 'instance.changed', 'host_id': 'h-a', 'name': 'web1'});
    await deliver(tester);
    for (final button in ['update', 'rollback', 'check-again']) {
      expect(enabled(tester, button), isFalse, reason: button);
    }
    expect(find.text('Wait until the data is up to date.'), findsOneWidget);
  });

  testWidgets('each instance shows its own check', (tester) async {
    const two = '/api/v1/hosts/h-a/instances/web2';
    final web2 = instance('h-a', 'alpha', 'web2', kind: 'oci');
    final hub = ociHub(available: true)
      ..reply('GET', list, FakeReply(200, [web1, web2]))
      ..reply('GET', two, detail(web2))
      ..reply('GET', '$two/oci/update-check', checked());
    await openPage(tester, hub);
    expect(find.text('Update available'), findsOneWidget);
    GoRouter.of(tester.element(key('back'))).go('/hosts/h-a/instances/web2');
    await tester.pumpAndSettle();
    expect(find.text('Update available'), findsNothing);
    expect(find.text('Up to date'), findsOneWidget);
  });
}
