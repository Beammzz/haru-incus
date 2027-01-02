import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/jobs.dart';
import '../../../core/session.dart';
import '../data/instance_op.dart';
import '../data/instance_view.dart';

/// Everything the app does to instances, one operation at a time for each.
/// State: the instances (by [InstanceView.key]) with one running.
///
/// Each method completes when its job ends: `true` when it worked, `false` if
/// the instance was already busy. It throws [ActionFailed] for a failed job,
/// or the call's error if the hub refused.
class InstanceActionsController extends Notifier<Map<String, InstanceOp>> {
  @override
  Map<String, InstanceOp> build() {
    ref.watch(sessionEpochProvider);
    // Alive before the first call, so no `job.updated` is missed.
    ref.listen(jobsProvider, (_, _) {});
    return const {};
  }

  InstancesClient get _api => ref.read(apiProvider).instances;

  /// [op] is start, stop, force stop, restart, pause or resume.
  Future<bool> run(InstanceRef instance, InstanceOp op) =>
      _busy(instance, op, () => _action(instance, op));

  /// A running instance is force-stopped first. An ephemeral one is then gone
  /// already: Incus deletes it when it stops. Without [ephemeral] the hub is
  /// asked.
  Future<bool> delete(
    InstanceRef instance, {
    required bool running,
    bool? ephemeral,
  }) => _busy(instance, InstanceOp.delete, () async {
    if (running) {
      final goes = ephemeral ?? await _isEphemeral(instance);
      await _action(instance, InstanceOp.forceStop);
      if (goes) return;
    }
    await _follow(
      _api.deleteInstance(
        host: instance.hostId,
        project: instance.queryProject,
        name: instance.name,
      ),
    );
  });

  /// Swap in a container of the tag's newest image.
  Future<bool> update(InstanceRef instance) => _busy(
    instance,
    InstanceOp.update,
    () => _follow(
      _api.updateInstance(
        host: instance.hostId,
        project: instance.queryProject,
        name: instance.name,
      ),
    ),
  );

  /// Back to the kept version, or finish what was cut short. There may be no
  /// instance of this name just now.
  Future<bool> rollback(InstanceRef instance) => _busy(
    instance,
    InstanceOp.rollback,
    () => _follow(
      _api.rollbackInstance(
        host: instance.hostId,
        project: instance.queryProject,
        name: instance.name,
      ),
    ),
  );

  /// Swap in a fresh system made from an image: one of the image server, or with
  /// [local] the fingerprint of one that the host keeps.
  Future<bool> rebuild(
    InstanceRef instance, {
    required String alias,
    required bool local,
  }) => _busy(
    instance,
    InstanceOp.rebuild,
    () => _follow(
      _api.rebuildInstance(
        host: instance.hostId,
        project: instance.queryProject,
        name: instance.name,
        body: RebuildInstance(alias: alias, local: local),
      ),
    ),
  );

  /// Without a [name] Incus picks one.
  Future<bool> createSnapshot(
    InstanceRef instance, {
    String? name,
    int? expiresAt,
  }) => _busy(
    instance,
    InstanceOp.createSnapshot,
    () => _follow(
      _api.createSnapshot(
        host: instance.hostId,
        project: instance.queryProject,
        name: instance.name,
        body: CreateSnapshotRequest(name: name, expiresAt: expiresAt),
      ),
    ),
  );

  Future<bool> updateSnapshot(
    InstanceRef instance,
    String snapshot, {
    required int? expiresAt,
  }) => _busy(
    instance,
    InstanceOp.updateSnapshot,
    () => _follow(
      _api.updateSnapshot(
        host: instance.hostId,
        project: instance.queryProject,
        name: instance.name,
        snap: snapshot,
        body: UpdateSnapshotRequest(expiresAt: expiresAt),
      ),
    ),
  );

  Future<bool> renameSnapshot(
    InstanceRef instance,
    String snapshot, {
    required String newName,
  }) => _busy(
    instance,
    InstanceOp.renameSnapshot,
    () => _follow(
      _api.renameSnapshot(
        host: instance.hostId,
        project: instance.queryProject,
        name: instance.name,
        snap: snapshot,
        body: RenameSnapshotRequest(name: newName),
      ),
    ),
  );

  Future<bool> restoreSnapshot(InstanceRef instance, String snapshot) => _busy(
    instance,
    InstanceOp.restoreSnapshot,
    () => _follow(
      _api.restoreSnapshot(
        host: instance.hostId,
        project: instance.queryProject,
        name: instance.name,
        snap: snapshot,
      ),
    ),
  );

  Future<bool> deleteSnapshot(InstanceRef instance, String snapshot) => _busy(
    instance,
    InstanceOp.deleteSnapshot,
    () => _follow(
      _api.deleteSnapshot(
        host: instance.hostId,
        project: instance.queryProject,
        name: instance.name,
        snap: snapshot,
      ),
    ),
  );

  Future<bool> deleteSnapshots(InstanceRef instance, List<String> names) =>
      _busy(
        instance,
        InstanceOp.deleteSnapshots,
        () => _follow(
          _api.deleteSnapshots(
            host: instance.hostId,
            project: instance.queryProject,
            name: instance.name,
            body: DeleteSnapshotsRequest(names: names),
          ),
        ),
      );

  Future<bool> _isEphemeral(InstanceRef instance) async {
    final detail = await _api.getInstance(
      host: instance.hostId,
      project: instance.queryProject,
      name: instance.name,
    );
    return detail.ephemeral;
  }

  Future<void> _action(InstanceRef instance, InstanceOp op) => _follow(
    _api.instanceAction(
      host: instance.hostId,
      project: instance.queryProject,
      name: instance.name,
      body: ActionRequest(
        action: switch (op) {
          InstanceOp.start => Action.start,
          InstanceOp.stop || InstanceOp.forceStop => Action.stop,
          InstanceOp.restart => Action.restart,
          InstanceOp.pause => Action.freeze,
          InstanceOp.resume => Action.unfreeze,
          _ => throw ArgumentError.value(op, 'op', 'not a state change'),
        },
        force: op == InstanceOp.forceStop,
      ),
    ),
  );

  Future<void> _follow(Future<ActionResponse> call) async {
    final reply = await call;
    await ref.read(jobsProvider.notifier).follow(reply.jobId);
  }

  Future<bool> _busy(
    InstanceRef instance,
    InstanceOp op,
    Future<void> Function() body,
  ) async {
    final key = instance.key;
    if (state.containsKey(key)) return false;
    state = {...state, key: op};
    try {
      await body();
      return true;
    } finally {
      if (ref.mounted) state = {...state}..remove(key);
    }
  }
}

final instanceActionsProvider =
    NotifierProvider<InstanceActionsController, Map<String, InstanceOp>>(
      InstanceActionsController.new,
    );
