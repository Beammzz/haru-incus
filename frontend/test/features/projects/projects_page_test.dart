import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/core/usage_bar.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _a = '/api/v1/hosts/h-a/projects';
const _gib = 1 << 30;

FakeHub _hub() => signedInHub()
  ..reply(
    'GET',
    _a,
    FakeReply(200, [
      hostProject('default', instances: 3, others: 5),
      hostProject(
        'media',
        description: 'films',
        instances: 2,
        memory: (3 * _gib, 2 * _gib),
        cpus: (null, 4),
      ),
      hostProject('lab', separate: true),
    ]),
  );

GoRouter _router(WidgetTester tester) =>
    GoRouter.of(tester.element(find.byType(Scaffold).first));

String _at(WidgetTester tester) =>
    _router(tester).routerDelegate.currentConfiguration.uri.toString();

Future<FakeEvents> _open(
  WidgetTester tester,
  FakeHub hub, {
  String path = '/projects',
  Size size = wide,
}) async {
  final events = FakeEvents();
  await pumpApp(tester, hub: hub, events: events, size: size);
  _router(tester).go(path);
  await tester.pumpAndSettle();
  return events;
}

Finder _key(String key) => find.byKey(ValueKey(key));

Future<void> _tap(WidgetTester tester, String key) async {
  await tester.ensureVisible(_key(key));
  await tester.tap(_key(key));
  await tester.pumpAndSettle();
}

Future<void> _done(WidgetTester tester, FakeEvents events, String kind) async {
  events.emit({
    'type': 'job.updated',
    'job': {'id': 'j1', 'kind': kind, 'host_id': 'h-a', 'state': 'success'},
  });
  await deliver(tester);
  await tester.pumpAndSettle();
}

const _accepted = FakeReply(202, {'job_id': 'j1'});

void main() {
  for (final size in [wide, narrow]) {
    testWidgets('the_rows_say_what_is_given_out (${size.width})', (
      tester,
    ) async {
      await _open(tester, _hub(), size: size);
      const row = 'project:h-a/media';
      for (final text in [
        'media',
        'alpha',
        'films',
        '2.0 GiB of 3.0 GiB',
        '4, no limit',
      ]) {
        expect(inRow(tester, row, text), findsOne, reason: text);
      }
      final bar = find.byType(UsageBar);
      expect(tester.widget<UsageBar>(bar).part, closeTo(2 / 3, .001));
      expect(tester.widget<UsageBar>(bar).label, 'Memory given out');
      expect(inRow(tester, 'project:h-a/lab', 'Yes'), findsOne);
      expect(
        find.textContaining('not what they use', findRichText: true),
        findsOne,
      );
    });
  }

  testWidgets('create_sends_whether_it_is_separate', (tester) async {
    final hub = _hub()..reply('POST', _a, _accepted);
    final events = await _open(tester, hub);
    await _tap(tester, 'create-project');
    await tester.enterText(_key('project-name'), 'a_b');
    await _tap(tester, 'confirm');
    expect(hub.sent('POST', _a), isEmpty);
    await tester.enterText(_key('project-name'), 'games');
    await tester.enterText(_key('project-description'), 'fun');
    await _tap(tester, 'project-separate');
    await tester.tap(_key('confirm'));
    await deliver(tester);
    expect(hub.sent('POST', _a).single.json, {
      'name': 'games',
      'description': 'fun',
      'separate': true,
    });
    final reads = hub.sent('GET', _a).length;
    await _done(tester, events, 'project.create');
    expect(find.byType(AlertDialog), findsNothing);
    expect(hub.sent('GET', _a).length, greaterThan(reads));
  });

  testWidgets('edit_sends_the_description', (tester) async {
    final hub = _hub()..reply('PATCH', '$_a/media', _accepted);
    final events = await _open(tester, hub);
    await _tap(tester, 'more-project:h-a/media');
    await _tap(tester, 'edit-project');
    expect(_key('project-name'), findsNothing);
    expect(_key('project-separate'), findsNothing);
    await tester.enterText(_key('project-description'), 'shows');
    await tester.tap(_key('confirm'));
    await deliver(tester);
    expect(hub.sent('PATCH', '$_a/media').single.json, {
      'description': 'shows',
    });
    await _done(tester, events, 'project.update');
    expect(find.byType(AlertDialog), findsNothing);
  });

  testWidgets('delete_asks_for_the_name', (tester) async {
    final hub = _hub()..reply('DELETE', '$_a/lab', _accepted);
    final events = await _open(tester, hub);
    await _tap(tester, 'more-project:h-a/lab');
    await _tap(tester, 'delete-project');
    expect(
      tester
          .widget<FilledButton>(find.widgetWithText(FilledButton, 'Delete'))
          .onPressed,
      isNull,
    );
    await tester.enterText(find.byType(TextField), 'lab');
    await deliver(tester);
    await tester.tap(find.widgetWithText(FilledButton, 'Delete'));
    await deliver(tester);
    expect(hub.sent('DELETE', '$_a/lab'), hasLength(1));
    await _done(tester, events, 'project.delete');
  });

  testWidgets('one_with_something_in_it_cannot_be_deleted', (tester) async {
    await _open(tester, _hub());
    for (final (name, why) in [
      ('media', 'Has 2 instances'),
      ('default', "The default project can't be deleted"),
    ]) {
      await _tap(tester, 'more-project:h-a/$name');
      expect(find.text(why), findsOne);
      expect(
        tester
            .widget<PopupMenuItem<VoidCallback>>(_key('delete-project'))
            .enabled,
        isFalse,
      );
      await tester.tapAt(const Offset(5, 5));
      await tester.pumpAndSettle();
    }
  });

  testWidgets('an_older_hub_has_no_projects', (tester) async {
    final hub = signedInHub()
      ..reply('GET', _a, FakeReply.error(404, 'not_found', 'not found'));
    await _open(tester, hub);
    expect(
      find.text(
        "Couldn't load alpha: Update HaruIncus on the hub first: it is from "
        'before projects.',
      ),
      findsOne,
    );
    expect(_key('create-project'), findsNothing);
  });

  testWidgets('its_events_read_it_again', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    int reads() => hub.sent('GET', _a).length;
    expect(reads(), 1);
    events.emit({'type': 'projects.changed', 'host_id': 'h-a'});
    await tester.pumpAndSettle();
    expect(reads(), 2);
    events.emit({'type': 'networks.changed', 'host_id': 'h-a'});
    await tester.pumpAndSettle();
    expect(reads(), 2);
  });

  testWidgets('a_phone_gets_there_from_its_host', (tester) async {
    await _open(tester, _hub(), path: '/hosts/h-a', size: narrow);
    await _tap(tester, 'to-projects');
    expect(_at(tester), '/projects?host=h-a');
    expect(_key('project:h-a/media'), findsOne);
  });

  testWidgets('the_sidebar_has_it', (tester) async {
    await _open(tester, _hub(), path: '/instances');
    await _tap(tester, 'nav-projects');
    expect(_at(tester), '/projects');
  });

  group('moving', () {
    const at = '/api/v1/hosts/h-a/instances/web1';
    FakeHub hub({String status = 'Stopped', String? previousOf}) {
      Map<String, Object?> web(String project) => {
        ...instance('h-a', 'alpha', 'web1', status: status, project: project),
        'previous_of': previousOf,
      };
      return _hub()
        ..reply('GET', '/api/v1/instances', FakeReply(200, [web('default')]))
        ..on(
          'GET',
          at,
          (r) => FakeReply(
            200,
            instanceDetail(web(r.query['project'] as String? ?? 'default')),
          ),
        )
        ..reply('POST', '$at/move', _accepted);
    }

    testWidgets('goes_to_the_new_address', (tester) async {
      final fake = hub();
      final events = await _open(
        tester,
        fake,
        path: '/hosts/h-a/instances/web1',
      );
      await _tap(tester, 'move-instance');
      await _tap(tester, 'move-to');
      // Not where it is already.
      expect(find.text('default').hitTestable(), findsNothing);
      await tester.tap(find.text('media').last);
      await tester.pumpAndSettle();
      await tester.tap(_key('confirm'));
      await deliver(tester);
      expect(fake.sent('POST', '$at/move').single.json, {'to': 'media'});
      // Its old self goes before the job has ended.
      events.emit({
        'type': 'instance.removed',
        'host_id': 'h-a',
        'project': 'default',
        'name': 'web1',
      });
      await deliver(tester);
      await _done(tester, events, 'instance.move');
      expect(find.byType(AlertDialog), findsNothing);
      expect(_at(tester), '/hosts/h-a/instances/web1?project=media');
    });

    testWidgets('asks_for_a_code_when_the_move_reaches_the_host', (
      tester,
    ) async {
      final fake = hub()
        ..reply('POST', '/api/v1/auth/reauth', const FakeReply(204));
      fake.on(
        'POST',
        '$at/move',
        (_) => fake.sent('POST', '/api/v1/auth/reauth').isEmpty
            ? FakeReply.error(403, 'reauth_required', 'a fresh code is needed')
            : _accepted,
      );
      final events = await _open(
        tester,
        fake,
        path: '/hosts/h-a/instances/web1',
      );
      await _tap(tester, 'move-instance');
      await tester.tap(_key('confirm'));
      await deliver(tester);
      await tester.pump(const Duration(seconds: 1));
      expect(
        find.text('In that project the instance gets more access to the host.'),
        findsOne,
      );
      await tester.enterText(_key('code'), '123456');
      await tester.tap(_key('confirm-code'));
      await deliver(tester);
      await tester.pump(const Duration(seconds: 1));
      expect(
        [for (final r in fake.sent('POST', '$at/move')) r.json],
        [
          {'to': 'media'},
          {'to': 'media'},
        ],
      );
      await _done(tester, events, 'instance.move');
      expect(find.byType(AlertDialog), findsNothing);
      expect(_at(tester), '/hosts/h-a/instances/web1?project=media');
    });

    testWidgets('stays_where_one_has_gone_meanwhile', (tester) async {
      final events = await _open(
        tester,
        hub(),
        path: '/hosts/h-a/instances/web1',
      );
      await _tap(tester, 'move-instance');
      await tester.tap(_key('confirm'));
      await deliver(tester);
      await tester.tap(find.text('Close'));
      await tester.pump(const Duration(seconds: 1));
      _router(tester).go('/hosts');
      await tester.pumpAndSettle();
      await _done(tester, events, 'instance.move');
      expect(_at(tester), '/hosts');
    });

    testWidgets('is_off_while_it_runs', (tester) async {
      await _open(
        tester,
        hub(status: 'Running'),
        path: '/hosts/h-a/instances/web1',
      );
      expect(
        tester.widget<OutlinedButton>(_key('move-instance')).onPressed,
        isNull,
      );
      expect(find.text('Stop it first to move it.'), findsOne);
    });

    testWidgets('a_kept_version_goes_with_its_instance', (tester) async {
      await _open(
        tester,
        hub(previousOf: 'web'),
        path: '/hosts/h-a/instances/web1',
      );
      expect(_key('move-instance'), findsNothing);
      expect(find.text('It moves together with web.'), findsOne);
    });
  });

  testWidgets('an_empty_project_can_be_created_in', (tester) async {
    await _open(tester, _hub(), path: '/create?host=h-a');
    await _tap(tester, 'project');
    expect(find.text('lab'), findsWidgets);
    await tester.tap(find.text('media').last);
    await tester.pumpAndSettle();
    expect(
      find.text(
        'Each instance in it needs a limit for memory (2.0 GiB of 3.0 GiB '
        'given out).',
      ),
      findsOne,
    );
  });
}
