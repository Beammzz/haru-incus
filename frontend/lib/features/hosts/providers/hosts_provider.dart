import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/events.dart';
import '../data/host_view.dart';

/// All hosts, kept current by `host.*` events. Auto-disposed, so signing in
/// again (after a sign-out or a `401`) reads them afresh.
class HostsController extends AsyncNotifier<List<HostSummary>> {
  @override
  Future<List<HostSummary>> build() async {
    final events = ref.watch(appEventsProvider).listen(_onEvent);
    ref.onDispose(events.cancel);
    return ref.read(apiProvider).hosts.listHosts();
  }

  void _onEvent(AppEvent event) {
    final hosts = state.value;
    switch (event) {
      case AppEventHostStatus(:final hostId, :final status):
        if (hosts == null) return;
        if (!hosts.any((h) => h.id == hostId)) {
          ref.invalidateSelf(); // a host we have not listed yet
          return;
        }
        state = AsyncData([
          for (final h in hosts) h.id == hostId ? h.withStatus(status) : h,
        ]);
      case AppEventHostRemoved(:final hostId):
        if (hosts == null) return;
        state = AsyncData([
          for (final h in hosts)
            if (h.id != hostId) h,
        ]);
      case AppEventResync():
        ref.invalidateSelf();
      default:
        break;
    }
  }

  /// Add a host; the reply carries its one-time install command.
  Future<CreateResponse> create(String name) async {
    final reply = await ref
        .read(apiProvider)
        .hosts
        .createHost(body: CreateRequest(name: name));
    ref.invalidateSelf();
    return reply;
  }
}

final hostsProvider = AsyncNotifierProvider<HostsController, List<HostSummary>>(
  HostsController.new,
);

/// Hosts by id, for the instance list (empty until loaded).
final hostsByIdProvider = Provider.autoDispose<Map<String, HostSummary>>((ref) {
  final hosts = ref.watch(hostsProvider).value ?? const [];
  return {for (final h in hosts) h.id: h};
});
