import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/format.dart';
import 'package:incusui/router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _updates = '/api/v1/updates';
const _generations = '/api/v1/hosts/h-a/generations';
const _rollback = '/api/v1/hosts/h-a/rollback';
const _cleanup = '/api/v1/hosts/h-a/cleanup';
const _offline =
    'The host is not online. Its generations show when it is back.';
const _tooOld = 'Its agent is too old to list generations.';
const _waitRollout = 'Wait until “Update all” is done.';
const _busy = 'The host already has an update running';

/// Unix seconds of the generation that is rolled back to.
const _older = 1797300000;

final _three = [
  hostGeneration(42, current: true),
  hostGeneration(41, createdAt: _older, booted: true),
  hostGeneration(40, createdAt: 1797000000, nixosVersion: null),
];

FakeHub _hub({
  Map<String, Object?>? update,
  Map<String, Object?>? active,
  List<Map<String, Object?>>? generations,
  Map<String, Object?>? cleanup,
  bool online = true,
}) => signedInHub()
  ..reply(
    'GET',
    '/api/v1/hosts',
    FakeReply(200, [
      host(
        'h-a',
        'homelab',
        status: online
            ? const {'state': 'online'}
            : {'state': 'offline', 'last_seen': fiveMinutesAgo()},
      ),
    ]),
  )
  ..reply(
    'GET',
    _updates,
    updatesReply([
      update ?? hostUpdate('h-a', 'homelab', online: online),
    ], active: active),
  )
  ..reply('GET', _generations, FakeReply(200, generations ?? _three))
  ..reply('GET', _cleanup, FakeReply(200, cleanup ?? hostCleanup()))
  ..reply('POST', _cleanup, const FakeReply(202, {'job_id': 'job-9'}))
  ..reply('POST', '/api/v1/auth/reauth', const FakeReply(204))
  ..reply('POST', _rollback, const FakeReply(202, {'run_id': 'run-9'}));

Finder _key(String value) => find.byKey(ValueKey(value));

Finder _in(String key, String text) =>
    find.descendant(of: _key(key), matching: find.text(text));

bool _enabled(WidgetTester tester, String key) =>
    tester.widget<ButtonStyleButton>(_key(key)).enabled;

/// A running update shows a spinner, so the page doesn't settle then.
Future<void> _frames(WidgetTester tester) async {
  for (var i = 0; i < 8; i++) {
    await tester.pump(const Duration(milliseconds: 100));
  }
}

Future<void> _open(
  WidgetTester tester,
  FakeHub hub, {
  FakeEvents? events,
  Size size = wide,
}) async {
  await pumpApp(tester, hub: hub, events: events, size: size);
  ProviderScope.containerOf(tester.element(find.byType(MaterialApp)))
      .read(routerProvider)
      .go('/hosts/h-a?tab=updates');
  await _frames(tester);
}

Future<void> _tap(WidgetTester tester, Finder finder) async {
  await tester.ensureVisible(finder);
  await tester.pump();
  await tester.tap(finder);
  await _frames(tester);
}

Future<void> _enterCode(WidgetTester tester) async {
  await tester.enterText(_key('code'), '123456');
  await _tap(tester, _key('confirm-code'));
}

void main() {
  testWidgets('host_page_opens_updates_tab_from_url_and_shows_generations', (
    tester,
  ) async {
    await _open(tester, _hub());

    expect(
      [for (final tab in tester.widgetList<Tab>(find.byType(Tab))) tab.text],
      ['Overview', 'Shell', 'Files', 'Updates'],
    );
    expect(tester.widget<TabBar>(find.byType(TabBar)).controller!.index, 3);
    expect(_key('updates:h-a'), findsOneWidget);
    expect(find.text('Generations'), findsOneWidget);
    expect(_in('generation:42', 'Generation 42'), findsOneWidget);
    expect(_in('generation:42', 'Current'), findsOneWidget);
    expect(_in('generation:41', 'Booted'), findsOneWidget);
    expect(
      _in(
        'generation:41',
        '${formatDate(_older)} · NixOS 26.05.20261201.abc1234',
      ),
      findsOneWidget,
    );
    expect(_in('generation:40', formatDate(1797000000)), findsOneWidget);
    expect(_key('rollback:42'), findsNothing);
    expect(_enabled(tester, 'rollback:41'), isTrue);
    // Newest first, as the hub sends them.
    expect(
      tester.getTopLeft(_key('generation:42')).dy,
      lessThan(tester.getTopLeft(_key('generation:41')).dy),
    );
  });

  testWidgets('rollback_confirms_asks_fresh_totp_and_posts_generation', (
    tester,
  ) async {
    final hub = _hub();
    hub.on(
      'POST',
      _rollback,
      (_) => hub.sent('POST', '/api/v1/auth/reauth').isEmpty
          ? FakeReply.error(403, 'reauth_required', 'a fresh code is needed')
          : const FakeReply(202, {'run_id': 'run-9'}),
    );
    await _open(tester, hub);

    await _tap(tester, _key('rollback:41'));
    expect(find.text('Roll back homelab?'), findsOneWidget);
    expect(
      find.text(
        'homelab switches to generation 41 (${formatDate(_older)}) now.',
      ),
      findsOneWidget,
    );
    await _tap(tester, _key('cancel-rollback'));
    expect(hub.sent('POST', _rollback), isEmpty);

    await _tap(tester, _key('rollback:41'));
    final reads = hub.sent('GET', _updates).length;
    await _tap(tester, _key('confirm-rollback'));
    await _enterCode(tester);

    expect(hub.sent('POST', _rollback), hasLength(2));
    expect(hub.sent('POST', _rollback).last.json, {'generation': 41});
    expect(find.text('Roll back homelab?'), findsNothing);
    // The card learns of the run without waiting for its event.
    expect(hub.sent('GET', _updates).length, greaterThan(reads));
  });

  for (final (label, isHubHost, warning) in [
    (
      'a_host',
      false,
      'If this generation is from before HaruIncus 1.0, going forward again '
          'needs SSH.',
    ),
    (
      'the_hub_host',
      true,
      'This host runs the hub. If this generation is from before HaruIncus 1.0, '
          'the other hosts can go offline too, and going forward again needs '
          'SSH.',
    ),
  ]) {
    testWidgets('rollback_of_${label}_says_that_it_can_be_one_way', (
      tester,
    ) async {
      final update = hostUpdate('h-a', 'homelab', isHubHost: isHubHost);
      await _open(tester, _hub(update: update), size: narrow);
      await _tap(tester, _key('rollback:41'));
      expect(find.text(warning), findsOneWidget);
      expect(find.textContaining('HaruIncus 1.0'), findsOneWidget);
      expect(_enabled(tester, 'confirm-rollback'), isTrue);
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('cancelled_code_keeps_the_rollback_dialog', (tester) async {
    final hub = _hub()
      ..reply(
        'POST',
        _rollback,
        FakeReply.error(403, 'reauth_required', 'a fresh code is needed'),
      );
    await _open(tester, hub);
    await _tap(tester, _key('rollback:41'));
    await _tap(tester, _key('confirm-rollback'));
    await _tap(tester, _key('cancel-code'));

    expect(hub.sent('POST', _rollback), hasLength(1));
    expect(find.text('Roll back homelab?'), findsOneWidget);
    expect(_enabled(tester, 'confirm-rollback'), isTrue);
  });

  testWidgets('rollback_conflict_is_shown_in_the_dialog', (tester) async {
    final hub = _hub()
      ..reply('POST', _rollback, FakeReply.error(409, 'conflict', _busy));
    await _open(tester, hub);
    await _tap(tester, _key('rollback:41'));
    await _tap(tester, _key('confirm-rollback'));

    expect(find.text(_busy), findsOneWidget);
    expect(_enabled(tester, 'confirm-rollback'), isTrue);
    await _tap(tester, _key('cancel-rollback'));
    expect(find.text('Roll back homelab?'), findsNothing);
  });

  testWidgets('a_sent_rollback_keeps_its_dialog_until_the_answer', (
    tester,
  ) async {
    final answer = Completer<void>();
    final hub = _hub()..hold('POST', _rollback, answer.future);
    await _open(tester, hub);
    await _tap(tester, _key('rollback:41'));
    await _tap(tester, _key('confirm-rollback'));

    expect(_enabled(tester, 'confirm-rollback'), isFalse);
    expect(_enabled(tester, 'cancel-rollback'), isFalse);
    await tester.binding.handlePopRoute(); // Android's Back
    await _frames(tester);
    expect(find.text('Roll back homelab?'), findsOneWidget);

    answer.complete();
    await _frames(tester);
    expect(find.text('Roll back homelab?'), findsNothing);
  });

  testWidgets('no_rollback_during_a_rollout', (tester) async {
    await _open(tester, _hub(active: rollout(['h-a'])));

    expect(_enabled(tester, 'rollback:41'), isFalse);
    expect(_in('generations', _waitRollout), findsOneWidget);
  });

  testWidgets('no_rollback_while_the_host_has_a_run', (tester) async {
    final run = updateRun('run-1', 'h-a');
    final hub = _hub(update: hostUpdate('h-a', 'homelab', activeRun: run))
      ..reply(
        'GET',
        '$_updates/runs/run-1',
        FakeReply(200, {...run, 'log': ''}),
      );
    await _open(tester, hub);

    expect(_enabled(tester, 'rollback:41'), isFalse);
    expect(
      _in('generations', 'Wait until the current run is done.'),
      findsOneWidget,
    );
  });

  testWidgets('generations_are_read_again_when_a_run_of_the_host_ends', (
    tester,
  ) async {
    final hub = _hub();
    final events = FakeEvents();
    await _open(tester, hub, events: events);
    hub.reply(
      'GET',
      _generations,
      FakeReply(200, [hostGeneration(43, current: true), ..._three]),
    );

    Future<void> run(String hostId, String state) async {
      events.emit({
        'type': 'update.run',
        'run': updateRun('run-1', hostId, state: state),
      });
      await deliver(tester);
      await _frames(tester);
    }

    await run('h-a', 'running');
    await run('h-b', 'succeeded');
    expect(hub.sent('GET', _generations), hasLength(1));

    await run('h-a', 'succeeded');
    expect(hub.sent('GET', _generations), hasLength(2));
    expect(_key('generation:43'), findsOneWidget);
  });

  testWidgets('unconfigured_host_hides_rollback_button_but_still_lists', (
    tester,
  ) async {
    await _open(
      tester,
      _hub(update: hostUpdate('h-a', 'homelab', configured: false)),
    );

    expect(_in('updates:h-a', 'Updates not configured'), findsOneWidget);
    expect(_key('generation:41'), findsOneWidget);
    expect(find.text('Roll back'), findsNothing);
  });

  testWidgets('offline_host_shows_offline_notice_instead_of_generations', (
    tester,
  ) async {
    final hub = _hub(online: false);
    final events = FakeEvents();
    await _open(tester, hub, events: events);

    expect(_key('updates:h-a'), findsOneWidget);
    expect(_in('generations', _offline), findsOneWidget);
    expect(_key('generation:41'), findsNothing);
    expect(hub.sent('GET', _generations), isEmpty);

    hub.reply('GET', '/api/v1/hosts', FakeReply(200, [host('h-a', 'homelab')]));
    events.emit({
      'type': 'host.status',
      'host_id': 'h-a',
      'status': {'state': 'online'},
    });
    await deliver(tester);
    await _frames(tester);
    expect(_key('generation:41'), findsOneWidget);
  });

  testWidgets('an_agent_from_before_updates_gets_a_notice_until_updated', (
    tester,
  ) async {
    final hub = _hub()
      ..reply(
        'GET',
        _generations,
        FakeReply.error(409, 'agent_too_old', 'update the agent on homelab'),
      );
    final events = FakeEvents();
    await _open(tester, hub, events: events);

    expect(_in('generations', _tooOld), findsOneWidget);
    expect(find.textContaining('update the agent'), findsNothing);
    expect(find.text('Try again'), findsNothing);

    // Its newer agent connects.
    hub.reply('GET', _generations, FakeReply(200, _three));
    events.emit({
      'type': 'host.status',
      'host_id': 'h-a',
      'status': {'state': 'online'},
    });
    await deliver(tester);
    await _frames(tester);
    expect(_key('generation:41'), findsOneWidget);
  });

  testWidgets('failed_read_offers_to_try_again', (tester) async {
    final hub = _hub()
      ..reply(
        'GET',
        _generations,
        FakeReply.error(504, 'timeout', 'the host did not answer'),
      );
    await _open(tester, hub);
    expect(
      find.text("Couldn't load generations: the host did not answer"),
      findsOneWidget,
    );

    hub.reply('GET', _generations, const FakeReply(200, <Object>[]));
    await _tap(tester, find.text('Try again'));
    expect(
      _in('generations', 'No NixOS generations on this host.'),
      findsOneWidget,
    );
  });

  testWidgets('a_failed_reload_keeps_the_list_as_out_of_date', (tester) async {
    final hub = _hub();
    final events = FakeEvents();
    await _open(tester, hub, events: events);
    hub.reply(
      'GET',
      _generations,
      FakeReply.error(504, 'timeout', 'the host did not answer'),
    );
    events.emit({
      'type': 'update.run',
      'run': updateRun('run-1', 'h-a', state: 'failed'),
    });
    await deliver(tester);
    await _frames(tester);

    expect(find.text('Out of date: the host did not answer'), findsOneWidget);
    expect(_key('generation:41'), findsOneWidget);
  });

  testWidgets('phone_layout_fits_without_overflow', (tester) async {
    final many = [
      hostGeneration(130, booted: true),
      for (var n = 129; n > 100; n--) hostGeneration(n),
      // Back on an old one: still in sight.
      hostGeneration(100, current: true),
      hostGeneration(99),
    ];
    final hub = _hub(
      update: hostUpdate(
        'h-a',
        'homelab',
        inputs: [flakeInput('incus-ui'), flakeInput('nixpkgs')],
        rebootNeeded: true,
        allowReboot: false,
        rebootNote: 'Flash the new boot image, then restart the phone.',
      ),
      active: rollout(['h-a']),
      generations: many,
    );
    await _open(tester, hub, size: narrow);

    expect(tester.takeException(), isNull);
    expect(_key('generation:130'), findsOneWidget);
    expect(_key('generation:121'), findsOneWidget);
    expect(_key('generation:120'), findsNothing);
    expect(_key('generation:100'), findsOneWidget);
    await _tap(tester, find.text('Show all 32'));
    expect(_key('generation:99'), findsOneWidget);
    await tester.ensureVisible(_key('generation:99'));
    await _frames(tester);
    expect(tester.takeException(), isNull);
  });

  testWidgets('a_cleanup_names_what_goes_and_follows_it_to_its_end', (
    tester,
  ) async {
    final hub = _hub(cleanup: hostCleanup(removable: [3, 1]));
    await _open(tester, hub);
    expect(_key('last-cleanup'), findsNothing);
    expect(
      find.descendant(
        of: _key('cleanup'),
        matching: find.textContaining('newest 5 generations stay'),
      ),
      findsOneWidget,
    );

    await _tap(tester, _key('clean-up'));
    expect(find.textContaining('2 generations for good: 3, 1.'), findsOne);
    expect(hub.sent('POST', _cleanup), isEmpty);
    hub.reply(
      'POST',
      _cleanup,
      FakeReply.error(403, 'reauth_required', 'enter a code'),
    );
    await _tap(tester, _key('confirm-cleanup'));
    hub
      ..reply('POST', _cleanup, const FakeReply(202, {'job_id': 'job-9'}))
      ..reply(
        'GET',
        _cleanup,
        FakeReply(200, hostCleanup(last: cleanupRun(state: 'running'))),
      );
    await _enterCode(tester);
    expect(hub.sent('POST', _cleanup).last.json, {
      'generations': [3, 1],
    });
    expect(_in('cleanup', 'Cleaning up…'), findsOneWidget);
    expect(_enabled(tester, 'clean-up'), isFalse);

    // No event tells of the end of one that the host started.
    hub.reply('GET', _cleanup, FakeReply(200, hostCleanup(last: cleanupRun())));
    final read = hub.sent('GET', _generations).length;
    await tester.pump(const Duration(seconds: 5));
    await _frames(tester);
    final when = formatDate(1797742860);
    expect(
      _in(
        'cleanup',
        'Last cleanup ($when): 4.2 GiB freed, 2 generations deleted.',
      ),
      findsOneWidget,
    );
    expect(hub.sent('GET', _generations), hasLength(read + 1));
    await _tap(tester, _key('cleanup-log'));
    expect(
      find.text('==> Deleting what nothing uses from the Nix store'),
      findsOneWidget,
    );
  });

  testWidgets('a_cleanup_that_failed_says_why', (tester) async {
    final last = cleanupRun(state: 'failed', error: 'no space');
    await _open(
      tester,
      _hub(cleanup: hostCleanup(automatic: false, last: last)),
    );
    final when = formatDate(1797742860);
    expect(
      _in('cleanup', 'The last cleanup ($when) failed: no space'),
      findsOneWidget,
    );
    await _tap(tester, _key('clean-up'));
    expect(find.textContaining('no old generations to delete'), findsOneWidget);
  });

  testWidgets('no_cleanup_during_a_run_nor_where_it_is_not_possible', (
    tester,
  ) async {
    final run = updateRun('r-1', 'h-a');
    await _open(
      tester,
      _hub(update: hostUpdate('h-a', 'homelab', activeRun: run)),
    );
    expect(_enabled(tester, 'clean-up'), isFalse);
  });

  for (final (name, code, shown) in [
    ('an_older_hub', 'not_found', findsNothing),
    ('an_older_agent', 'agent_too_old', findsOneWidget),
  ]) {
    testWidgets('${name}_offers_no_cleanup', (tester) async {
      final hub = _hub()
        ..reply('GET', _cleanup, FakeReply.error(409, code, 'no cleanups'));
      await _open(tester, hub);
      expect(_key('generation:42'), findsOneWidget);
      expect(_key('cleanup'), shown);
      expect(_key('clean-up'), findsNothing);
    });
  }

  testWidgets('a_host_without_updates_has_no_cleanup', (tester) async {
    final hub = _hub(update: hostUpdate('h-a', 'homelab', configured: false));
    await _open(tester, hub);
    expect(_key('cleanup'), findsNothing);
    expect(hub.sent('GET', _cleanup), isEmpty);
  });
}
