import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../tasks/providers/tasks_provider.dart';

/// The ISO jobs seen running, until they end well or are dismissed: what
/// failed stays when the tab or the page is left.
class SeenIsoJobs extends Notifier<Set<String>> {
  final _seen = <String>{};

  @override
  Set<String> build() {
    for (final task
        in ref.watch(tasksProvider).value?.tasks ?? const <Task>[]) {
      if (task.kind != 'iso.download' && task.kind != 'iso.import') continue;
      if (task.state == TaskState.running) _seen.add(task.id);
      if (task.state == TaskState.success) _seen.remove(task.id);
    }
    return {..._seen};
  }

  void dismiss(String id) {
    _seen.remove(id);
    state = {..._seen};
  }
}

final seenIsoJobsProvider = NotifierProvider<SeenIsoJobs, Set<String>>(
  SeenIsoJobs.new,
);

/// An ISO in an instance, as [EjectingIsos] knows it.
typedef IsoIn = ({String hostId, String instance, String pool, String iso});

/// The ISOs that are being taken out right now.
class EjectingIsos extends Notifier<Set<IsoIn>> {
  @override
  Set<IsoIn> build() => const {};

  void started(IsoIn iso) => state = {...state, iso};

  void ended(IsoIn iso) => state = {...state}..remove(iso);
}

final ejectingIsosProvider = NotifierProvider<EjectingIsos, Set<IsoIn>>(
  EjectingIsos.new,
);
