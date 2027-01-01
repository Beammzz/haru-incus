import 'dart:async';

import 'package:incusui/features/shell_layout/widgets/sidebar.dart';
import 'package:dio/dio.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/hosts/widgets/host_page.dart';
import 'package:incusui/router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _updates = '/api/v1/updates';
const _check = '$_updates/check';
const _rollout = '$_updates/rollout';
const _run = '$_updates/runs/run-1';
const _update = '/api/v1/hosts/h-a/update';
const _preview = '$_update/preview';
const _reboot = '/api/v1/hosts/h-a/reboot';

final _incusUi = flakeInput('incus-ui');
final _nixpkgs = flakeInput('nixpkgs', latest: '3333333cccc');
final _current = flakeInput('incus-ui', latest: '1111111aaaa');

final _homelab = hostUpdate('h-a', 'homelab', inputs: [_incusUi, _nixpkgs]);

FakeHub _hub(
  List<Map<String, Object?>> hosts, {
  Map<String, Object?>? active,
  Map<String, Object?>? last,
}) => signedInHub()
  ..reply('GET', _updates, updatesReply(hosts, active: active, last: last))
  ..reply('POST', '/api/v1/auth/reauth', const FakeReply(204))
  ..reply('POST', _preview, _previewReply());

FakeReply _previewReply({
  List<String> build = const ['incus-ui-agent-0.6.0'],
  List<String> fetch = const ['glibc-2.42', 'openssl-3.6.0'],
}) => FakeReply(200, {
  'scope': 'incus_ui',
  'inputs': [_incusUi],
  'to_build': build,
  'to_fetch': fetch,
  'download_size': '12.34 MiB',
  'unpacked_size': '56.78 MiB',
  'raw_output': 'these derivations will be built:\n  raw line',
});

FakeReply _runReply(String log, {String state = 'running'}) =>
    FakeReply(200, {...updateRun('run-1', 'h-a', state: state), 'log': log});

/// A hub that only has [working] in order: any other request gets [_answer], or
/// none at all if that is null.
class _BrokenHub extends FakeHub {
  _BrokenHub(this._answer, Map<String, FakeReply> working) {
    for (final MapEntry(:key, :value) in working.entries) {
      final [method, path] = key.split(' ');
      reply(method, path, value);
    }
  }

  final FakeReply? _answer;
  final _working = <String>{};

  @override
  void on(String method, String path, FakeHandler handler) {
    _working.add('$method $path');
    super.on(method, path, handler);
  }

  @override
  void onRequest(RequestOptions options, RequestInterceptorHandler handler) {
    if (!_working.contains('${options.method} ${options.path}')) {
      final answer = _answer;
      if (answer == null) {
        hang(options.method, options.path);
      } else {
        super.on(options.method, options.path, (_) => answer);
      }
    }
    super.onRequest(options, handler);
  }
}

/// Refuses `POST` [path] until a code was sent, then answers [reply].
void _needsCode(FakeHub hub, String path, FakeReply reply) => hub.on(
  'POST',
  path,
  (_) => hub.sent('POST', '/api/v1/auth/reauth').isEmpty
      ? FakeReply.error(403, 'reauth_required', 'a fresh TOTP code is needed')
      : reply,
);

Finder _key(String value) => find.byKey(ValueKey(value));

/// [text] in the card of host [id].
Finder _inCard(String id, String text) =>
    find.descendant(of: _key('updates:$id'), matching: find.text(text));

bool _enabled(WidgetTester tester, String key) =>
    tester.widget<ButtonStyleButton>(_key(key)).enabled;

/// Enough for a route, a dialog and replies. A running update shows a spinner,
/// so the page doesn't settle then.
Future<void> _frames(WidgetTester tester) async {
  for (var i = 0; i < 8; i++) {
    await tester.pump(const Duration(milliseconds: 100));
  }
}

Future<void> _openPage(
  WidgetTester tester,
  FakeHub hub, {
  FakeEvents? events,
  Size size = wide,
}) async {
  await pumpApp(tester, hub: hub, events: events, size: size);
  ProviderScope.containerOf(tester.element(find.byType(MaterialApp)))
      .read(routerProvider)
      .go('/updates');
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

/// What the open log shows.
String _log(WidgetTester tester) => [
  for (final line in tester.widgetList<Text>(
    find.descendant(of: _key('log-lines'), matching: find.byType(Text)),
  ))
    line.data!,
].reversed.join('\n');

Map<String, Object?> _chunk(String text) => {
  'type': 'update.log',
  'run_id': 'run-1',
  'host_id': 'h-a',
  'chunk': text,
};

void main() {
  for (final (label, size, bar) in [
    ('wide', wide, Sidebar),
    ('narrow', narrow, NavigationBar),
  ]) {
    testWidgets('sidebar_and_bottom_bar_show_updates_badge_count ($label)', (
      tester,
    ) async {
      final hub = _hub([
        _homelab,
        hostUpdate('h-b', 'phone-1', inputs: [_nixpkgs]),
        hostUpdate('h-c', 'phone-2', inputs: [_current]),
        // Left over from before its updates were turned off.
        hostUpdate('h-d', 'phone-3', configured: false, inputs: [_incusUi]),
      ]);
      final events = FakeEvents();
      await pumpApp(tester, hub: hub, events: events, size: size);

      Finder inBar(String text) =>
          find.descendant(of: find.byType(bar), matching: find.text(text));
      final labels = [
        for (final text in ['Instances', 'Hosts', 'Updates', 'Settings'])
          size == wide
              ? tester.getCenter(sidebarPage(text)).dy
              : tester.getCenter(inBar(text)).dx,
      ];
      expect(labels, [...labels]..sort());
      expect(inBar('2'), findsOneWidget);

      await tester.tap(inBar('Updates'));
      await tester.pumpAndSettle();
      expect(_key('updates:h-a'), findsOneWidget);

      hub.reply(
        'GET',
        _updates,
        updatesReply([
          hostUpdate('h-a', 'homelab', inputs: [_current]),
        ]),
      );
      events.emit({'type': 'update.status', 'host_id': 'h-a'});
      await deliver(tester);
      await tester.pumpAndSettle();
      expect(inBar('2'), findsNothing);
      expect(inBar('0'), findsNothing);
      expect(_inCard('h-a', 'Up to date'), findsOneWidget);
    });
  }

  testWidgets(
    'lists_hosts_with_up_to_date_available_unconfigured_and_old_agent_states',
    (tester) async {
      final hub = _hub([
        {..._homelab, 'is_hub_host': true},
        hostUpdate('h-b', 'phone-1', inputs: [_current]),
        hostUpdate('h-c', 'phone-2', configured: false, checked: false),
        hostUpdate(
          'h-d',
          'old-1',
          configured: false,
          agentTooOld: true,
          checked: false,
        ),
        hostUpdate('h-e', 'away-1', online: false, inputs: [_incusUi]),
        // Not seen since the hub started: what it can do is unknown.
        hostUpdate(
          'h-f',
          'away-2',
          online: false,
          configured: false,
          checked: false,
        ),
        hostUpdate('h-g', 'broken-1', checkError: 'no network'),
        hostUpdate('h-h', 'new-1', checked: false),
      ])..reply('POST', _check, const FakeReply(202));
      await _openPage(tester, hub);

      expect(_inCard('h-a', 'Hub'), findsOneWidget);
      expect(_inCard('h-a', 'HaruIncus update available'), findsOneWidget);
      expect(
        find.descendant(
          of: _key('updates:h-a'),
          matching: find.textContaining('1111111 → 2222222'),
        ),
        findsOneWidget,
      );
      // The other inputs only after a tap.
      expect(find.textContaining('1111111 → 3333333'), findsNothing);
      await _tap(tester, _inCard('h-a', 'System updates available (1 input)'));
      expect(find.textContaining('1111111 → 3333333'), findsOneWidget);

      expect(_inCard('h-b', 'Up to date'), findsOneWidget);
      expect(_inCard('h-b', 'Hub'), findsNothing);
      // Still possible: an update may have failed after the lock was written.
      expect(_enabled(tester, 'update-all:h-b'), isTrue);

      expect(_inCard('h-c', 'Updates not configured'), findsOneWidget);
      expect(
        find.descendant(
          of: _key('updates:h-c'),
          matching: find.textContaining('services.incus-ui-agent.update'),
        ),
        findsOneWidget,
      );
      expect(_inCard('h-d', 'Agent too old for updates'), findsOneWidget);
      for (final id in ['h-c', 'h-d', 'h-f']) {
        expect(_key('update-all:$id'), findsNothing);
        expect(_key('preview:$id'), findsNothing);
      }

      expect(_inCard('h-e', 'Offline'), findsOneWidget);
      expect(_inCard('h-e', 'HaruIncus update available'), findsOneWidget);
      expect(_enabled(tester, 'update-incus_ui:h-e'), isFalse);
      expect(_enabled(tester, 'preview:h-e'), isFalse);
      expect(_inCard('h-f', 'Updates not configured'), findsNothing);

      expect(_inCard('h-h', 'Not checked yet'), findsOneWidget);

      expect(_inCard('h-g', 'Check failed: no network'), findsOneWidget);
      await _tap(tester, _key('retry-check:h-g'));
      expect(hub.sent('POST', _check).single.json, {'host_id': 'h-g'});
    },
  );

  testWidgets('empty_and_failed_lists_say_so', (tester) async {
    final hub = _hub([])
      ..reply('GET', _updates, FakeReply.error(500, 'internal', 'broken'));
    await _openPage(tester, hub);
    expect(find.textContaining('broken'), findsOneWidget);

    hub.reply('GET', _updates, updatesReply([]));
    await _tap(tester, find.text('Try again'));
    expect(find.textContaining('No hosts yet'), findsOneWidget);
    expect(_enabled(tester, 'update-all'), isFalse);
  });

  testWidgets('old_data_is_marked_when_a_refresh_fails', (tester) async {
    final hub = _hub([_homelab]);
    final events = FakeEvents();
    await _openPage(tester, hub, events: events);

    hub.reply('GET', _updates, FakeReply.error(500, 'internal', 'broken'));
    events.emit({'type': 'update.status', 'host_id': 'h-a'});
    await _frames(tester);
    expect(find.text('Out of date: broken'), findsOneWidget);
    expect(_key('updates:h-a'), findsOneWidget);
  });

  testWidgets('check_now_asks_for_all_hosts_and_shows_a_refusal', (
    tester,
  ) async {
    final hub = _hub([_homelab])..reply('POST', _check, const FakeReply(202));
    await _openPage(tester, hub);
    await _tap(tester, _key('check-now'));
    expect(hub.sent('POST', _check).single.json, isEmpty);

    hub.reply('POST', _check, FakeReply.error(500, 'internal', 'broken'));
    await _tap(tester, _key('check-now'));
    expect(find.textContaining('broken'), findsOneWidget);
  });

  testWidgets('the_host_name_opens_its_page', (tester) async {
    await _openPage(tester, _hub([_homelab]));
    await _tap(tester, _inCard('h-a', 'homelab'));
    final page = tester.widget<HostPage>(find.byType(HostPage));
    expect((page.hostId, page.tab), ('h-a', 'updates'));
    expect(tester.takeException(), isNull);
  });

  // The way out of a bad release: whatever else is broken, this must work.
  for (final (label, answer) in [
    ('fails', FakeReply.error(500, 'internal', 'broken')),
    ('answers nonsense', const FakeReply(200, 'nonsense')),
    ('never answers', null),
  ]) {
    for (final (name, size) in [('wide', wide), ('narrow', narrow)]) {
      testWidgets('an_update_starts_when_all_else_$label ($name)', (
        tester,
      ) async {
        final hub = _BrokenHub(answer, {
          'GET /api/v1/auth/me': const FakeReply(200, {
            'user': {'id': 1, 'username': 'owner'},
            'fresh': false,
          }),
          'GET $_updates': updatesReply([_homelab]),
          'POST /api/v1/auth/reauth': const FakeReply(204),
          'POST $_preview': _previewReply(),
        });
        _needsCode(hub, _update, const FakeReply(202, {'run_id': 'run-1'}));
        final events = FakeEvents()..refuse = true;
        await pumpApp(
          tester,
          hub: hub,
          events: events,
          size: size,
          settle: false,
        );
        await _frames(tester);

        // By the app's own navigation, as the owner would get there.
        await _tap(tester, find.text('Updates').last);
        await _tap(tester, _key('update-incus_ui:h-a'));
        await _tap(tester, _key('confirm-update'));
        await _enterCode(tester);
        expect(hub.sent('POST', _update).last.json, {'scope': 'incus_ui'});
        expect(find.byType(AlertDialog), findsNothing);
        expect(tester.takeException(), isNull);
      });
    }
  }

  testWidgets('manual_update_runs_preview_before_rebuild_and_asks_fresh_totp', (
    tester,
  ) async {
    final hub = _hub([_homelab]);
    final answer = Completer<void>();
    hub.hold('POST', _preview, answer.future);
    _needsCode(hub, _update, const FakeReply(202, {'run_id': 'run-1'}));
    await _openPage(tester, hub);

    await _tap(tester, _key('update-incus_ui:h-a'));
    expect(hub.sent('POST', _preview).single.json, {'scope': 'incus_ui'});
    // A dry build may take 10 minutes on a phone.
    expect(
      hub.sent('POST', _preview).single.options.receiveTimeout,
      greaterThan(const Duration(minutes: 10)),
    );
    expect(_key('confirm-update'), findsNothing);

    answer.complete();
    await _frames(tester);
    final dialog = find.byType(AlertDialog);
    Finder inDialog(String text) =>
        find.descendant(of: dialog, matching: find.textContaining(text));
    expect(inDialog('1111111 → 2222222'), findsOneWidget);
    expect(inDialog('incus-ui-agent-0.6.0'), findsOneWidget);
    expect(inDialog('To download (2)'), findsOneWidget);
    expect(inDialog('12.34 MiB'), findsOneWidget);
    expect(inDialog('56.78 MiB'), findsOneWidget);
    expect(inDialog('glibc-2.42'), findsNothing);
    await _tap(tester, inDialog('To download (2)'));
    expect(inDialog('glibc-2.42'), findsOneWidget);
    expect(inDialog('raw line'), findsNothing);
    await _tap(tester, inDialog('Full output'));
    expect(inDialog('raw line'), findsOneWidget);
    expect(hub.sent('POST', _update), isEmpty);

    await _tap(tester, _key('confirm-update'));
    expect(find.text('Enter a new code'), findsOneWidget);
    await _enterCode(tester);
    expect(hub.sent('POST', _update), hasLength(2));
    expect(hub.sent('POST', _update).last.json, {'scope': 'incus_ui'});
    expect(dialog, findsNothing);
  });

  testWidgets('without_a_code_nothing_starts_and_a_refusal_is_shown', (
    tester,
  ) async {
    final hub = _hub([_homelab]);
    _needsCode(hub, _update, const FakeReply(202, {'run_id': 'run-1'}));
    await _openPage(tester, hub);
    await _tap(tester, _key('update-all:h-a'));
    await _tap(tester, _key('confirm-update'));
    await _tap(tester, _key('cancel-code'));
    expect(hub.sent('POST', _update), hasLength(1));
    expect(_key('confirm-update'), findsOneWidget);

    hub.reply(
      'POST',
      _update,
      FakeReply.error(409, 'conflict', 'a rollout is already running'),
    );
    await _tap(tester, _key('confirm-update'));
    expect(find.text('a rollout is already running'), findsOneWidget);
    expect(_enabled(tester, 'confirm-update'), isTrue);
  });

  testWidgets(
    'standalone_preview_is_reused_by_manual_update_without_second_call',
    (tester) async {
      final hub = _hub([_homelab]);
      final events = FakeEvents();
      await _openPage(tester, hub, events: events);

      Future<void> preview(String scope) async {
        await _tap(tester, _key('preview:h-a'));
        await _tap(tester, _key('preview-$scope:h-a'));
      }

      await preview('incus_ui');
      expect(find.textContaining('incus-ui-agent-0.6.0'), findsOneWidget);
      // It only looks.
      expect(_key('confirm-update'), findsNothing);
      await _tap(tester, _key('close-preview'));

      await _tap(tester, _key('update-incus_ui:h-a'));
      expect(_key('confirm-update'), findsOneWidget);
      expect(hub.sent('POST', _preview), hasLength(1));
      await _tap(tester, _key('close-preview'));

      // The other scope is another preview.
      await preview('all');
      expect(hub.sent('POST', _preview), hasLength(2));
      await _tap(tester, _key('close-preview'));

      // News about another host changes nothing, about this one it does.
      events.emit({'type': 'update.status', 'host_id': 'h-b'});
      await _frames(tester);
      await preview('incus_ui');
      expect(hub.sent('POST', _preview), hasLength(2));
      await _tap(tester, _key('close-preview'));
      events.emit({
        'type': 'update.run',
        'run': updateRun('run-9', 'h-a', state: 'succeeded'),
      });
      await _frames(tester);
      await preview('incus_ui');
      expect(hub.sent('POST', _preview), hasLength(3));
    },
  );

  testWidgets(
    'preview_failure_offers_retry_and_proceed_anyway_and_closing_ignores_late_reply',
    (tester) async {
      final hub = _hub([_homelab])
        ..reply('POST', _update, const FakeReply(202, {'run_id': 'run-1'}))
        ..reply(
          'POST',
          _preview,
          FakeReply.error(502, 'agent_error', 'evaluation failed'),
        );
      await _openPage(tester, hub);

      await _tap(tester, _key('update-incus_ui:h-a'));
      expect(find.text('evaluation failed'), findsOneWidget);
      expect(_key('proceed-anyway'), findsOneWidget);

      // Closed while it runs: what comes later is for nobody.
      final late = Completer<void>();
      hub.hold('POST', _preview, late.future);
      await _tap(tester, _key('retry-preview'));
      expect(hub.sent('POST', _preview), hasLength(2));
      expect(find.text('evaluation failed'), findsNothing);
      await _tap(tester, _key('close-preview'));
      expect(find.byType(AlertDialog), findsNothing);
      late.complete();
      await _frames(tester);
      expect(tester.takeException(), isNull);
      expect(find.byType(AlertDialog), findsNothing);
      expect(find.text('evaluation failed'), findsNothing);

      await _tap(tester, _key('update-incus_ui:h-a'));
      expect(hub.sent('POST', _update), isEmpty);
      await _tap(tester, _key('proceed-anyway'));
      expect(hub.sent('POST', _update).single.json, {'scope': 'incus_ui'});
      expect(find.byType(AlertDialog), findsNothing);
    },
  );

  testWidgets('a_reopened_preview_joins_the_one_still_running', (tester) async {
    final hub = _hub([_homelab]);
    final answer = Completer<void>();
    hub.hold('POST', _preview, answer.future);
    await _openPage(tester, hub);

    await _tap(tester, _key('update-incus_ui:h-a'));
    await _tap(tester, _key('close-preview'));
    await _tap(tester, _key('update-incus_ui:h-a'));
    answer.complete();
    await _frames(tester);
    // The agent refuses a second one while the first runs.
    expect(hub.sent('POST', _preview), hasLength(1));
    expect(_key('confirm-update'), findsOneWidget);
  });

  group('log', () {
    final active = hostUpdate(
      'h-a',
      'homelab',
      inputs: [_incusUi],
      activeRun: updateRun('run-1', 'h-a'),
    );

    testWidgets('live_log_loads_history_and_appends_update_log_events', (
      tester,
    ) async {
      final hub = _hub([active])
        ..reply('GET', _run, _runReply('building\n\x1B[32mgreen\x1B[0m\n'));
      final events = FakeEvents();
      await _openPage(tester, hub, events: events);
      expect(_log(tester), 'building\ngreen');
      for (final key in ['update-incus_ui:h-a', 'update-all:h-a']) {
        expect(_enabled(tester, key), isFalse);
      }

      events.emit(_chunk('switching\n'));
      events.emit({..._chunk('not mine\n'), 'run_id': 'run-2'});
      await _frames(tester);
      expect(_log(tester), 'building\ngreen\nswitching');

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
      await _tap(tester, _key('log-copy'));
      expect(copied, 'building\ngreen\nswitching');

      // At its end the stored log is read once more, and stays open.
      final done = updateRun('run-1', 'h-a', state: 'succeeded');
      hub
        ..reply('GET', _run, _runReply('all of it\n', state: 'succeeded'))
        ..reply(
          'GET',
          _updates,
          updatesReply([
            hostUpdate('h-a', 'homelab', inputs: [_current], lastRun: done),
          ]),
        );
      events.emit({'type': 'update.run', 'run': done});
      await _frames(tester);
      expect(_log(tester), 'all of it');
      expect(hub.sent('GET', _run), hasLength(2));
      expect(find.textContaining('Update of HaruIncus done'), findsOneWidget);
    });

    testWidgets('chunks_around_the_load_are_neither_lost_nor_doubled', (
      tester,
    ) async {
      final answer = Completer<void>();
      final hub = _hub([active])
        ..hold('GET', _run, answer.future)
        ..reply('GET', _run, _runReply('one\ntwo\n'));
      final events = FakeEvents();
      await _openPage(tester, hub, events: events);

      // `two` was stored before the hub read the log, `three` after it.
      events
        ..emit(_chunk('two\n'))
        ..emit(_chunk('three\n'));
      await _frames(tester);
      answer.complete();
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 10));
      expect(_log(tester), 'one\ntwo\nthree');
      await tester.pump(const Duration(seconds: 3));

      // Once settled, a line that is there already is a new one.
      events.emit(_chunk('three\n'));
      await _frames(tester);
      expect(_log(tester), 'one\ntwo\nthree\nthree');
    });

    testWidgets('an_event_that_trails_the_history_is_not_doubled', (
      tester,
    ) async {
      final hub = _hub([active])..reply('GET', _run, _runReply('one\ntwo\n'));
      final events = FakeEvents();
      await pumpApp(tester, hub: hub, events: events);
      ProviderScope.containerOf(tester.element(find.byType(MaterialApp)))
          .read(routerProvider)
          .go('/updates');
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 10));
      events.emit(_chunk('two\n'));
      await deliver(tester);
      await deliver(tester);
      expect(_log(tester), 'one\ntwo');
    });

    testWidgets('a_reconnect_reads_the_log_again', (tester) async {
      final hub = _hub([active])..reply('GET', _run, _runReply('one\n'));
      final events = FakeEvents();
      await _openPage(tester, hub, events: events);
      hub.reply('GET', _run, _runReply('one\nmissed\n'));
      unawaited(events.drop()); // its close waits for the real event loop
      await tester.pump(const Duration(seconds: 2));
      await _frames(tester);
      expect(_log(tester), 'one\nmissed');
    });

    testWidgets('an_end_heard_of_late_and_a_new_run_read_the_right_log', (
      tester,
    ) async {
      final hub = _hub([active])..reply('GET', _run, _runReply('one\n'));
      final events = FakeEvents();
      await _openPage(tester, hub, events: events);

      // Another event brings the end along before the run's own does.
      final done = updateRun('run-1', 'h-a', state: 'succeeded');
      hub
        ..reply('GET', _run, _runReply('one\ntwo\n', state: 'succeeded'))
        ..reply(
          'GET',
          _updates,
          updatesReply([hostUpdate('h-a', 'homelab', lastRun: done)]),
        );
      events.emit({'type': 'update.status', 'host_id': 'h-a'});
      await _frames(tester);
      expect(_log(tester), 'one\ntwo');

      final next = updateRun('run-2', 'h-a', kind: 'rollback', scope: null);
      hub
        ..reply(
          'GET',
          '$_updates/runs/run-2',
          FakeReply(200, {...next, 'log': 'back\n'}),
        )
        ..reply(
          'GET',
          _updates,
          updatesReply([hostUpdate('h-a', 'homelab', activeRun: next)]),
        );
      events.emit({'type': 'update.run', 'run': next});
      await _frames(tester);
      expect(find.text('Rolling back…'), findsOneWidget);
      expect(_log(tester), 'back');
      expect(tester.takeException(), isNull);
    });

    testWidgets('scrolled_up_it_stays_put_until_the_end_is_wanted', (
      tester,
    ) async {
      final hub = _hub([active])
        ..reply(
          'GET',
          _run,
          _runReply([for (var i = 0; i < 200; i++) 'line $i\n'].join()),
        );
      final events = FakeEvents();
      await _openPage(tester, hub, events: events);
      expect(find.text('line 199'), findsOneWidget);

      await tester.drag(_key('log-lines'), const Offset(0, 400));
      await _frames(tester);
      expect(find.text('line 199'), findsNothing);
      final shown = _log(tester);
      events.emit(_chunk('line 200\n'));
      await _frames(tester);
      expect(_log(tester), shown);

      await _tap(tester, _key('log-end'));
      expect(find.text('line 200'), findsOneWidget);
      events.emit(_chunk('line 201\n'));
      await _frames(tester);
      expect(find.text('line 201'), findsOneWidget);
    });

    testWidgets('a_finished_run_shows_its_message_and_log_on_demand', (
      tester,
    ) async {
      final hub = _hub([
        hostUpdate(
          'h-a',
          'homelab',
          inputs: [_incusUi],
          lastRun: updateRun(
            'run-1',
            'h-a',
            state: 'failed',
            message: 'nix build failed',
          ),
        ),
      ])..reply('GET', _run, FakeReply.error(500, 'internal', 'broken'));
      await _openPage(tester, hub);
      expect(find.textContaining('nix build failed'), findsOneWidget);
      expect(hub.sent('GET', _run), isEmpty);

      await _tap(tester, _key('log-toggle:h-a'));
      expect(find.textContaining('broken'), findsOneWidget);
      hub.reply('GET', _run, _runReply('error: oh no\n', state: 'failed'));
      await _tap(tester, find.text('Try again'));
      expect(_log(tester), 'error: oh no');
      await _tap(tester, _key('log-toggle:h-a'));
      expect(_key('log-lines'), findsNothing);
    });
  });

  testWidgets('rollout_dialog_starts_update_all_and_banner_tracks_progress', (
    tester,
  ) async {
    final hosts = [
      _homelab,
      hostUpdate('h-b', 'phone-1', inputs: [_incusUi]),
      hostUpdate('h-c', 'phone-2', inputs: [_nixpkgs]),
    ];
    final hub = _hub(hosts);
    final events = FakeEvents();
    _needsCode(hub, _rollout, const FakeReply(202, {'rollout_id': 'ro-1'}));
    await _openPage(tester, hub, events: events);

    await _tap(tester, _key('update-all'));
    expect(find.text('homelab, phone-1'), findsOneWidget);
    expect(find.text('homelab, phone-1, phone-2'), findsOneWidget);
    await _tap(tester, _key('rollout-scope:all'));
    await _tap(tester, _key('confirm-rollout'));
    hub.reply(
      'GET',
      _updates,
      updatesReply(hosts, active: rollout(['h-a', 'h-b', 'h-c'])),
    );
    await _enterCode(tester);
    expect(hub.sent('POST', _rollout).last.json, {'scope': 'all'});
    expect(find.byType(AlertDialog), findsNothing);

    Finder banner(String text) =>
        find.descendant(of: _key('rollout-banner'), matching: find.text(text));
    expect(banner('Updating 1 of 3: homelab…'), findsOneWidget);
    expect(_enabled(tester, 'update-all'), isFalse);
    expect(_enabled(tester, 'update-all:h-c'), isFalse);

    hub.reply(
      'GET',
      _updates,
      updatesReply(hosts, active: rollout(['h-a', 'h-b', 'h-c'], index: 1)),
    );
    events.emit({
      'type': 'update.rollout',
      'rollout': rollout(['h-a', 'h-b', 'h-c'], index: 1),
    });
    await _frames(tester);
    expect(banner('Updating 2 of 3: phone-1…'), findsOneWidget);
    expect(banner('homelab: done'), findsOneWidget);
    expect(banner('phone-1: updating'), findsOneWidget);
    expect(banner('phone-2: waiting'), findsOneWidget);

    final failed = rollout(
      ['h-a', 'h-b', 'h-c'],
      index: 1,
      state: 'failed',
      message: 'nix build failed',
    );
    hub.reply('GET', _updates, updatesReply(hosts, last: failed));
    events.emit({'type': 'update.rollout', 'rollout': failed});
    await _frames(tester);
    expect(banner('Update all stopped at phone-1 (2 of 3)'), findsOneWidget);
    expect(banner('nix build failed'), findsOneWidget);
    expect(banner('phone-1: failed'), findsOneWidget);
    expect(banner('phone-2: not started'), findsOneWidget);
    expect(_enabled(tester, 'update-all'), isTrue);
  });

  testWidgets('the_rollout_dialog_follows_checks_that_end_while_it_is_open', (
    tester,
  ) async {
    Map<String, Object?> phone(List<Map<String, Object?>> inputs) =>
        hostUpdate('h-b', 'phone-1', inputs: inputs);
    final hub = _hub([_homelab, phone(const [])]);
    final events = FakeEvents();
    await _openPage(tester, hub, events: events);
    await _tap(tester, _key('update-all'));

    Finder shown(String scope, String hosts) => find.descendant(
      of: _key('rollout-scope:$scope'),
      matching: find.text(hosts),
    );
    Finder button(String label) => find.descendant(
      of: _key('confirm-rollout'),
      matching: find.text(label),
    );
    expect(shown('incus_ui', 'homelab'), findsOneWidget);
    expect(button('Update 1 host'), findsOneWidget);

    Future<void> checked(List<Map<String, Object?>> hosts) async {
      hub.reply('GET', _updates, updatesReply(hosts));
      events.emit({'type': 'update.status', 'host_id': 'h-b'});
      await _frames(tester);
    }

    await checked([
      _homelab,
      phone([_incusUi]),
    ]);
    expect(shown('incus_ui', 'homelab, phone-1'), findsOneWidget);
    expect(shown('all', 'homelab, phone-1'), findsOneWidget);
    expect(button('Update 2 hosts'), findsOneWidget);

    // What was chosen has nothing left: not silently the other one.
    await checked([
      hostUpdate('h-a', 'homelab', inputs: [_nixpkgs]),
      phone(const []),
    ]);
    expect(shown('incus_ui', 'No host has such an update.'), findsOneWidget);
    expect(_enabled(tester, 'confirm-rollout'), isFalse);
    await _tap(tester, _key('rollout-scope:all'));
    expect(button('Update 1 host'), findsOneWidget);
    expect(_enabled(tester, 'confirm-rollout'), isTrue);

    await checked([hostUpdate('h-a', 'homelab'), phone(const [])]);
    expect(button('Nothing to update'), findsOneWidget);
    expect(_enabled(tester, 'confirm-rollout'), isFalse);
    expect(hub.sent('POST', _rollout), isEmpty);
  });

  testWidgets('a_failed_rollout_is_over_once_its_host_ran_again', (
    tester,
  ) async {
    final hub = _hub([
      {
        ..._homelab,
        'last_run': updateRun(
          'run-2',
          'h-a',
          state: 'succeeded',
          startedAt: fiveMinutesAgo() + 60,
        ),
      },
    ], last: rollout(['h-a'], state: 'failed', message: 'nix build failed'));
    await _openPage(tester, hub);
    expect(_key('updates:h-a'), findsOneWidget);
    expect(_key('rollout-banner'), findsNothing);
  });

  testWidgets('reboot_button_vs_manual_reboot_note_banner', (tester) async {
    final hub = _hub([
      hostUpdate('h-a', 'homelab', rebootNeeded: true),
      hostUpdate(
        'h-b',
        'phone-1',
        rebootNeeded: true,
        allowReboot: false,
        rebootNote: 'Flash boot.img from the laptop.',
      ),
      hostUpdate('h-c', 'phone-2', rebootNeeded: true, allowReboot: false),
      hostUpdate('h-d', 'phone-3'),
    ]);
    final events = FakeEvents();
    _needsCode(hub, _reboot, const FakeReply(202, {'job_id': 'job-1'}));
    await _openPage(tester, hub, events: events);

    expect(find.text('Flash boot.img from the laptop.'), findsOneWidget);
    expect(
      _inCard('h-c', 'Reboot needed: update boot image manually'),
      findsOneWidget,
    );
    for (final id in ['h-b', 'h-c', 'h-d']) {
      expect(_key('reboot:$id'), findsNothing);
    }

    await _tap(tester, _key('reboot:h-a'));
    expect(hub.sent('POST', _reboot), isEmpty);
    await _tap(tester, _key('confirm'));
    await _enterCode(tester);
    expect(hub.sent('POST', _reboot), hasLength(2));
    expect(_enabled(tester, 'reboot:h-a'), isFalse);
    events.emit({
      'type': 'job.updated',
      'job': {
        'id': 'job-1',
        'kind': 'host.reboot',
        'host_id': 'h-a',
        'state': 'failure',
        'message': 'an update is running',
      },
    });
    await _frames(tester);
    expect(find.text('Reboot homelab: an update is running'), findsOneWidget);
    expect(_enabled(tester, 'reboot:h-a'), isTrue);
  });

  testWidgets('phone_layout_fits_without_overflow', (tester) async {
    const long = 'a-host-with-a-rather-long-name-for-a-phone';
    final hosts = [
      hostUpdate(
        'h-a',
        long,
        isHubHost: true,
        inputs: [_incusUi, _nixpkgs],
        rebootNeeded: true,
        activeRun: updateRun('run-1', 'h-a'),
      ),
      hostUpdate(
        'h-b',
        'phone-1',
        checkError: 'could not reach the flake inputs in time',
        rebootNeeded: true,
        allowReboot: false,
      ),
      hostUpdate('h-c', 'phone-2', configured: false),
    ];
    final hub = _hub(hosts, active: rollout(['h-a', 'h-b', 'h-c']))
      ..reply('GET', _run, _runReply('${'x' * 300}\n'));
    await _openPage(tester, hub, size: narrow);
    expect(tester.takeException(), isNull);
    expect(_key('log-lines'), findsOneWidget);

    // The dialogs too.
    hub.reply(
      'GET',
      _updates,
      updatesReply([hosts.first..['active_run'] = null]),
    );
    final events = FakeEvents();
    await tester.pumpWidget(const SizedBox());
    await _openPage(tester, hub, events: events, size: narrow);
    await _tap(tester, _key('update-all'));
    expect(tester.takeException(), isNull);
    await _tap(tester, _key('cancel-rollout'));
    await _tap(tester, _key('update-all:h-a'));
    await _tap(tester, find.textContaining('To download'));
    await _tap(tester, find.text('Full output'));
    expect(tester.takeException(), isNull);
    expect(_key('confirm-update'), findsOneWidget);
  });
}
