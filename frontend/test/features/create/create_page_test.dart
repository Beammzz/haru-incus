import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/features/create/widgets/create_page.dart';
import 'package:incusui/features/instances/widgets/detail/instance_detail_page.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const createA = '/api/v1/hosts/h-a/instances';
const reauth = '/api/v1/auth/reauth';

Finder field(String key) => find.byKey(ValueKey(key));

Future<void> tap(WidgetTester tester, String key) async {
  await tester.ensureVisible(field(key));
  await tester.pump();
  await tester.tap(field(key));
  // Not `pumpAndSettle`: a running create may keep something moving.
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 400));
}

Future<void> type(WidgetTester tester, String key, String text) async {
  await tester.enterText(field(key), text);
  await tester.pump();
}

/// Open the dropdown [key] and take [item].
Future<void> pick(WidgetTester tester, String key, String item) async {
  await tap(tester, key);
  await tester.tap(find.text(item).last);
  await tester.pumpAndSettle();
}

/// The text of the input inside [key].
String typed(WidgetTester tester, String key) => tester
    .widget<EditableText>(
      find.descendant(of: field(key), matching: find.byType(EditableText)),
    )
    .controller
    .text;

bool canCreate(WidgetTester tester) =>
    tester.widget<FilledButton>(field('submit')).onPressed != null;

/// The hub takes a create and gives job `c1`.
FakeHub createHub() =>
    signedInHub()
      ..reply('POST', createA, const FakeReply(202, {'job_id': 'c1'}));

Future<FakeEvents> openCreate(
  WidgetTester tester,
  FakeHub hub, {
  Size size = wide,
}) async {
  final events = FakeEvents();
  await pumpApp(tester, hub: hub, events: events, size: size);
  await tap(tester, 'create');
  await tester.pumpAndSettle();
  return events;
}

Future<void> fillBasics(WidgetTester tester) async {
  await type(tester, 'name', 'app');
  await type(tester, 'image', 'nginx');
}

Future<void> addHostPath(WidgetTester tester) async {
  await tap(tester, 'volumes-add');
  await pick(tester, 'volumes.0.kind', 'Host path');
  await type(tester, 'volumes.0.source', '/srv/app');
  await type(tester, 'volumes.0.path', '/data');
}

Future<void> jobEnds(
  WidgetTester tester,
  FakeEvents events, [
  String? failure,
]) async {
  events.emit({
    'type': 'job.updated',
    'job': {
      'id': 'c1',
      'kind': 'instance.create',
      'host_id': 'h-a',
      'state': failure == null ? 'success' : 'failure',
      'message': ?failure,
    },
  });
  await deliver(tester);
  await tester.pumpAndSettle();
}

InstanceDetailPage openedInstance(WidgetTester tester) =>
    tester.widget<InstanceDetailPage>(find.byType(InstanceDetailPage));

/// `alpha` and `gamma`, both online.
void twoOnlineHosts(FakeHub hub) {
  hub
    ..reply(
      'GET',
      '/api/v1/hosts',
      FakeReply(200, [host('h-a', 'alpha'), host('h-c', 'gamma')]),
    )
    ..reply(
      'GET',
      '/api/v1/hosts/h-c/options',
      const FakeReply(200, {
        'pools': ['fast', 'slow'],
        'volumes': <Object>[],
      }),
    );
}

void main() {
  testWidgets('create_sends_the_form_and_opens_the_instance', (tester) async {
    final hub = createHub();
    final events = await openCreate(tester, hub);

    await type(tester, 'name', 'app');
    await type(tester, 'image', 'ghcr.io/owner/app:1.2');
    expect(typed(tester, 'image'), 'owner/app');
    expect(typed(tester, 'tag'), '1.2');
    await tap(tester, 'env-add');
    await type(tester, 'env.0.key', 'TOKEN');
    await type(tester, 'env.0.value', 'a b');
    await tap(tester, 'ports-add');
    await type(tester, 'ports.0.host', '8080');
    await type(tester, 'ports.0.container', '80');
    await tap(tester, 'volumes-add');
    await type(tester, 'volumes.0.source', 'app-data');
    await type(tester, 'volumes.0.path', '/data');
    await type(tester, 'entrypoint', '/bin/app');
    await tap(tester, 'submit');

    expect(hub.sent('POST', createA).single.json, {
      'kind': 'oci',
      'name': 'app',
      'registry': 'ghcr.io',
      'image': 'owner/app',
      'tag': '1.2',
      'entrypoint': '/bin/app',
      'env': [
        {'key': 'TOKEN', 'value': 'a b'},
      ],
      'ports': [
        {'protocol': 'tcp', 'host': 8080, 'container': 80},
      ],
      'volumes': [
        {
          'kind': 'new',
          'pool': 'default',
          'source': 'app-data',
          'path': '/data',
        },
      ],
    });
    expect(canCreate(tester), isFalse);
    expect(
      find.text('Downloading and creating. This can take a few minutes.'),
      findsOneWidget,
    );

    await jobEnds(tester, events);
    expect(openedInstance(tester).instance, (hostId: 'h-a', name: 'app'));
  });

  testWidgets('errors_show_under_the_fields_after_create', (tester) async {
    final hub = createHub();
    await openCreate(tester, hub);
    await tap(tester, 'ports-add');
    await type(tester, 'ports.0.host', '7a0b000');
    expect(typed(tester, 'ports.0.host'), '70000');
    expect(find.text('A port from 1 to 65535.'), findsNothing);

    await tap(tester, 'submit');
    expect(find.text('A port from 1 to 65535.'), findsNWidgets(2));
    expect(find.text('Not a repository name.'), findsOneWidget);
    expect(hub.sent('POST', createA), isEmpty);

    await type(tester, 'ports.0.host', '80');
    expect(find.text('A port from 1 to 65535.'), findsOneWidget);
  });

  // In the middle, and left at the end by a copy.
  for (final (name, text) in [('inside', 'a\nb'), ('at_the_end', '/a\r\n')]) {
    testWidgets('a_line_break_${name}_is_kept_and_refused', (tester) async {
      final hub = createHub();
      await openCreate(tester, hub);
      await fillBasics(tester);
      await tap(tester, 'env-add');
      await type(tester, 'env.0.key', 'A');
      await tap(tester, 'volumes-add');
      await pick(tester, 'volumes.0.kind', 'Host path');
      const fields = [
        'env.0.value',
        'volumes.0.source',
        'volumes.0.path',
        'entrypoint',
      ];
      for (final key in fields) {
        await type(tester, key, text);
      }
      await tap(tester, 'submit');

      for (final key in fields) {
        expect(typed(tester, key), text, reason: key);
        expect(
          find.descendant(
            of: field(key),
            matching: find.text("Line breaks aren't allowed."),
          ),
          findsOneWidget,
          reason: key,
        );
      }
      expect(hub.sent('POST', createA), isEmpty);
    });
  }

  testWidgets('failure_keeps_the_form', (tester) async {
    final hub = createHub();
    final events = await openCreate(tester, hub);
    await fillBasics(tester);
    await tap(tester, 'env-add');
    await type(tester, 'env.0.key', 'A');
    await tap(tester, 'submit');
    await jobEnds(tester, events, "image not found, or it's private");

    expect(find.text("image not found, or it's private"), findsOneWidget);
    expect(typed(tester, 'name'), 'app');
    expect(typed(tester, 'image'), 'nginx');
    expect(typed(tester, 'env.0.key'), 'A');
    expect(field('open-instance'), findsNothing);
    expect(canCreate(tester), isTrue);

    // A refusal of the call itself reads the same way.
    hub.reply(
      'POST',
      createA,
      FakeReply.error(409, 'host_offline', 'the host is not online'),
    );
    await tap(tester, 'submit');
    await tester.pumpAndSettle();
    expect(find.text('the host is not online'), findsOneWidget);
    expect(find.text("image not found, or it's private"), findsNothing);
  });

  testWidgets('not_started_offers_the_instance', (tester) async {
    final events = await openCreate(tester, createHub());
    await fillBasics(tester);
    await tap(tester, 'submit');
    await jobEnds(tester, events, "created, but it didn't start: no such file");

    expect(
      find.text("created, but it didn't start: no such file"),
      findsOneWidget,
    );
    expect(find.text('Open app'), findsOneWidget);
    // What was sent, not what is typed now.
    await type(tester, 'name', 'other');
    await tap(tester, 'open-instance');
    await tester.pumpAndSettle();
    expect(openedInstance(tester).instance, (hostId: 'h-a', name: 'app'));
  });

  testWidgets('leaving_while_the_job_runs', (tester) async {
    final events = await openCreate(tester, createHub());
    await fillBasics(tester);
    await tap(tester, 'submit');
    GoRouter.of(tester.element(find.byType(CreatePage))).go('/hosts');
    await tester.pumpAndSettle();

    await jobEnds(tester, events);
    expect(find.byType(InstanceDetailPage), findsNothing);
    expect(find.byType(CreatePage), findsNothing);
  });

  testWidgets('only_online_hosts_are_offered', (tester) async {
    final hub = createHub();
    await openCreate(tester, hub);
    // The only one is preselected, so its volumes were read.
    expect(hub.sent('GET', '/api/v1/hosts/h-a/options'), hasLength(1));
    await tap(tester, 'host');
    expect(find.text('alpha'), findsWidgets);
    expect(find.text('beta'), findsNothing);
  });

  testWidgets('an_offline_host_stays_selected', (tester) async {
    final hub = createHub()
      ..reply(
        'POST',
        createA,
        FakeReply.error(409, 'host_offline', 'the host is not online'),
      );
    final events = await openCreate(tester, hub);
    await fillBasics(tester);
    events.emit({
      'type': 'host.status',
      'host_id': 'h-a',
      'status': {'state': 'offline', 'last_seen': fiveMinutesAgo()},
    });
    await deliver(tester);
    await tester.pumpAndSettle();

    expect(find.text('alpha (offline)'), findsOneWidget);
    expect(typed(tester, 'name'), 'app');
    await tap(tester, 'submit');
    await tester.pumpAndSettle();
    expect(find.text('the host is not online'), findsOneWidget);
  });

  testWidgets('changing_the_host_reloads_volumes', (tester) async {
    final hub = createHub();
    twoOnlineHosts(hub);
    await openCreate(tester, hub);
    // Two to choose from, so none is preselected.
    expect(hub.sent('GET', '/api/v1/hosts/h-a/options'), isEmpty);

    await pick(tester, 'host', 'alpha');
    await tap(tester, 'volumes-add');
    await pick(tester, 'volumes.0.kind', 'Existing volume');
    expect(field('volumes.0.pool'), findsNothing);
    await pick(tester, 'volumes.0.source', 'data (default)');
    expect(find.text('Used by web1'), findsOneWidget);
    await tap(tester, 'volumes-add');

    await pick(tester, 'host', 'gamma');
    expect(hub.sent('GET', '/api/v1/hosts/h-c/options'), hasLength(1));
    expect(find.text('data (default)'), findsNothing);
    expect(find.text('Used by web1'), findsNothing);
    // The new volume moves to a pool the host has.
    expect(find.text('fast'), findsOneWidget);
    expect(find.text('default'), findsNothing);
  });

  testWidgets('options_failure_offers_a_retry', (tester) async {
    final hub = createHub()
      ..reply(
        'GET',
        '/api/v1/hosts/h-a/options',
        FakeReply.error(502, 'incus_error', 'no storage today'),
      );
    await openCreate(tester, hub);
    expect(find.textContaining('no storage today'), findsOneWidget);
    await fillBasics(tester);

    hub.reply(
      'GET',
      '/api/v1/hosts/h-a/options',
      const FakeReply(200, {
        'pools': ['default'],
        'volumes': <Object>[],
      }),
    );
    await tap(tester, 'retry-options');
    await tester.pumpAndSettle();
    expect(find.textContaining('no storage today'), findsNothing);
    expect(typed(tester, 'name'), 'app');
  });

  testWidgets('removing_a_row_keeps_the_others_text', (tester) async {
    await openCreate(tester, createHub());
    for (var i = 0; i < 3; i++) {
      await tap(tester, 'env-add');
      await type(tester, 'env.$i.key', 'K$i');
    }
    await tap(tester, 'env.1.remove');
    expect(typed(tester, 'env.0.key'), 'K0');
    expect(typed(tester, 'env.1.key'), 'K2');
    expect(field('env.2.key'), findsNothing);
  });

  testWidgets('another_volume_type_starts_empty', (tester) async {
    await openCreate(tester, createHub());
    await tap(tester, 'volumes-add');
    await type(tester, 'volumes.0.source', 'app-data');
    await type(tester, 'volumes.0.path', '/data');
    await pick(tester, 'volumes.0.kind', 'Host path');
    expect(typed(tester, 'volumes.0.source'), '');
    expect(typed(tester, 'volumes.0.path'), '/data');
  });

  testWidgets('host_path_asks_for_a_code_then_retries', (tester) async {
    var creates = 0;
    var codes = 0;
    final hub = createHub()
      ..on('POST', createA, (_) {
        return ++creates == 1
            ? FakeReply.error(403, 'reauth_required', 'enter a fresh code')
            : const FakeReply(202, {'job_id': 'c1'});
      })
      ..on('POST', reauth, (_) {
        return ++codes == 1
            ? FakeReply.error(401, 'bad_credentials', 'wrong code')
            : const FakeReply(204);
      });
    final events = await openCreate(tester, hub);
    await fillBasics(tester);
    await addHostPath(tester);
    await tap(tester, 'submit');

    await type(tester, 'code', '111111');
    await tap(tester, 'confirm-code');
    // A wrong code is not an expired session: the dialog stays.
    expect(find.textContaining('Wrong code'), findsOneWidget);
    expect(typed(tester, 'code'), '');
    expect(creates, 1);

    await type(tester, 'code', '222222');
    await tap(tester, 'confirm-code');
    // The dialog's way out.
    await tester.pump(const Duration(milliseconds: 400));
    expect(field('code'), findsNothing);
    expect(
      [for (final r in hub.sent('POST', reauth)) r.json],
      [
        {'totp': '111111'},
        {'totp': '222222'},
      ],
    );
    expect(creates, 2);
    expect(
      hub.sent('POST', createA).last.json,
      hub.sent('POST', createA).first.json,
    );
    await jobEnds(tester, events);
    expect(openedInstance(tester).instance.name, 'app');
  });

  testWidgets('cancelled_code_creates_nothing', (tester) async {
    final hub = createHub()
      ..reply(
        'POST',
        createA,
        FakeReply.error(403, 'reauth_required', 'enter a fresh code'),
      );
    await openCreate(tester, hub);
    await fillBasics(tester);
    await addHostPath(tester);
    await tap(tester, 'submit');
    await type(tester, 'code', '123');
    await tap(tester, 'cancel-code');
    await tester.pumpAndSettle();

    expect(hub.sent('POST', createA), hasLength(1));
    expect(hub.sent('POST', reauth), isEmpty);
    expect(find.text('enter a fresh code'), findsNothing);
    expect(typed(tester, 'volumes.0.source'), '/srv/app');
    expect(canCreate(tester), isTrue);

    // The next try starts with an empty dialog.
    await tap(tester, 'submit');
    expect(typed(tester, 'code'), '');
  });

  testWidgets('fits_a_phone', (tester) async {
    await openCreate(tester, createHub(), size: narrow);
    for (var i = 0; i < 2; i++) {
      await tap(tester, 'env-add');
      await tap(tester, 'ports-add');
      await tap(tester, 'volumes-add');
    }
    await pick(tester, 'volumes.1.kind', 'Existing volume');
    await pick(tester, 'volumes.1.source', 'data (default)');
    // With every error showing, too.
    await type(tester, 'env.0.value', 'v');
    await type(tester, 'ports.0.host', '0');
    await type(tester, 'volumes.0.path', 'x');
    await tap(tester, 'submit');
    expect(tester.takeException(), isNull);
    expect(
      find.text(
        "Data outside a volume doesn't move to the new version when you update.",
      ),
      findsOneWidget,
    );
  });
}
