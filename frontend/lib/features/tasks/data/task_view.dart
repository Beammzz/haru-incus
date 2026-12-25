import '../../../api/incus_ui_api.dart';
import '../../../core/format.dart';
import '../../hosts/data/host_view.dart';
import '../../instances/data/instance_view.dart';
import '../../updates/data/update_view.dart';

extension TaskView on Task {
  /// This with [name] for its host if it has none: events don't say it, and the
  /// host may be gone when it is shown.
  Task _named(String? name) => hostName.isNotEmpty || name == null
      ? this
      : Task(
          id: id,
          kind: kind,
          action: action,
          hostId: hostId,
          hostName: name,
          target: target,
          state: state,
          message: message,
          startedAt: startedAt,
          finishedAt: finishedAt,
        );

  bool get isAboutHost => kind.startsWith('host.');

  /// "Start", "Update incus-ui", …
  String get title => switch ((kind, action)) {
    ('instance.action', 'start') => 'Start',
    ('instance.action', 'stop') => 'Stop',
    ('instance.action', 'restart') => 'Restart',
    ('instance.create', _) => 'Create',
    ('instance.delete', _) => 'Delete',
    ('instance.update', _) => 'Update image',
    ('instance.rollback', _) => 'Roll back',
    ('snapshot.create', _) => 'Create snapshot',
    ('snapshot.restore', _) => 'Restore snapshot',
    ('snapshot.delete', _) => 'Delete snapshot',
    ('host.reboot', _) => 'Reboot',
    ('host.rollback', _) => 'Roll back',
    ('host.update', final scope?) =>
      UpdateScope.values
              .where((s) => s.toJson() == scope)
              .firstOrNull
              ?.action ??
          'Update',
    ('host.update', _) => 'Update',
    _ => kind, // a newer hub's
  };

  String get stateText => switch (state) {
    TaskState.running => 'Running',
    TaskState.success => 'Done',
    TaskState.failure => 'Failed',
    TaskState.interrupted => 'Unknown',
  };

  /// `09:41:07`, with the day before it unless that is today.
  String when({DateTime? now}) {
    final t = DateTime.fromMillisecondsSinceEpoch(startedAt * 1000);
    final today = now ?? DateTime.now();
    if (t.year == today.year && t.month == today.month && t.day == today.day) {
      return formatTime(startedAt);
    }
    return formatDate(startedAt);
  }

  /// The page to open for it, or null if what it was about is gone.
  String? path(List<HostSummary> hosts, List<InstanceSummary> instances) {
    if (isAboutHost) {
      if (!hosts.any((h) => h.id == hostId)) return null;
      return hostPath(hostId, tab: kind == 'host.reboot' ? null : 'updates');
    }
    final about = target;
    if (about == null) return null;
    final ref = (hostId: hostId, name: about);
    return instances.any((i) => i.ref == ref) ? instancePath(ref) : null;
  }
}

/// How sure we are of a state: a higher one is never replaced by a lower one,
/// as a list read a little earlier may arrive after the event.
int _rank(TaskState state) => switch (state) {
  TaskState.running => 0,
  TaskState.interrupted => 1,
  TaskState.success || TaskState.failure => 2,
};

/// [old] and [next] together, newest first, each task once.
List<Task> mergeTasks(Iterable<Task> old, Iterable<Task> next) {
  final byId = {for (final task in old) task.id: task};
  for (final task in next) {
    final known = byId[task.id];
    if (known == null || _rank(task.state) >= _rank(known.state)) {
      byId[task.id] = task._named(known?.hostName);
    }
  }
  return byId.values.toList()..sort((a, b) {
    final byTime = b.startedAt.compareTo(a.startedAt);
    return byTime != 0 ? byTime : b.id.compareTo(a.id);
  });
}
