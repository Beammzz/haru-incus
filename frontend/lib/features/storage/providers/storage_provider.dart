import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/host_read.dart';

/// Jobs that change what [StorageController] has without Incus saying so for
/// the storage: the S3 address, also when a network moves it, and who uses a
/// volume.
const _unannounced = {
  's3.set',
  'network.update',
  'network.delete',
  'volume.attach',
  'volume.detach',
  'iso.download',
  'iso.import',
};

/// Pools, volumes, buckets and S3 of one host.
class StorageController extends HostReadController<HostStorage> {
  StorageController(super.hostId);

  @override
  Future<HostStorage> read() =>
      ref.read(apiProvider).storage.getStorage(host: hostId, allProjects: true);

  @override
  bool changes(AppEvent event) => switch (event) {
    AppEventStorageChanged() => event.hostId == hostId,
    // However it ended: a failed one may have changed something.
    AppEventJobUpdated(:final job) =>
      job.hostId == hostId &&
          job.state != JobState.running &&
          _unannounced.contains(job.kind),
    _ => false,
  };
}

final storageProvider = AsyncNotifierProvider.autoDispose
    .family<StorageController, HostStorage, String>(StorageController.new);
