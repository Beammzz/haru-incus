import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../api/incus_ui_api.dart';
import 'api.dart';
import 'events.dart';
import 'session.dart';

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

/// Follows hub jobs until their `job.updated` says they ended.
class JobsController extends Notifier<void> {
  /// Jobs we wait for, by job id.
  final _waiting = <String, Completer<void>>{};

  /// Jobs that ended before their `202` reached us (or someone else's).
  final _ended = <String, Job>{}; // insertion-ordered
  static const _endedKept = 64;

  @override
  void build() {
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
  }

  /// Completes when the job succeeds. Throws [ActionFailed] if it fails.
  Future<void> follow(String jobId) {
    final done = Completer<void>();
    final ended = _ended.remove(jobId);
    if (ended != null) {
      _finish(done, ended);
    } else {
      _waiting[jobId] = done;
    }
    return done.future;
  }

  void _onEvent(AppEvent event) {
    switch (event) {
      case AppEventJobUpdated(:final job):
        _jobEnded(job);
      case AppEventResync():
        unawaited(_recheck());
      default:
        break;
    }
  }

  void _jobEnded(Job job) {
    if (job.state == JobState.running) return;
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

  static void _finish(Completer<void> done, Job job) {
    if (job.state == JobState.success) {
      done.complete();
    } else {
      done.completeError(ActionFailed(job.message ?? 'The action failed.'));
    }
  }
}

final jobsProvider = NotifierProvider<JobsController, void>(JobsController.new);
