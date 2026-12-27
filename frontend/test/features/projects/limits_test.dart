import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/api/incus_ui_api.dart';
import 'package:incusui/features/projects/data/limits_form.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _projects = '/api/v1/hosts/h-a/projects';
const _limits = '$_projects/media/limits';

Map<String, Object?> _one(
  String name, {
  bool vm = false,
  int? memory,
  int? cpus,
  int? disk,
}) => {
  'name': name,
  'vm': vm,
  'memory_mib': memory,
  'cpus': cpus,
  'disk_gib': disk,
};

Map<String, Object?> _media({
  int? memory = 3072,
  int? cpus,
  int? disk,
  int kept = 0,
  int otherDisk = 0,
  List<Map<String, Object?>>? instances,
}) => {
  'memory_mib': memory,
  'cpus': cpus,
  'disk_gib': disk,
  'kept_cpus': kept,
  'other_disk_mib': otherDisk,
  'instances':
      instances ?? [_one('arr', memory: 1024), _one('jelly', memory: 2048)],
};

LimitsForm _form(Map<String, Object?> json) =>
    LimitsForm(ProjectLimits.fromJson(json));

FakeHub _hub(Map<String, Object?> limits) => signedInHub()
  ..reply(
    'GET',
    _projects,
    FakeReply(200, [hostProject('default'), hostProject('media')]),
  )
  ..reply('GET', _limits, FakeReply(200, limits));

Finder _key(String key) => find.byKey(ValueKey(key));

Future<FakeEvents> _open(
  WidgetTester tester,
  FakeHub hub,
  String path, {
  Size size = wide,
}) async {
  final events = FakeEvents();
  await pumpApp(tester, hub: hub, events: events, size: size);
  GoRouter.of(tester.element(find.byType(Scaffold).first)).go(path);
  await tester.pumpAndSettle();
  return events;
}

Future<void> _tap(WidgetTester tester, String key) async {
  await tester.ensureVisible(_key(key));
  await tester.tap(_key(key));
  await tester.pumpAndSettle();
}

Future<void> _type(WidgetTester tester, String key, String text) async {
  await tester.enterText(_key(key), text);
  await tester.pump();
}

bool _canSave(WidgetTester tester) =>
    tester.widget<FilledButton>(_key('confirm')).onPressed != null;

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
  group('form', () {
    test('only_what_was_changed_is_sent', () {
      final form = _form(_media(cpus: 4))
        ..setLimit('arr', Limit.memory, '512')
        ..setLimit('jelly', Limit.memory, '2048')
        ..setCap(Limit.cpus, '');
      expect(form.toProject().toJson(), {
        'memory_mib': 3072,
        'instances': [
          {'name': 'arr', 'memory_mib': 512},
        ],
      });
    });

    test('one_set_by_hand_stays_as_it_is', () {
      final form = _form(
        _media(instances: [_one('arr', memory: 32), _one('jelly', memory: 64)]),
      )..setLimit('jelly', Limit.memory, '128');
      expect(form.isValid, isTrue);
      expect(form.given(Limit.memory), '160 of 3072 MiB given out.');
      expect(form.toProject().toJson()['instances'], [
        {'name': 'jelly', 'memory_mib': 128},
      ]);
    });

    test('an_emptied_limit_is_taken_away', () {
      final form = _form(_media())
        ..setCap(Limit.memory, '')
        ..setLimit('arr', Limit.memory, '');
      expect(form.isValid, isTrue);
      expect(form.toProject().toJson(), {
        'instances': [
          {'name': 'arr', 'memory_mib': 0},
        ],
      });
    });

    test('a_cap_needs_a_limit_for_each', () {
      final form = _form(_media())..setCap(Limit.cpus, '4');
      expect(form.capError(Limit.cpus), 'arr and jelly need a limit too.');
      form.setLimit('arr', Limit.cpus, '1');
      expect(form.capError(Limit.cpus), 'jelly needs a limit too.');
      form.setLimit('jelly', Limit.cpus, '1');
      expect(form.capError(Limit.cpus), isNull);
      expect(form.isValid, isTrue);
    });

    test('the_sum_must_fit', () {
      final form = _form(_media())..setLimit('arr', Limit.memory, '1025');
      expect(
        form.capError(Limit.memory),
        '3073 MiB given out, 1 MiB too many.',
      );
      expect(form.isValid, isFalse);
      form.setLimit('arr', Limit.memory, '900');
      expect(form.given(Limit.memory), '2948 of 3072 MiB given out.');
    });

    test('kept_versions_cost_a_cpu', () {
      final form = _form(
        _media(
          memory: null,
          cpus: 3,
          kept: 1,
          instances: [_one('arr', cpus: 2)],
        ),
      );
      expect(
        form.given(Limit.cpus),
        '3 of 3 CPUs given out, 1 of them to versions kept by updates. An '
        'image update needs one more while it runs.',
      );
      form.setLimit('arr', Limit.cpus, '3');
      expect(form.capError(Limit.cpus), contains('1 CPU too many.'));
    });

    test('the_disk_counts_what_else_is_there', () {
      final form = _form(
        _media(
          memory: null,
          disk: 30,
          otherDisk: 5 * 1024,
          instances: [_one('box', disk: 10), _one('win', vm: true, disk: 15)],
        ),
      );
      expect(
        form.given(Limit.disk),
        '30.0 GiB of 30.0 GiB given out, 5.0 GiB of it to volumes, kept '
        'versions and the state of VMs.',
      );
      form.setLimit('win', Limit.disk, '14');
      expect(
        form.limitError('win', Limit.disk),
        "The disk of a VM can't get smaller than 15.",
      );
      form.setLimit('win', Limit.disk, '16');
      expect(form.capError(Limit.disk), contains('1.0 GiB too many.'));
      form.setLimit('box', Limit.disk, '');
      expect(
        form.limitError('box', Limit.disk),
        "A disk limit can't be taken away here.",
      );
    });

    test('ranges_are_the_hubs', () {
      final form = _form(_media())
        ..setLimit('arr', Limit.memory, '63')
        ..setLimit('jelly', Limit.cpus, '1.5')
        ..setCap(Limit.memory, '1');
      expect(
        form.limitError('arr', Limit.memory),
        'A whole number from 64 to 1048576.',
      );
      expect(
        form.limitError('jelly', Limit.cpus),
        'A whole number from 1 to 256.',
      );
      expect(
        form.capError(Limit.memory),
        'A whole number from 64 to 16777216.',
      );
    });
  });

  for (final size in [wide, narrow]) {
    testWidgets('of_a_project_with_its_instances (${size.width})', (
      tester,
    ) async {
      final hub = _hub(_media())..reply('PUT', _limits, _accepted);
      final events = await _open(tester, hub, '/projects', size: size);
      await _tap(tester, 'more-project:h-a/media');
      await _tap(tester, 'project-limits');
      expect(find.text('3072 of 3072 MiB given out.'), findsOne);
      expect(_canSave(tester), isTrue);
      await _type(tester, 'limit:jelly/memory', '2560');
      expect(_canSave(tester), isFalse);
      expect(find.text('3584 MiB given out, 512 MiB too many.'), findsOne);
      await _type(tester, 'limit:arr/memory', '512');
      expect(_canSave(tester), isTrue);
      await tester.ensureVisible(_key('confirm'));
      await tester.tap(_key('confirm'));
      await deliver(tester);
      expect(hub.sent('PUT', _limits).single.json, {
        'memory_mib': 3072,
        'instances': [
          {'name': 'arr', 'memory_mib': 512},
          {'name': 'jelly', 'memory_mib': 2560},
        ],
      });
      final reads = hub.sent('GET', _projects).length;
      await _done(tester, events, 'project.limits');
      expect(find.byType(AlertDialog), findsNothing);
      expect(hub.sent('GET', _projects).length, greaterThan(reads));
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('a_failed_read_is_said', (tester) async {
    final hub = _hub(_media())
      ..reply('GET', _limits, FakeReply.error(502, 'incus_error', 'no disk'));
    await _open(tester, hub, '/projects');
    await _tap(tester, 'more-project:h-a/media');
    await _tap(tester, 'project-limits');
    expect(find.text("Couldn't load the limits: no disk"), findsOne);
    expect(_canSave(tester), isFalse);
  });

  group('of_an_instance', () {
    const at = '/api/v1/hosts/h-a/instances/arr';
    FakeHub hub({String? previousOf}) {
      final arr = {
        ...instance('h-a', 'alpha', 'arr', project: 'media'),
        'previous_of': previousOf,
      };
      return _hub(_media())
        ..reply('GET', '/api/v1/instances', FakeReply(200, [arr]))
        ..reply(
          'GET',
          at,
          FakeReply(
            200,
            instanceDetail(
              arr,
              config: [
                {'key': 'limits.memory', 'value': '1024MiB'},
              ],
            ),
          ),
        )
        ..reply('PATCH', '$at/limits', _accepted);
    }

    const page = '/hosts/h-a/instances/arr?project=media';

    testWidgets('shows_and_changes_them', (tester) async {
      final fake = hub();
      final events = await _open(tester, fake, page);
      expect(find.text('1024MiB'), findsWidgets);
      expect(find.text('No limit'), findsOne);
      await _tap(tester, 'instance-limits');
      expect(_key('limit:jelly/memory'), findsNothing);
      expect(_key('limit:arr/disk'), findsNothing);
      // It is within the cap of its project.
      expect(find.text('Project media: 3072 of 3072 MiB given out.'), findsOne);
      await _type(tester, 'limit:arr/memory', '1025');
      expect(
        find.text('Project media: 3073 MiB given out, 1 MiB too many.'),
        findsOne,
      );
      expect(_canSave(tester), isFalse);
      await _type(tester, 'limit:arr/memory', '512');
      await _type(tester, 'limit:arr/cpus', '2');
      await tester.tap(_key('confirm'));
      await deliver(tester);
      final sent = fake.sent('PATCH', '$at/limits').single;
      expect(sent.json, {'memory_mib': 512, 'cpus': 2});
      expect(sent.query['project'], 'media');
      await _done(tester, events, 'instance.limits');
      expect(find.byType(AlertDialog), findsNothing);
    });

    testWidgets('not_of_a_kept_version', (tester) async {
      await _open(tester, hub(previousOf: 'web'), page);
      expect(_key('instance-limits'), findsNothing);
    });
  });
}
