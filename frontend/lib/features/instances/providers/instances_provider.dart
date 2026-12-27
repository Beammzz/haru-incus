import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/events.dart';
import '../../../core/session.dart';
import '../data/instance_view.dart';

/// Every instance on every host, kept current by `instance.*` events.
/// Per session and auto-disposed, like `hostsProvider`.
class InstancesController extends AsyncNotifier<List<InstanceSummary>> {
  List<InstanceSummary>? _read;

  /// Whether the list is as the hub sent it, with no event since. A hub that
  /// has just started sends one event per instance, so until the next read a
  /// list may have only some of a host's.
  bool get isAsRead => _read != null && identical(state.value, _read);

  @override
  Future<List<InstanceSummary>> build() async {
    ref.watch(sessionEpochProvider);
    final events = ref.watch(appEventsProvider).listen(_onEvent);
    ref.onDispose(events.cancel);
    return _read = await ref
        .read(apiProvider)
        .instances
        .listInstances(allProjects: true);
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
        ]..sort(_byHostNameProject);
        _show(next);
      case AppEventInstanceRemoved():
        if (list == null) return;
        _show([
          for (final i in list)
            if (i.ref != event.ref) i,
        ]);
      case AppEventHostRemoved(:final hostId):
        if (list == null) return;
        _show([
          for (final i in list)
            if (i.hostId != hostId) i,
        ]);
      case AppEventResync():
        ref.invalidateSelf();
      default:
        break;
    }
  }

  /// Show [next], an event's change to the list. It doesn't make up for a
  /// reload that failed or still runs: the state goes on saying so.
  void _show(List<InstanceSummary> next) {
    final before = state;
    state = AsyncData(next);
    if (before.isLoading) {
      state = const AsyncLoading();
    } else if (before case AsyncValue(:final error?, :final stackTrace?)) {
      state = AsyncError(error, stackTrace);
    }
  }
}

/// The hub's order: host name, instance name, then project.
int _byHostNameProject(InstanceSummary a, InstanceSummary b) {
  final byHost = a.hostName.compareTo(b.hostName);
  if (byHost != 0) return byHost;
  final byName = a.name.compareTo(b.name);
  return byName != 0 ? byName : a.inProject.compareTo(b.inProject);
}

final instancesProvider =
    AsyncNotifierProvider.autoDispose<
      InstancesController,
      List<InstanceSummary>
    >(InstancesController.new);

/// The projects of a host, or of every host for null: `default`, then the others
/// by name.
final projectNamesProvider = Provider.autoDispose.family<List<String>, String?>(
  (ref, hostId) {
    final instances = ref.watch(instancesProvider).value ?? const [];
    final others = {
      for (final i in instances)
        if ((hostId == null || i.hostId == hostId) &&
            i.inProject != defaultProject)
          i.inProject,
    };
    return [defaultProject, ...others.toList()..sort()];
  },
);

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

typedef InstanceOrder = ({InstanceSort by, bool descending});

/// How the table is sorted, as long as the app is open.
class InstanceOrderController extends Notifier<InstanceOrder> {
  @override
  InstanceOrder build() => (by: InstanceSort.name, descending: false);

  void set(InstanceSort by, {required bool descending}) =>
      state = (by: by, descending: descending);
}

final instanceOrderProvider =
    NotifierProvider<InstanceOrderController, InstanceOrder>(
      InstanceOrderController.new,
    );
