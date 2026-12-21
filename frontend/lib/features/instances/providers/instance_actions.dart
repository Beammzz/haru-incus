import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart' as api;
import '../../../core/api.dart';
import '../../../core/events.dart';
import '../../../core/session.dart';
import '../data/instance_view.dart';

/// A job that ended in `failure`, with the hub's message.
class ActionFailed implements Exception {
  const ActionFailed(this.message);

  final String message;

  @override
  String toString() => message;
}

/// The job ended but its result is unknown (the hub no longer has it).
class ActionOutcomeUnknown implements Exception {
  const ActionOutcomeUnknown();

  @override
  String toString() => 'finished, result unknown';
}

/// Start/stop/restart, each followed until its job's `job.updated` says it
/// ended. State: the instances (by [InstanceView.key]) with an action running.
class InstanceActionsController extends Notifier<Map<String, api.Action>> {
  /// Jobs we wait for, by job id.
  final _waiting = <String, Completer<void>>{};

  /// Jobs that ended before their `202` reached us (or someone else's).
  final _ended = <String, api.Job>{}; // insertion-ordered
  static const _endedKept = 64;

  @override
  Map<String, api.Action> build() {
    ref.watch(sessionEpochProvider);
    final events = ref.watch(appEventsProvider).listen(_onEvent);
    ref.onDispose(() {
      events.cancel();
      // A new session: nobody can tell us how these ended.
      for (final done in _waiting.values) {
        done.completeError(const ActionOutcomeUnknown());
      }
      _waiting.clear();
      _ended.clear();
    });
    return const {};
  }

  /// Run [action] on [instance]; completes when its job ends. Throws
  /// [ActionFailed] for a failed job, or the call's error if the hub refused.
  Future<void> run(api.InstanceSummary instance, api.Action action) async {
    final key = instance.key;
    if (state.containsKey(key)) return;
    state = {...state, key: action};
    try {
      final reply = await ref
          .read(apiProvider)
          .instances
          .instanceAction(
            host: instance.hostId,
            name: instance.name,
            body: api.ActionRequest(action: action, force: false),
          );
      final done = Completer<void>();
      final ended = _ended.remove(reply.jobId);
      if (ended != null) {
        _finish(done, ended);
      } else {
        _waiting[reply.jobId] = done;
      }
      await done.future;
    } finally {
      if (ref.mounted) state = {...state}..remove(key);
    }
  }

  void _onEvent(api.AppEvent event) {
    switch (event) {
      case api.AppEventJobUpdated(:final job):
        _jobEnded(job);
      case api.AppEventResync():
        unawaited(_recheck());
      default:
        break;
    }
  }

  void _jobEnded(api.Job job) {
    if (job.state == api.JobState.running) return;
    final done = _waiting.remove(job.id);
    if (done != null) {
      _finish(done, job);
      return;
    }
    _ended[job.id] = job;
    if (_ended.length > _endedKept) _ended.remove(_ended.keys.first);
  }

  /// After missed events, ask the hub about the jobs still waited for.
  Future<void> _recheck() async {
    for (final id in _waiting.keys.toList()) {
      try {
        _jobEnded(await ref.read(apiProvider).jobs.getJob(id: id));
      } on Object catch (error) {
        // Gone (expired): it ended, but how is unknown. Unreachable: keep waiting.
        final done = errorCode(error) == 'not_found'
            ? _waiting.remove(id)
            : null;
        done?.completeError(const ActionOutcomeUnknown());
      }
    }
  }

  static void _finish(Completer<void> done, api.Job job) {
    if (job.state == api.JobState.success) {
      done.complete();
    } else {
      done.completeError(ActionFailed(job.message ?? 'The action failed.'));
    }
  }
}

final instanceActionsProvider =
    NotifierProvider<InstanceActionsController, Map<String, api.Action>>(
      InstanceActionsController.new,
    );
