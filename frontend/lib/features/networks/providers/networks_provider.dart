import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/host_read.dart';

/// The Networks page, of [host] or of all hosts.
String networksPath({String? host}) => Uri(
  path: '/networks',
  queryParameters: host == null ? null : {'host': host},
).toString();

/// The networks of one host.
class NetworksController extends HostReadController<List<Network>> {
  NetworksController(super.hostId);

  @override
  Future<List<Network>> read() =>
      ref.read(apiProvider).networks.listNetworks(host: hostId);

  @override
  bool changes(AppEvent event) => switch (event) {
    AppEventNetworksChanged() => event.hostId == hostId,
    // The event of the change can get lost.
    AppEventJobUpdated(:final job) =>
      job.hostId == hostId &&
          job.state != JobState.running &&
          job.kind.startsWith('network.'),
    _ => false,
  };
}

final networksProvider = AsyncNotifierProvider.autoDispose
    .family<NetworksController, List<Network>, String>(NetworksController.new);
