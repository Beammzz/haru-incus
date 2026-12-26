import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/jobs.dart';
import 'storage_provider.dart';

/// A request that starts a job on a host's storage.
typedef VolumeCall = Future<ActionResponse> Function(StorageClient storage);

/// Runs what changes volumes. It outlives the pages, so a job can be followed
/// after its dialog or page is gone.
class VolumeActions {
  VolumeActions(this._ref);

  final Ref _ref;

  /// Completes when the job succeeds. Throws `ActionFailed` for a failed job,
  /// or the call's error if the hub refused. [onAccepted] runs when it didn't:
  /// the job is running.
  Future<void> run(
    String hostId,
    VolumeCall call, {
    void Function()? onAccepted,
  }) async {
    // Alive before the call, so its `job.updated` isn't missed.
    final jobs = _ref.read(jobsProvider.notifier);
    final reply = await call(_ref.read(apiProvider).storage);
    onAccepted?.call();
    try {
      await jobs.follow(reply.jobId);
    } finally {
      // The event that says so can get lost.
      _ref.invalidate(storageProvider(hostId));
    }
  }
}

/// How the hub words a job that failed on its way to the host, or after it
/// (`storage/volumes.rs`, `agents/`, `incus.rs`, `jobs.rs` of the hub).
const _notTheHosts = [
  'it was changed meanwhile',
  "the host's agent is not connected",
  'no reply from the agent',
  'too many requests queued',
  'the request is over',
  'gave up waiting',
  'the job crashed',
];

/// Why an ISO wasn't ejected. Incus doesn't say that a running VM may have to
/// be stopped for it.
String ejectError(
  Object error, {
  required String instance,
  required bool running,
}) {
  final why = errorMessage(error);
  final onHost = error is ActionFailed && !_notTheHosts.any(why.startsWith);
  if (!onHost || !running) return why;
  return '${why.endsWith('.') ? why : '$why.'} Stop $instance first.';
}

final volumeActionsProvider = Provider<VolumeActions>(VolumeActions.new);
