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

  /// Counts the rounds of [_recheck]; an older one stops.
  int _round = 0;
  Timer? _retry;

  @override
  void build() {
    ref.watch(sessionEpochProvider);
    final events = ref.watch(appEventsProvider).listen(_onEvent);
    ref.onDispose(() {
      events.cancel();
      _round++;
      _retry?.cancel();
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

  /// After missed events, ask the hub about the jobs still waited for, until
  /// it has answered about each: an end that was missed doesn't come again.
  Future<void> _recheck([int attempt = 0]) async {
    _retry?.cancel();
    final round = ++_round;
    var unanswered = false;
    for (final id in _waiting.keys.toList()) {
      try {
        final job = await ref.read(apiProvider).jobs.getJob(id: id);
        if (round != _round) return;
        _jobEnded(job);
      } on Object catch (error) {
        if (round != _round) return;
        if (errorCode(error) == 'not_found') {
          // Gone (expired): it ended, but how is unknown.
          _waiting.remove(id)?.completeError(const ActionOutcomeUnknown());
        } else if (_waiting.containsKey(id)) {
          unanswered = true;
        }
      }
    }
    if (unanswered) {
      _retry = Timer(backoff(attempt), () => _recheck(attempt + 1));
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
