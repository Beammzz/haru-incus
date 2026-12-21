import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/events.dart';
import '../../../core/session.dart';
import '../data/instance_view.dart';

/// Every instance on every host, kept current by `instance.*` events.
/// Per session and auto-disposed, like `hostsProvider`.
class InstancesController extends AsyncNotifier<List<InstanceSummary>> {
  @override
  Future<List<InstanceSummary>> build() async {
    ref.watch(sessionEpochProvider);
    final events = ref.watch(appEventsProvider).listen(_onEvent);
    ref.onDispose(events.cancel);
    return ref.read(apiProvider).instances.listInstances();
  }

  void _onEvent(AppEvent event) {
    final list = state.value;
    switch (event) {
      case AppEventInstanceUpdated(:final instance):
        if (list == null) return;
        final next = [
          for (final i in list)
            if (i.key != instance.key) i,
          instance,
        ]..sort(_byHostThenName);
        state = AsyncData(next);
      case AppEventInstanceRemoved(:final hostId, :final name):
        if (list == null) return;
        state = AsyncData([
          for (final i in list)
            if (!(i.hostId == hostId && i.name == name)) i,
        ]);
      case AppEventHostRemoved(:final hostId):
        if (list == null) return;
        state = AsyncData([
          for (final i in list)
            if (i.hostId != hostId) i,
        ]);
      case AppEventResync():
        ref.invalidateSelf();
      default:
        break;
    }
  }
}

/// The hub's order: host name, then instance name.
int _byHostThenName(InstanceSummary a, InstanceSummary b) {
  final byHost = a.hostName.compareTo(b.hostName);
  return byHost != 0 ? byHost : a.name.compareTo(b.name);
}

final instancesProvider =
    AsyncNotifierProvider.autoDispose<
      InstancesController,
      List<InstanceSummary>
    >(InstancesController.new);

class InstanceFilterController extends Notifier<InstanceFilter> {
  @override
  InstanceFilter build() {
    ref.watch(sessionEpochProvider); // host ids belong to one session
    return const InstanceFilter();
  }

  void set(InstanceFilter filter) => state = filter;
}

final instanceFilterProvider =
    NotifierProvider<InstanceFilterController, InstanceFilter>(
      InstanceFilterController.new,
    );
