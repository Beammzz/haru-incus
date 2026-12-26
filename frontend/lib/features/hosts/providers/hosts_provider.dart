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
        _show([
          for (final h in hosts) h.id == hostId ? h.withStatus(status) : h,
        ]);
        // Its agent has connected, maybe a newer one: the event has no version.
        if (status is HostStatusOnline) ref.invalidateSelf();
      case AppEventHostRemoved(:final hostId):
        if (hosts == null) return;
        _show([
          for (final h in hosts)
            if (h.id != hostId) h,
        ]);
      case AppEventHostStats(:final hostId, :final data):
        if (hosts == null) return;
        _show([
          for (final h in hosts)
            h.id == hostId ? h.withInfo(data.additionalProperties) : h,
        ]);
      case AppEventResync():
        ref.invalidateSelf();
      default:
        break;
    }
  }

  /// Show [next], an event's change to the list. It doesn't make up for a
  /// reload that failed or still runs: the state goes on saying so.
  void _show(List<HostSummary> next) {
    final before = state;
    state = AsyncData(next);
    if (before.isLoading) {
      state = const AsyncLoading();
    } else if (before case AsyncValue(:final error?, :final stackTrace?)) {
      state = AsyncError(error, stackTrace);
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
