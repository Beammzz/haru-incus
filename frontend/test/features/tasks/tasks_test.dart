import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/api/incus_ui_api.dart' show Task;
import 'package:incusui/core/device_store.dart';
import 'package:incusui/core/format.dart';
import 'package:incusui/features/tasks/data/task_view.dart';
import 'package:incusui/features/tasks/widgets/tasks_bar.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _path = '/api/v1/tasks';

Map<String, Object?> _task(
  String id, {
  String kind = 'instance.action',
  String? action = 'start',
  String host = 'h-a',
  String? target = 'web1',
  String state = 'success',
  String? message,
  int at = 1000,
}) => {
  'id': id,
  'kind': kind,
  'action': ?action,
  'host_id': host,
  'host_name': 'alpha',
  'target': ?target,
  'state': state,
  'message': ?message,
  'started_at': at,
  if (state != 'running') 'finished_at': at + 1,
};

Map<String, Object?> _page(List<Map<String, Object?>> tasks, [String? next]) =>
    {'tasks': tasks, 'next': ?next};

FakeHub _hub(List<Map<String, Object?>> tasks, [String? next]) =>
    signedInHub()..reply('GET', _path, FakeReply(200, _page(tasks, next)));

/// A `job.updated` as the hub sends it.
Map<String, Object?> _job(
  String id,
  String state, {
  String? message,
  bool byKey = false,
  int at = 2000,
}) => {
  'type': 'job.updated',
  'job': {
    'id': id,
    'kind': 'instance.action',
    'action': 'stop',
    'host_id': 'h-a',
    'target': 'web1',
    'state': state,
    'message': ?message,
    'started_at': at,
    if (byKey) 'by_key': true,
  },
};

Finder _row(String id) => find.byKey(ValueKey('task:$id'));
Finder _in(String id, String text) =>
    find.descendant(of: _row(id), matching: find.textContaining(text));

Future<FakeEvents> _open(
  WidgetTester tester,
  FakeHub hub, {
  Size size = wide,
}) async {
  final events = FakeEvents();
  await pumpApp(
    tester,
    hub: hub,
    events: events,
    size: size,
    choices: MemoryDeviceStore({'open:hosts': 'no', 'open:pins': 'no'}),
  );
  if (size.width < 840) {
    await tester.tap(find.byKey(const ValueKey('tasks')));
    await tester.pumpAndSettle();
  }
  return events;
}

String _at(WidgetTester tester) =>
    GoRouter.of(tester.element(find.byType(TasksBar))).state.uri.toString();

void main() {
  test('pause and resume by the words of the app', () {
    String title(String action) =>
        Task.fromJson(_task('t', action: action)).title;
    expect(title('freeze'), 'Pause');
    expect(title('unfreeze'), 'Resume');
  });

  for (final (kind, title) in [
    ('volume.create', 'Create volume'),
    ('volume.rename', 'Rename volume'),
    ('volume.resize', 'Change volume size'),
    ('volume.delete', 'Delete volume'),
    ('volume.attach', 'Attach volume'),
    ('volume.detach', 'Detach volume'),
    ('iso.download', 'Download ISO'),
    ('iso.import', 'Upload ISO'),
    ('bucket.create', 'Create bucket'),
    ('bucket.resize', 'Change bucket limit'),
    ('bucket.delete', 'Delete bucket'),
    ('s3.set', 'Change S3 access'),
    ('network.create', 'Create network'),
    ('network.update', 'Edit network'),
    ('network.delete', 'Delete network'),
    ('profile.create', 'Create profile'),
    ('profile.update', 'Edit profile'),
    ('profile.rename', 'Rename profile'),
    ('profile.delete', 'Delete profile'),
    ('project.create', 'Create project'),
    ('project.update', 'Edit project'),
    ('project.delete', 'Delete project'),
  ]) {
    testWidgets('a $kind task is called $title', (tester) async {
      await _open(
        tester,
        _hub([
          _task(
            '1',
            kind: kind,
            action: null,
            // Only the S3 job names nothing.
            target: kind == 's3.set' ? null : 'thing',
          ),
        ]),
      );
      expect(_in('1', title), findsOne);
      expect(_in('1', 'an instance'), findsNothing);
      expect(_in('1', kind == 's3.set' ? 'alpha' : 'thing'), findsWidgets);
    });
  }

  for (final (kind, target, path) in [
    // Also when an instance has the same name.
    ('volume.create', 'web1', '/storage?host=h-a'),
    ('volume.delete', 'web1', '/storage?host=h-a'),
    ('volume.attach', 'web1', '/hosts/h-a/instances/web1'),
    ('volume.detach', 'web1', '/hosts/h-a/instances/web1'),
    ('iso.download', 'web1', '/storage?tab=isos&host=h-a'),
    ('iso.import', 'web1', '/storage?tab=isos&host=h-a'),
    ('bucket.create', 'web1', '/storage?tab=buckets&host=h-a'),
    ('s3.set', null, '/storage?tab=buckets&host=h-a'),
    ('network.update', 'web1', '/networks?host=h-a'),
    // Also when an instance has the same name.
    ('profile.update', 'web1', '/profiles?host=h-a'),
    ('project.update', 'web1', '/projects?host=h-a'),
  ]) {
    testWidgets('a $kind task opens $path', (tester) async {
      await _open(
        tester,
        _hub([_task('1', kind: kind, action: null, target: target)]),
      );
      await tester.tap(_row('1'));
      await tester.pumpAndSettle();
      expect(_at(tester), path);
    });
  }

  testWidgets('progress_shows_while_it_runs', (tester) async {
    final events = await _open(tester, _hub([]));
    Future<void> job(String state, [Map<String, Object?>? progress]) async {
      events.emit({
        'type': 'job.updated',
        'job': {
          'id': 'j',
          'kind': 'iso.download',
          'host_id': 'h-a',
          'target': 'debian.iso',
          'state': state,
          'progress': ?progress,
          'started_at': 2000,
        },
      });
      await tester.pumpAndSettle();
    }

    await job('running', {'done': 2254857830, 'total': 6227702579});
    expect(_in('j', '2.1 of 5.8 GiB'), findsOne);
    await job('running', {'done': 500 << 20, 'total': 6227702579});
    expect(_in('j', '500.0 MiB of 5.8 GiB'), findsOne);
    await job('running', {'done': 3 << 30});
    expect(_in('j', '3.0 GiB'), findsOne);
    await job('success');
    expect(_in('j', 'GiB'), findsNothing);
  });

  for (final size in [wide, narrow]) {
    testWidgets('lists_what_was_done (${size.width})', (tester) async {
      await _open(
        tester,
        _hub([
          _task('3', state: 'failure', message: 'no space left', at: 3000),
          _task(
            '2',
            kind: 'host.update',
            action: 'all',
            target: null,
            state: 'interrupted',
            at: 2000,
          ),
          _task('1', kind: 'a.newer_kind', action: null, target: null),
        ]),
        size: size,
      );
      expect(_in('3', 'Start'), findsWidgets);
      expect(_in('3', 'web1'), findsOne);
      expect(_in('3', 'Failed'), findsOne);
      expect(_in('3', 'no space left'), findsOne);
      expect(_in('2', 'Update all inputs'), findsOne);
      expect(_in('2', 'alpha'), findsWidgets);
      expect(_in('2', 'Unknown'), findsOne);
      expect(_in('1', 'a.newer_kind'), findsOne);
      expect(
        tester.getTopLeft(_row('3')).dy,
        lessThan(tester.getTopLeft(_row('2')).dy),
      );
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('jobs_are_live_in_one_row', (tester) async {
    final events = await _open(tester, _hub([_task('1')]));
    events.emit(_job('j', 'running'));
    await tester.pumpAndSettle();
    expect(_in('j', 'Running'), findsOne);
    events.emit(_job('j', 'failure', message: 'timed out'));
    await tester.pumpAndSettle();
    expect(_row('j'), findsOne);
    expect(_in('j', 'timed out'), findsOne);
    // Late, and older.
    events.emit(_job('j', 'running'));
    await tester.pumpAndSettle();
    expect(_in('j', 'Failed'), findsOne);
  });

  testWidgets('update_runs_are_live', (tester) async {
    final events = await _open(tester, _hub([]));
    expect(find.text('No tasks yet.'), findsOne);
    events.emit({'type': 'update.run', 'run': updateRun('r', 'h-a')});
    await tester.pumpAndSettle();
    expect(_in('r', 'Update HaruIncus'), findsOne);
    expect(_in('r', 'alpha'), findsWidgets);
    events.emit({
      'type': 'update.run',
      'run': updateRun('r', 'h-a', state: 'succeeded'),
    });
    await tester.pumpAndSettle();
    expect(_in('r', 'Done'), findsOne);
  });

  testWidgets('what_a_key_does_is_no_task', (tester) async {
    final events = await _open(tester, _hub([]));
    events
      ..emit(_job('j', 'running', byKey: true))
      ..emit({
        'type': 'update.run',
        'run': {...updateRun('r', 'h-a'), 'by_key': true},
      });
    await tester.pumpAndSettle();
    expect(find.text('No tasks yet.'), findsOne);
  });

  testWidgets('a_late_list_does_not_restart_an_ended_task', (tester) async {
    final hub = _hub([_task('j', state: 'running', at: 2000)]);
    final events = await _open(tester, hub);
    final reply = Completer<void>();
    hub.hold('GET', _path, reply.future);
    events
      ..emit({'type': 'resync'})
      ..emit(_job('j', 'success'));
    await deliver(tester);
    reply.complete();
    await tester.pumpAndSettle();
    expect(_in('j', 'Done'), findsOne);
  });

  testWidgets('older_ones_are_added_and_stay', (tester) async {
    final hub = signedInHub()
      ..on('GET', _path, (request) {
        return FakeReply(
          200,
          request.query['before'] == 'c1'
              ? _page([_task('2', at: 2000), _task('1')])
              : _page([_task('3', at: 3000), _task('2', at: 2000)], 'c1'),
        );
      });
    final events = await _open(tester, hub);
    expect(_row('1'), findsNothing);
    await tester.tap(find.byKey(const ValueKey('tasks-older')));
    await tester.pumpAndSettle();
    expect(_row('2'), findsOne);
    expect(_row('1'), findsOne);
    expect(find.text('Show older'), findsNothing);

    events.emit({'type': 'resync'});
    await tester.pumpAndSettle();
    expect(_row('1'), findsOne);
    expect(find.text('Show older'), findsNothing);
  });

  testWidgets('after_a_long_gap_the_list_starts_afresh', (tester) async {
    final hub = _hub([_task('1')], 'c1');
    final events = await _open(tester, hub);
    hub.reply(
      'GET',
      _path,
      FakeReply(200, _page([_task('9', at: 9000)], 'c9')),
    );
    events.emit({'type': 'resync'});
    await tester.pumpAndSettle();
    // Some between them weren't read: "Show older" has them.
    expect(_row('1'), findsNothing);
    expect(_row('9'), findsOne);
    expect(find.text('Show older'), findsOne);
  });

  testWidgets('older_that_fail_can_be_asked_for_again', (tester) async {
    final hub = _hub([_task('3', at: 3000)], 'c1');
    await _open(tester, hub);
    hub.reply('GET', _path, FakeReply.error(500, 'internal', 'boom'));
    await tester.tap(find.text('Show older'));
    await tester.pumpAndSettle();
    expect(find.textContaining('boom'), findsOne);
    hub.reply('GET', _path, FakeReply(200, _page([_task('1')])));
    await tester.tap(find.text('Show older'));
    await tester.pumpAndSettle();
    expect(_row('1'), findsOne);
    expect(find.textContaining('boom'), findsNothing);
  });

  testWidgets('a_hub_without_a_history_has_no_bar', (tester) async {
    await _open(tester, signedInHub());
    expect(find.text('Tasks'), findsNothing);
  });

  testWidgets('a_failed_list_can_be_read_again', (tester) async {
    final hub = signedInHub()
      ..reply('GET', _path, FakeReply.error(500, 'internal', 'boom'));
    await _open(tester, hub);
    expect(find.textContaining('boom'), findsOne);
    hub.reply('GET', _path, FakeReply(200, _page([_task('1')])));
    await tester.tap(find.text('Retry'));
    await tester.pumpAndSettle();
    expect(_row('1'), findsOne);
  });

  testWidgets('a_task_opens_what_it_was_about', (tester) async {
    await _open(
      tester,
      _hub([
        _task('4', target: 'gone1', kind: 'instance.delete', at: 4000),
        _task('3', kind: 'host.update', target: null, at: 3000),
        _task('2', kind: 'host.update', target: null, host: 'h-z', at: 2000),
        _task('1'),
      ]),
    );
    Future<String> tap(String id) async {
      await tester.tap(_row(id));
      await tester.pumpAndSettle();
      return _at(tester);
    }

    expect(await tap('4'), '/instances');
    expect(await tap('3'), '/hosts/h-a?tab=updates');
    await tester.drag(_row('3'), const Offset(0, -60));
    await tester.pumpAndSettle();
    expect(await tap('2'), '/hosts/h-a?tab=updates');
    expect(await tap('1'), '/hosts/h-a/instances/web1');
  });

  testWidgets('folded_it_shows_the_latest_and_stays_so', (tester) async {
    final choices = MemoryDeviceStore();
    Future<void> start() => pumpApp(
      tester,
      hub: _hub([_task('2', state: 'failure', at: 2000), _task('1')]),
      choices: choices,
    );
    await start();
    expect(_row('1'), findsOne);
    await tester.tap(find.byKey(const ValueKey('tasks')));
    await tester.pumpAndSettle();
    expect(_row('1'), findsNothing);
    expect(find.text('Failed'), findsOne);

    await tester.pumpWidget(const SizedBox());
    await start();
    expect(_row('1'), findsNothing);
  });

  testWidgets('on_a_phone_it_is_a_line_and_not_beside_a_terminal', (
    tester,
  ) async {
    await pumpApp(tester, hub: _hub([_task('1')]), size: narrow);
    expect(find.byKey(const ValueKey('tasks')), findsOne);
    expect(_row('1'), findsNothing);
    GoRouter.of(tester.element(find.byType(TasksBar)))
        .go('/hosts/h-a/instances/web1?tab=terminal');
    await tester.pumpAndSettle();
    expect(find.byType(TasksBar), findsNothing);
  });

  testWidgets('on_a_low_phone_it_leaves_some_of_the_page', (tester) async {
    await _open(
      tester,
      _hub([for (var i = 0; i < 9; i++) _task('$i')]),
      size: const Size(740, 360),
    );
    expect(tester.takeException(), isNull);
    expect(tester.getTopLeft(find.byType(TasksBar)).dy, greaterThan(80));
  });

  testWidgets('a_removed_host_keeps_its_name', (tester) async {
    final hub = _hub([
      _task('t1', kind: 'host.reboot', target: null, state: 'running'),
    ]);
    final events = await _open(tester, hub);
    events.emit({
      'type': 'job.updated',
      'job': {
        'id': 't1',
        'kind': 'host.reboot',
        'host_id': 'h-a',
        'state': 'success',
        'started_at': 1000,
      },
    });
    await tester.pumpAndSettle();
    events.emit({'type': 'host.removed', 'host_id': 'h-a'});
    await tester.pumpAndSettle();
    expect(_in('t1', 'alpha'), findsWidgets);
    expect(_in('t1', 'h-a'), findsNothing);
  });

  testWidgets('without_tasks_a_phone_has_no_line', (tester) async {
    await pumpApp(tester, hub: _hub([]), size: narrow);
    expect(find.byKey(const ValueKey('tasks')), findsNothing);
  });

  test('a_time_has_its_day_unless_that_is_today', () {
    final noon = DateTime(2026, 12, 20, 12, 3, 4);
    expect(formatTime(noon.millisecondsSinceEpoch ~/ 1000), '12:03:04');
  });

  for (final size in [const Size(840, 600), const Size(360, 640)]) {
    testWidgets('long names fit (${size.width})', (tester) async {
      final events = FakeEvents();
      await pumpApp(
        tester,
        hub: _hub([
          for (var i = 0; i < 9; i++)
            _task(
              '$i',
              target: 'n' * 63,
              kind: 'snapshot.restore',
              state: 'interrupted',
              message: 'a long story ' * 20,
            ),
        ], 'c'),
        events: events,
        size: size,
        choices: MemoryDeviceStore(),
      );
      if (size.width < 840) {
        await tester.tap(find.byKey(const ValueKey('tasks')));
        await tester.pumpAndSettle();
      }
      expect(_row('8'), findsOne);
      expect(tester.takeException(), isNull);
    });
  }
}
