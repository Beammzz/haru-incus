import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/api/incus_ui_api.dart' show InstanceSummary;
import 'package:incusui/features/instances/data/bulk.dart';
import 'package:incusui/features/instances/data/instance_op.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

Finder _key(String key) => find.byKey(ValueKey(key));

Map<String, Object?> _job(String id, String state, [String? message]) => {
  'type': 'job.updated',
  'job': {
    'id': id,
    'kind': 'instance.action',
    'host_id': 'h-a',
    'state': state,
    'message': ?message,
  },
};

String _path(String name) => '/api/v1/hosts/h-a/instances/$name';

/// Two that run, one that is stopped and one that is paused on alpha, and one
/// on beta, which is offline.
FakeHub _hub() => signedInHub()
  ..reply(
    'GET',
    '/api/v1/instances',
    FakeReply(200, [
      instance('h-a', 'alpha', 'api1'),
      instance('h-a', 'alpha', 'db1', status: 'Stopped'),
      instance('h-a', 'alpha', 'mq1', status: 'Frozen'),
      instance('h-a', 'alpha', 'web1'),
      instance('h-b', 'beta', 'cache1', stale: true),
    ]),
  );

/// Whether a button of the bar can be pressed.
bool _isOn(WidgetTester tester, InstanceOp op) => tester
    .widget<ButtonStyleButton>(
      find.descendant(of: _key('bulk-bar'), matching: _key('bulk:${op.name}')),
    )
    .enabled;

Future<void> _select(WidgetTester tester, List<String> keys) async {
  for (final key in keys) {
    await tester.tap(_key('select:$key'));
    await tester.pumpAndSettle();
  }
}

void main() {
  InstanceSummary summary(
    String status, {
    String? previousOf,
    String? newFor,
    String name = 'web1',
    String host = 'alpha',
    String? project,
  }) => InstanceSummary.fromJson(
    instance(
      'h-$host',
      host,
      name,
      status: status,
      previousOf: previousOf,
      newFor: newFor,
      project: project,
    ),
  );

  test('which_action_fits_which_instance', () {
    List<InstanceOp> fitting(InstanceSummary i) => [
      for (final op in bulkOps)
        if (fits(op, i)) op,
    ];
    expect(fitting(summary('Running')), [
      InstanceOp.stop,
      InstanceOp.restart,
      InstanceOp.pause,
      InstanceOp.delete,
    ]);
    expect(fitting(summary('Frozen')), [
      InstanceOp.stop,
      InstanceOp.resume,
      InstanceOp.delete,
    ]);
    expect(fitting(summary('Stopped')), [InstanceOp.start, InstanceOp.delete]);
    // Not beside the one it is a version of.
    for (final version in [
      summary('Stopped', previousOf: 'web'),
      summary('Stopped', newFor: 'web'),
    ]) {
      expect(fitting(version), [InstanceOp.delete]);
    }
  });

  test('the_summary_counts_and_says_why', () {
    String said(InstanceOp op, [Map<String, String?>? why]) =>
        bulkSummary(op, why ?? {'a': null, 'b': null, 'c': null});
    expect(said(InstanceOp.start), 'Started 3');
    expect(said(InstanceOp.stop), 'Stopped 3');
    expect(said(InstanceOp.restart), 'Restarted 3');
    expect(said(InstanceOp.pause), 'Paused 3');
    expect(said(InstanceOp.resume), 'Resumed 3');
    expect(said(InstanceOp.delete), 'Deleted 3');
    expect(
      said(InstanceOp.stop, {'web1': null, 'db1': 'Instance is busy'}),
      'Stopped 1 of 2. db1: Instance is busy',
    );
    expect(
      said(InstanceOp.stop, {'web1': 'no', 'db1': 'never'}),
      'Stopped 0 of 2. web1: no. db1: never',
    );
  });

  test('a_name_that_is_there_twice_says_where', () {
    final web = summary('Running');
    final other = summary('Running', host: 'beta');
    final lab = summary('Running', project: 'lab');
    final db = summary('Running', name: 'db1');
    expect(bulkLabels([web, db]).values, ['web1', 'db1']);
    expect(bulkLabels([web, other, db]).values, [
      'web1 on alpha',
      'web1 on beta',
      'db1',
    ]);
    expect(bulkLabels([web, lab]).values, [
      'web1 on alpha (default)',
      'web1 on alpha (lab)',
    ]);
  });

  testWidgets('the_bar_says_how_many_each_button_is_for', (tester) async {
    await pumpApp(tester, hub: _hub());
    expect(_key('bulk-bar'), findsNothing);
    // Its host is offline.
    expect(
      tester.widget<Checkbox>(_key('select:h-b/cache1')).onChanged,
      isNull,
    );
    await _select(tester, ['h-a/web1']);
    expect(find.text('1 selected'), findsOneWidget);
    expect(find.text('Start 0'), findsOneWidget);
    expect(_isOn(tester, InstanceOp.start), isFalse);
    expect(_isOn(tester, InstanceOp.stop), isTrue);

    await tester.tap(_key('select-all'));
    await tester.pumpAndSettle();
    expect(find.text('4 selected'), findsOneWidget);
    for (final label in [
      'Start 1',
      'Stop 3',
      'Restart 2',
      'Pause 2',
      'Resume 1',
      'Delete 4',
    ]) {
      expect(find.text(label), findsOneWidget, reason: label);
    }
    await tester.tap(_key('select-all'));
    await tester.pumpAndSettle();
    expect(_key('bulk-bar'), findsNothing);

    await _select(tester, ['h-a/web1']);
    await tester.tap(_key('bulk-clear'));
    await tester.pumpAndSettle();
    expect(_key('bulk-bar'), findsNothing);
  });

  testWidgets('a_paused_one_is_called_that', (tester) async {
    await pumpApp(tester, hub: _hub());
    expect(find.text('Paused'), findsOneWidget);
    expect(find.text('Frozen'), findsNothing);
    await tester.tap(_key('filter-status'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Paused').last);
    await tester.pumpAndSettle();
    expect(_key('open:h-a/mq1'), findsOneWidget);
    expect(_key('open:h-a/web1'), findsNothing);
  });

  testWidgets('the_columns_still_sort_beside_the_boxes', (tester) async {
    await pumpApp(tester, hub: _hub());
    final table = tester.widget<DataTable>(find.byType(DataTable));
    expect(table.sortColumnIndex, 1);
    expect((table.columns[1].label as Text).data, 'Name');
  });

  testWidgets('what_a_filter_hides_is_not_selected_any_more', (tester) async {
    await pumpApp(tester, hub: _hub());
    await _select(tester, ['h-a/web1', 'h-a/db1']);
    await tester.enterText(find.byType(TextField).first, 'db1');
    await tester.pumpAndSettle();
    expect(find.text('1 selected'), findsOneWidget);
    await tester.enterText(find.byType(TextField).first, '');
    await tester.pumpAndSettle();
    expect(find.text('1 selected'), findsOneWidget);
  });

  testWidgets('on_a_phone_a_long_press_selects', (tester) async {
    await pumpApp(tester, hub: _hub(), size: narrow);
    final before = tester.getRect(_key('open:h-a/web1'));
    await tester.longPress(_key('open:h-a/web1'));
    await tester.pumpAndSettle();
    expect(find.text('1 selected'), findsOneWidget);
    // The row stays below the finger.
    expect(tester.getRect(_key('open:h-a/web1')), before);
    await tester.tap(_key('open:h-a/db1'));
    await tester.pumpAndSettle();
    expect(find.text('2 selected'), findsOneWidget);
    await tester.tap(_key('open:h-a/web1'));
    await tester.pumpAndSettle();
    expect(find.text('1 selected'), findsOneWidget);
    // Nothing happens to one that can't be selected.
    await tester.ensureVisible(_key('open:h-b/cache1'));
    await tester.tap(_key('open:h-b/cache1'));
    await tester.pumpAndSettle();
    expect(find.text('1 selected'), findsOneWidget);

    // Back ends it and stays here.
    expect(await tester.binding.handlePopRoute(), isTrue);
    await tester.pumpAndSettle();
    expect(_key('bulk-bar'), findsNothing);
    expect(_key('open:h-a/web1'), findsOneWidget);
  });

  testWidgets('a_long_press_far_down_leaves_the_list_there', (tester) async {
    final hub = signedInHub()
      ..reply(
        'GET',
        '/api/v1/instances',
        FakeReply(200, [
          for (var i = 10; i < 40; i++) instance('h-a', 'alpha', 'web$i'),
        ]),
      );
    await pumpApp(tester, hub: hub, size: narrow);
    await tester.drag(find.byType(CustomScrollView), const Offset(0, -900));
    await tester.pumpAndSettle();
    final row = _key('open:h-a/web22');
    final before = tester.getRect(row);
    await tester.longPress(row);
    await tester.pumpAndSettle();
    expect(find.text('1 selected'), findsOneWidget);
    expect(tester.getRect(row), before);
  });

  testWidgets('a_stop_asks_once_and_goes_to_each', (tester) async {
    final hub = _hub();
    for (final name in ['api1', 'web1', 'mq1']) {
      hub.reply(
        'POST',
        '${_path(name)}/actions',
        FakeReply(202, {'job_id': name}),
      );
    }
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await tester.tap(_key('select-all'));
    await tester.pumpAndSettle();
    await tester.tap(_key('bulk:stop'));
    await tester.pumpAndSettle();
    expect(find.text('Stop 3 instances?'), findsOneWidget);
    expect(find.text('api1, mq1, web1'), findsOneWidget);
    await tester.tap(_key('confirm'));
    await deliver(tester);
    // All of them, before the first has ended.
    for (final name in ['api1', 'web1', 'mq1']) {
      expect(hub.sent('POST', '${_path(name)}/actions').single.json, {
        'action': 'stop',
        'force': false,
      });
    }
    expect(hub.sent('POST', '${_path('db1')}/actions'), isEmpty);

    events.emit(_job('mq1', 'failure', 'Instance is busy'));
    events.emit(_job('api1', 'success'));
    await deliver(tester);
    expect(find.textContaining('Stopped 2'), findsNothing);
    events.emit(_job('web1', 'success'));
    await deliver(tester);
    expect(find.text('Stopped 2 of 3. mq1: Instance is busy'), findsOneWidget);
    expect(_key('bulk-bar'), findsNothing);
  });

  testWidgets('start_pause_and_resume_do_not_ask', (tester) async {
    final hub = _hub()
      ..reply('POST', '${_path('mq1')}/actions', const FakeReply(500, {}));
    await pumpApp(tester, hub: hub);
    await _select(tester, ['h-a/mq1']);
    await tester.tap(_key('bulk:resume'));
    await deliver(tester);
    expect(hub.sent('POST', '${_path('mq1')}/actions').single.json, {
      'action': 'unfreeze',
      'force': false,
    });
    expect(find.textContaining('Resumed 0 of 1. mq1: '), findsOneWidget);
  });

  testWidgets('a_delete_wants_the_number_typed', (tester) async {
    final running = instance('h-a', 'alpha', 'web1');
    final hub = _hub()
      ..reply('GET', _path('web1'), FakeReply(200, instanceDetail(running)))
      ..reply(
        'POST',
        '${_path('web1')}/actions',
        const FakeReply(202, {'job_id': 'stop'}),
      )
      ..reply('DELETE', _path('web1'), const FakeReply(202, {'job_id': 'd1'}))
      ..reply('DELETE', _path('db1'), const FakeReply(202, {'job_id': 'd2'}));
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await _select(tester, ['h-a/web1', 'h-a/db1']);
    await tester.tap(_key('bulk:delete'));
    await tester.pumpAndSettle();
    expect(
      find.textContaining('This deletes db1, web1 and their snapshots'),
      findsOneWidget,
    );
    expect(
      find.text('Force-stopped first, as they run: web1.'),
      findsOneWidget,
    );
    expect(tester.widget<FilledButton>(_key('confirm')).enabled, isFalse);
    await tester.enterText(
      find.descendant(
        of: find.byType(AlertDialog),
        matching: find.byType(TextField),
      ),
      '2',
    );
    await tester.pump();
    await tester.tap(_key('confirm'));
    await deliver(tester);
    expect(hub.sent('POST', '${_path('web1')}/actions').single.json, {
      'action': 'stop',
      'force': true,
    });
    expect(hub.sent('DELETE', _path('db1')), hasLength(1));
    events.emit(_job('stop', 'success'));
    await deliver(tester);
    expect(hub.sent('DELETE', _path('web1')), hasLength(1));
    events.emit(_job('d1', 'success'));
    events.emit(_job('d2', 'success'));
    await deliver(tester);
    expect(find.text('Deleted 2'), findsOneWidget);
  });

  testWidgets('an_ephemeral_one_is_gone_once_it_stops', (tester) async {
    final running = instance('h-a', 'alpha', 'web1');
    final hub = _hub()
      ..reply(
        'GET',
        _path('web1'),
        FakeReply(200, instanceDetail(running, ephemeral: true)),
      )
      ..reply(
        'POST',
        '${_path('web1')}/actions',
        const FakeReply(202, {'job_id': 'stop'}),
      );
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    await _select(tester, ['h-a/web1']);
    await tester.tap(_key('bulk:delete'));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.descendant(
        of: find.byType(AlertDialog),
        matching: find.byType(TextField),
      ),
      '1',
    );
    await tester.pump();
    await tester.tap(_key('confirm'));
    await deliver(tester);
    events.emit(_job('stop', 'success'));
    await deliver(tester);
    expect(hub.sent('DELETE', _path('web1')), isEmpty);
    expect(find.text('Deleted 1'), findsOneWidget);
  });

  testWidgets('one_that_went_while_it_was_asked_is_left_alone', (tester) async {
    final hub = _hub()
      ..reply('DELETE', _path('db1'), const FakeReply(202, {'job_id': 'd'}))
      ..reply('DELETE', _path('db2'), const FakeReply(202, {'job_id': 'd'}));
    final events = FakeEvents();
    await pumpApp(tester, hub: hub, events: events);
    events.emit({
      'type': 'instance.updated',
      'instance': instance('h-a', 'alpha', 'db2', status: 'Stopped'),
    });
    await tester.pumpAndSettle();
    await _select(tester, ['h-a/db1', 'h-a/db2']);
    await tester.tap(_key('bulk:delete'));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.descendant(
        of: find.byType(AlertDialog),
        matching: find.byType(TextField),
      ),
      '2',
    );
    events.emit({'type': 'instance.removed', 'host_id': 'h-a', 'name': 'db1'});
    await tester.pumpAndSettle();
    await tester.tap(_key('confirm'));
    await deliver(tester);
    expect(hub.sent('DELETE', _path('db1')), isEmpty);
    expect(hub.sent('DELETE', _path('db2')), hasLength(1));
    events.emit(_job('d', 'success'));
    await deliver(tester);
  });

  testWidgets('the_table_marks_what_is_selected_and_a_phone_too', (
    tester,
  ) async {
    await pumpApp(tester, hub: _hub(), size: narrow);
    expect(find.byType(Checkbox), findsNothing);
    await tester.longPress(_key('open:h-a/web1'));
    await tester.pumpAndSettle();
    expect(tester.widget<Checkbox>(_key('select:h-a/web1')).value, isTrue);
    expect(tester.widget<Checkbox>(_key('select:h-a/db1')).value, isFalse);
  });
}
