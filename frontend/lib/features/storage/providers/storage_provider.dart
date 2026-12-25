import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/events.dart';
import '../../../core/session.dart';

/// Jobs that change what [StorageController] has without Incus saying so for
/// the storage: the S3 address, also when a network moves it, and who uses a
/// volume.
const _unannounced = {
  's3.set',
  'network.update',
  'network.delete',
  'volume.attach',
  'volume.detach',
};

/// Pools, volumes, buckets and S3 of one host, read again when they change or
/// the host comes back.
class StorageController extends AsyncNotifier<HostStorage> {
  StorageController(this.hostId);

  final String hostId;

  @override
  Future<HostStorage> build() async {
    ref.watch(sessionEpochProvider);
    final events = ref.watch(appEventsProvider).listen(_onEvent);
    ref.onDispose(events.cancel);
    return ref.read(apiProvider).storage.getStorage(host: hostId);
  }

  void _onEvent(AppEvent event) {
    switch (event) {
      case AppEventStorageChanged() when event.hostId == hostId:
      case AppEventHostStatus(status: HostStatusOnline())
          when event.hostId == hostId:
      // However it ended: a failed one may have changed something.
      case AppEventJobUpdated(:final job)
          when job.hostId == hostId &&
              job.state != JobState.running &&
              _unannounced.contains(job.kind):
      case AppEventResync():
        ref.invalidateSelf();
      default:
        break;
    }
  }
}

final storageProvider = AsyncNotifierProvider.autoDispose
    .family<StorageController, HostStorage, String>(StorageController.new);
