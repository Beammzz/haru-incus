import '../../../api/incus_ui_api.dart';
import '../../../core/format.dart';
import '../../hosts/data/host_view.dart';
import '../../images/data/image_view.dart' show imagesPath;
import '../../instances/data/instance_view.dart';
import '../../networks/providers/networks_provider.dart' show networksPath;
import '../../profiles/providers/profiles_provider.dart' show profilesPath;
import '../../projects/providers/projects_provider.dart' show projectsPath;
import '../../storage/data/storage_view.dart';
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
          project: project,
          target: target,
          state: state,
          message: message,
          startedAt: startedAt,
          finishedAt: finishedAt,
        );

  bool get isAboutHost =>
      kind.startsWith('host.') || kind == 'session.host_shell';

  /// Whether the host is all that can be named: its job has no target.
  bool get namesHost => isAboutHost || kind == 's3.set';

  /// [target] as it is shown: of an image that is named by its fingerprint,
  /// the start of it.
  String? get shownTarget {
    final about = target;
    final fingerprint =
        (kind == 'image.delete' || kind == 'image.update') &&
        about != null &&
        about.length > 12;
    return fingerprint ? about.substring(0, 12) : about;
  }

  /// "Start", "Update HaruIncus", …
  String get title => switch ((kind, action)) {
    ('instance.action', 'start') => 'Start',
    ('instance.action', 'stop') => 'Stop',
    ('instance.action', 'restart') => 'Restart',
    ('instance.action', 'freeze') => 'Pause',
    ('instance.action', 'unfreeze') => 'Resume',
    ('instance.create', _) => 'Create',
    ('instance.config', _) => 'Change settings',
    ('instance.delete', _) => 'Delete',
    ('instance.update', _) => 'Update image',
    ('instance.rollback', _) => 'Roll back',
    ('instance.rebuild', _) => 'Rebuild',
    ('instance.move', final to?) => 'Move to $to',
    ('instance.rename', _) => 'Rename',
    ('instance.copy', _) => 'Copy',
    ('instance.migrate', _) => 'Migrate to host',
    ('instance.pool', final pool?) => 'Move to pool $pool',
    ('instance.import', _) => 'Import',
    ('snapshot.create', _) => 'Create snapshot',
    ('snapshot.update', _) => 'Edit snapshot',
    ('snapshot.rename', _) => 'Rename snapshot',
    ('snapshot.restore', _) => 'Restore snapshot',
    ('snapshot.delete', _) => 'Delete snapshot',
    ('volume.create', _) => 'Create volume',
    ('volume.rename', _) => 'Rename volume',
    ('volume.resize', _) => 'Change volume size',
    ('volume.delete', _) => 'Delete volume',
    ('volume.attach', _) => 'Attach volume',
    ('volume.detach', _) => 'Detach volume',
    ('iso.download', _) => 'Download ISO',
    ('iso.import', _) => 'Upload ISO',
    ('bucket.create', _) => 'Create bucket',
    ('bucket.resize', _) => 'Change bucket limit',
    ('bucket.delete', _) => 'Delete bucket',
    ('s3.set', _) => 'Change S3 access',
    ('network.create', _) => 'Create network',
    ('network.update', _) => 'Edit network',
    ('network.delete', _) => 'Delete network',
    ('profile.create', _) => 'Create profile',
    ('profile.update', _) => 'Edit profile',
    ('profile.rename', _) => 'Rename profile',
    ('profile.delete', _) => 'Delete profile',
    ('image.update', _) => 'Edit image',
    ('image.delete', _) => 'Delete image',
    ('image.publish', _) => 'Publish image',
    ('image.upload', _) => 'Upload image',
    ('project.create', _) => 'Create project',
    ('project.update', _) => 'Edit project',
    ('project.limits', _) => 'Set limits',
    ('instance.limits', _) => 'Set limits',
    ('project.delete', _) => 'Delete project',
    ('host.reboot', _) => 'Reboot',
    ('host.shutdown', _) => 'Shut down',
    ('host.rollback', _) => 'Roll back',
    ('host.cleanup', _) => 'Clean up',
    ('host.update', final scope?) =>
      UpdateScope.values
              .where((s) => s.toJson() == scope)
              .firstOrNull
              ?.action ??
          'Update',
    ('host.update', _) => 'Update',
    ('session.shell', _) => 'Shell',
    ('session.host_shell', _) => 'Host shell',
    ('session.console', _) => 'Console',
    ('session.screen', _) => 'Screen (VNC)',
    ('session.rdp_short', _) => 'Short RDP',
    ('session.rdp_long', _) => 'Long RDP',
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
      return hostPath(
        hostId,
        tab: kind == 'session.host_shell'
            ? 'shell'
            : kind == 'host.reboot' || kind == 'host.shutdown'
            ? null
            : 'updates',
      );
    }
    // What isn't about an instance leads to its list, whatever its name.
    final list = switch (kind.split('.').first) {
      // Attaching and detaching name the instance.
      'volume' when kind != 'volume.attach' && kind != 'volume.detach' =>
        storagePath(host: hostId),
      'iso' => storagePath(tab: StorageTab.isos, host: hostId),
      'bucket' || 's3' => storagePath(tab: StorageTab.buckets, host: hostId),
      'network' => networksPath(host: hostId),
      'profile' => profilesPath(host: hostId),
      'image' => imagesPath(host: hostId),
      'project' => projectsPath(host: hostId),
      _ => null,
    };
    if (list != null) return hosts.any((h) => h.id == hostId) ? list : null;
    final about = target;
    if (about == null) return null;
    InstanceRef within(String project) =>
        (hostId: hostId, project: project, name: about);
    final was = within(project ?? defaultProject);
    // Once it has moved, it is where it went.
    final candidates = [
      if ((kind, action) case ('instance.move', final to?)
          when state == TaskState.success)
        within(to),
      was,
    ];
    final there = candidates.where((ref) => instances.any((i) => i.ref == ref));
    if (there.isEmpty) return null;
    final ref = there.first;
    return switch (kind) {
      'session.shell' => instancePath(ref, tab: 'terminal'),
      'session.console' => instancePath(ref, tab: 'terminal', view: 'console'),
      'session.screen' => instancePath(ref, tab: 'terminal', view: 'screen'),
      _ => instancePath(ref),
    };
  }
}

/// `2.1 of 5.8 GiB`, or `2.1 GiB` while the whole isn't known. Null without
/// numbers.
String? formatProgress(Progress? progress) {
  if (progress == null) return null;
  final done = formatBytes(progress.done);
  final total = progress.total;
  if (total == null) return done;
  final all = formatBytes(total);
  // The unit once, if both have the same.
  final unit = all.substring(all.indexOf(' '));
  return done.endsWith(unit)
      ? '${done.substring(0, done.length - unit.length)} of $all'
      : '$done of $all';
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
