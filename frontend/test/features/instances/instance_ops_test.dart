import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/api/incus_ui_api.dart' show AppEvent;
import 'package:incusui/core/api.dart';
import 'package:incusui/core/events.dart';
import 'package:incusui/core/jobs.dart';
import 'package:incusui/core/session.dart';
import 'package:incusui/features/instances/data/instance_op.dart';
import 'package:incusui/features/instances/providers/instance_actions.dart';

import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const web = (hostId: 'h-a', project: 'default', name: 'web1');
const base = '/api/v1/hosts/h-a/instances/web1';

void main() {
  late FakeHub hub;
  late ProviderContainer container;
  late InstanceActionsController ops;

  setUp(() {
    hub = FakeHub()
      ..reply('POST', '$base/actions', const FakeReply(202, {'job_id': 'stop'}))
      ..reply('DELETE', base, const FakeReply(202, {'job_id': 'del'}));
    container = ProviderContainer(
      overrides: [
        authModeProvider.overrideWithValue(AuthMode.cookie),
        webOriginProvider.overrideWithValue(webOrigin),
        dioProvider.overrideWith(
          (ref) => createDio(ref)..interceptors.add(hub),
        ),
      ],
    );
    addTearDown(container.dispose);
    ops = container.read(instanceActionsProvider.notifier);
  });

  // Turns of the event loop, not a span of time, which a busy machine
  // overshoots before the request is out.
  Future<void> settle() => pumpEventQueue();

  Future<void> jobEnds(String id, String state, [String? message]) async {
    container
        .read(eventBusProvider)
        .add(
          AppEvent.fromJson({
            'type': 'job.updated',
            'job': {
              'id': id,
              'kind': 'x',
              'host_id': 'h-a',
              'state': state,
              'message': ?message,
            },
          }),
        );
    await settle();
  }

  List<RecordedRequest> stops() => hub.sent('POST', '$base/actions');
  List<RecordedRequest> deletes() => hub.sent('DELETE', base);

  test('force_stop_sends_force_true', () async {
    final done = ops.run(web, InstanceOp.forceStop);
    await settle();
    expect(stops().single.json, {'action': 'stop', 'force': true});
    expect(container.read(instanceActionsProvider), {
      'h-a/web1': InstanceOp.forceStop,
    });
    await jobEnds('stop', 'success');
    expect(await done, isTrue);
    expect(container.read(instanceActionsProvider), isEmpty);
  });

  test('delete_running_force_stops_first', () async {
    final done = ops.delete(web, running: true, ephemeral: false);
    await settle();
    expect(stops().single.json, {'action': 'stop', 'force': true});
    expect(deletes(), isEmpty);
    await jobEnds('stop', 'success');
    expect(deletes(), hasLength(1));
    expect(container.read(instanceActionsProvider), {
      'h-a/web1': InstanceOp.delete,
    });
    await jobEnds('del', 'success');
    expect(await done, isTrue);
  });

  test('delete_stopped_only_deletes', () async {
    final done = ops.delete(web, running: false, ephemeral: false);
    await settle();
    expect(stops(), isEmpty);
    await jobEnds('del', 'success');
    expect(await done, isTrue);
  });

  test('delete_stops_there_if_the_force_stop_fails', () async {
    final done = ops.delete(web, running: true, ephemeral: false);
    final failed = expectLater(
      done,
      throwsA(isA<ActionFailed>().having((e) => e.message, 'message', 'stuck')),
    );
    await settle();
    await jobEnds('stop', 'failure', 'stuck');
    await failed;
    expect(deletes(), isEmpty);
    expect(container.read(instanceActionsProvider), isEmpty);
  });

  test('delete_running_ephemeral_only_stops', () async {
    final done = ops.delete(web, running: true, ephemeral: true);
    await settle();
    await jobEnds('stop', 'success');
    expect(await done, isTrue);
    expect(deletes(), isEmpty);
  });

  test('second_operation_on_a_busy_instance_is_refused', () async {
    final first = ops.run(web, InstanceOp.stop);
    await settle();
    expect(await ops.run(web, InstanceOp.restart), isFalse);
    expect(await ops.createSnapshot(web), isFalse);
    expect(stops(), hasLength(1));
    await jobEnds('stop', 'success');
    expect(await first, isTrue);
  });

  test('a_job_that_ends_before_its_reply_still_counts', () async {
    hub.on('POST', '$base/actions', (_) {
      container
          .read(eventBusProvider)
          .add(
            AppEvent.fromJson({
              'type': 'job.updated',
              'job': {
                'id': 'quick',
                'kind': 'x',
                'host_id': 'h-a',
                'state': 'success',
              },
            }),
          );
      return const FakeReply(202, {'job_id': 'quick'});
    });
    expect(await ops.run(web, InstanceOp.start), isTrue);
  });

  test('snapshot operations send what they should', () async {
    const snaps = '$base/snapshots';
    const odd = '$snaps/before%20upgrade%2012%3A30';
    hub
      ..reply('POST', snaps, const FakeReply(202, {'job_id': 's'}))
      ..reply('POST', '$odd/restore', const FakeReply(202, {'job_id': 's'}))
      ..reply('DELETE', odd, const FakeReply(202, {'job_id': 's'}));
    Future<void> finish(Future<bool> op) async {
      await settle();
      await jobEnds('s', 'success');
      expect(await op, isTrue);
    }

    await finish(ops.createSnapshot(web, name: 'pre-upgrade'));
    await finish(ops.createSnapshot(web));
    expect(hub.sent('POST', snaps).map((r) => r.json), [
      {'name': 'pre-upgrade'},
      <String, Object?>{},
    ]);
    await finish(ops.restoreSnapshot(web, 'before upgrade 12:30'));
    expect(hub.sent('POST', '$odd/restore'), hasLength(1));
    await finish(ops.deleteSnapshot(web, 'before upgrade 12:30'));
    expect(hub.sent('DELETE', odd), hasLength(1));
  });
}
