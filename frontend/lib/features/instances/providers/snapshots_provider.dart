import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/events.dart';
import '../../../core/session.dart';
import '../data/instance_view.dart';

/// An instance's snapshots, newest first; read again when the instance changes
/// or its host comes back.
class SnapshotsController extends AsyncNotifier<List<Snapshot>> {
  SnapshotsController(this.instance);

  final InstanceRef instance;

  @override
  Future<List<Snapshot>> build() async {
    ref.watch(sessionEpochProvider);
    final events = ref.watch(appEventsProvider).listen(_onEvent);
    ref.onDispose(events.cancel);
    return ref
        .read(apiProvider)
        .instances
        .listSnapshots(
          host: instance.hostId,
          project: instance.queryProject,
          name: instance.name,
        );
  }

  void _onEvent(AppEvent event) {
    switch (event) {
      case AppEventInstanceChanged() when event.ref == instance:
      case AppEventHostStatus(status: HostStatusOnline())
          when event.hostId == instance.hostId:
      case AppEventResync():
        ref.invalidateSelf();
      default:
        break;
    }
  }
}

final snapshotsProvider = AsyncNotifierProvider.autoDispose
    .family<SnapshotsController, List<Snapshot>, InstanceRef>(
      SnapshotsController.new,
    );
