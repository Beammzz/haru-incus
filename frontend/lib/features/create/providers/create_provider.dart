import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/jobs.dart';
import '../../../core/session.dart';
import '../../instances/data/instance_view.dart';
import '../data/create_extras.dart';
import '../data/create_form.dart';
import '../data/iso_form.dart';
import '../data/linux_form.dart';
import '../data/wizard_steps.dart';

/// The registries the hub knows.
final registriesProvider = FutureProvider.autoDispose<List<Registry>>((ref) {
  ref.watch(sessionEpochProvider);
  return ref.read(apiProvider).registries.listRegistries();
});

/// A host's pools, volumes, profiles and networks, and whether it can run VMs,
/// as one of its projects has them; read when the form picks them.
final hostOptionsProvider = FutureProvider.autoDispose
    .family<HostOptions, ProjectRef>((ref, of) {
      ref.watch(sessionEpochProvider);
      return ref
          .read(apiProvider)
          .hosts
          .hostOptions(host: of.hostId, project: of.queryProject);
    });

/// The images that fit a host. Only for Linux containers and VMs: it can take
/// the hub 20 s, which the OCI form must not wait for.
final linuxImagesProvider = FutureProvider.autoDispose
    .family<List<LinuxImage>, String>((ref, hostId) {
      ref.watch(sessionEpochProvider);
      return ref.read(apiProvider).hosts.listLinuxImages(host: hostId);
    });

/// Creates instances. It outlives the form, so a job can be followed after
/// the page is left.
class Creator {
  Creator(this._ref);

  final Ref _ref;

  /// Completes when the job succeeds. Throws `ActionFailed` for a failed job,
  /// or the call's error if the hub refused. [onAccepted] runs when it didn't:
  /// the job is running.
  Future<void> create(
    ProjectRef where,
    CreateInstance request, {
    required void Function() onAccepted,
  }) async {
    // Alive before the call, so its `job.updated` isn't missed.
    final jobs = _ref.read(jobsProvider.notifier);
    final reply = await _ref
        .read(apiProvider)
        .instances
        .createInstance(
          host: where.hostId,
          project: where.queryProject,
          body: request,
        );
    onAccepted();
    await jobs.follow(reply.jobId);
  }
}

final creatorProvider = Provider<Creator>(Creator.new);

/// What the create form had typed when the session ended.
typedef CreateDraft = ({
  CreateForm form,
  LinuxForm linux,
  IsoForm iso,
  CreateExtras extras,
  CreateMode mode,
  CreateStep step,
});

/// Whose form it was.
typedef CreateDraftKey = ({String? server, String user});

/// Kept in memory only, and past the session, so it doesn't watch it.
final createDraftsProvider = Provider((ref) => <CreateDraftKey, CreateDraft>{});
