import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/jobs.dart';
import '../../../core/session.dart';

/// The registries the hub knows.
final registriesProvider = FutureProvider.autoDispose<List<Registry>>((ref) {
  ref.watch(sessionEpochProvider);
  return ref.read(apiProvider).registries.listRegistries();
});

/// A host's storage pools and volumes, read when the form picks the host.
final hostOptionsProvider = FutureProvider.autoDispose
    .family<HostOptions, String>((ref, hostId) {
      ref.watch(sessionEpochProvider);
      return ref.read(apiProvider).hosts.hostOptions(host: hostId);
    });

/// Creates containers. It outlives the form, so a job can be followed after
/// the page is left.
class Creator {
  Creator(this._ref);

  final Ref _ref;

  /// Completes when the job succeeds. Throws `ActionFailed` for a failed job,
  /// or the call's error if the hub refused. [onAccepted] runs when it didn't:
  /// the job is running.
  Future<void> create(
    String hostId,
    CreateInstance request, {
    required void Function() onAccepted,
  }) async {
    // Alive before the call, so its `job.updated` isn't missed.
    final jobs = _ref.read(jobsProvider.notifier);
    final reply = await _ref
        .read(apiProvider)
        .instances
        .createInstance(host: hostId, body: request);
    onAccepted();
    await jobs.follow(reply.jobId);
  }
}

final creatorProvider = Provider<Creator>(Creator.new);
