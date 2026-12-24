import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/events.dart';
import '../../../core/session.dart';
import '../data/host_view.dart';

/// All hosts, kept current by `host.*` events. Read afresh for every session
/// ([sessionEpochProvider]) and dropped when nothing shows them.
class HostsController extends AsyncNotifier<List<HostSummary>> {
  @override
  Future<List<HostSummary>> build() async {
    ref.watch(sessionEpochProvider);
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
        // Its agent has connected, maybe a newer one: the event has no version.
        if (status is HostStatusOnline) ref.invalidateSelf();
      case AppEventHostRemoved(:final hostId):
        if (hosts == null) return;
        state = AsyncData([
          for (final h in hosts)
            if (h.id != hostId) h,
        ]);
      case AppEventResync():
        ref.invalidateSelf();
      // `host.stats` is for the host detail page (a later task).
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

  /// Remove a host (needs a fresh code): its agent can't connect any more.
  Future<void> remove(String id) async {
    await ref.read(apiProvider).hosts.deleteHost(id: id);
    if (ref.mounted) ref.invalidateSelf();
  }
}

final hostsProvider =
    AsyncNotifierProvider.autoDispose<HostsController, List<HostSummary>>(
      HostsController.new,
    );

/// Hosts by id, for the instance list (empty until loaded).
final hostsByIdProvider = Provider.autoDispose<Map<String, HostSummary>>((ref) {
  final hosts = ref.watch(hostsProvider).value ?? const [];
  return {for (final h in hosts) h.id: h};
});
