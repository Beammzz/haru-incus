import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/host_read.dart';
import '../../../core/jobs.dart';
import '../../../core/session.dart';
import '../../instances/data/instance_view.dart';
import '../../instances/providers/instance_detail_provider.dart';
import '../../profiles/data/profile_target.dart';
import '../../profiles/providers/profiles_provider.dart';
import '../data/editor_target.dart';

/// What of one target can be changed. It can hold passwords, so it is in
/// memory only, while something shows it.
class EditorController extends HostReadController<Editable> {
  EditorController(this.target) : super(target.hostId);

  final EditorTarget target;

  @override
  Future<Editable> read() => target.read();

  @override
  bool changes(AppEvent event) => target.changedBy(event);
}

final editorProvider = AsyncNotifierProvider.autoDispose
    .family<EditorController, Editable, EditorTarget>(EditorController.new);

/// The networks that a network card can be on, as a project has them: the hub
/// checks the card there.
final cardNetworksProvider = FutureProvider.autoDispose
    .family<List<Network>, ProjectRef>((ref, of) {
      ref.watch(sessionEpochProvider);
      return ref
          .read(apiProvider)
          .networks
          .listNetworks(host: of.hostId, project: of.queryProject);
    });

/// Runs what changes a target. It outlives the pages, so a job can be followed
/// after its dialog or page is gone.
class EditorActions {
  EditorActions(this._ref);

  final Ref _ref;

  /// Completes when the job that [send] starts succeeds. Throws `ActionFailed`
  /// for a failed job, or the call's error if the hub refused. [onAccepted]
  /// runs when it didn't: the job is running. However it ends, the target is
  /// read again.
  Future<void> run(
    EditorTarget target,
    Future<String> Function() send, {
    void Function()? onAccepted,
  }) async {
    // Alive before the call, so its `job.updated` isn't missed.
    final jobs = _ref.read(jobsProvider.notifier);
    try {
      final id = await send();
      onAccepted?.call();
      await jobs.follow(id);
    } finally {
      changed(target);
    }
  }

  /// Read it again: something was written, or a write was refused.
  void changed(EditorTarget target) {
    _ref.invalidate(editorProvider(target));
    if (target case InstanceTarget(:final instance)) {
      final detail = instanceDetailProvider(instance);
      if (_ref.read(detail.exists)) _ref.read(detail.notifier).refresh();
    }
    // Its page lists who has it, which a refusal can be about.
    if (target case ProfileTarget(:final profile)) {
      _ref.invalidate(profilesProvider(profile.hostId));
    }
  }
}

final editorActionsProvider = Provider<EditorActions>(EditorActions.new);

/// Whether the open YAML page has changes that aren't saved.
final unsavedYamlProvider = Provider((ref) {
  final unsaved = ValueNotifier(false);
  ref.onDispose(unsaved.dispose);
  return unsaved;
});
