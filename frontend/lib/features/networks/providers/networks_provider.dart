import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/events.dart';
import '../../../core/session.dart';

/// The Networks page, of [host] or of all hosts.
String networksPath({String? host}) => Uri(
  path: '/networks',
  queryParameters: host == null ? null : {'host': host},
).toString();

/// The networks of one host, read again when they change or the host comes
/// back.
class NetworksController extends AsyncNotifier<List<Network>> {
  NetworksController(this.hostId);

  final String hostId;

  @override
  Future<List<Network>> build() async {
    ref.watch(sessionEpochProvider);
    final events = ref.watch(appEventsProvider).listen(_onEvent);
    ref.onDispose(events.cancel);
    return ref.read(apiProvider).networks.listNetworks(host: hostId);
  }

  void _onEvent(AppEvent event) {
    switch (event) {
      case AppEventNetworksChanged() when event.hostId == hostId:
      case AppEventHostStatus(status: HostStatusOnline())
          when event.hostId == hostId:
      case AppEventResync():
        ref.invalidateSelf();
      default:
        break;
    }
  }
}

final networksProvider = AsyncNotifierProvider.autoDispose
    .family<NetworksController, List<Network>, String>(NetworksController.new);
