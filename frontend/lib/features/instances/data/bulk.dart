import '../../../api/incus_ui_api.dart';
import 'instance_op.dart';
import 'instance_view.dart';

/// What can be done to several instances at once, in the order of the buttons.
const bulkOps = [
  InstanceOp.start,
  InstanceOp.stop,
  InstanceOp.restart,
  InstanceOp.pause,
  InstanceOp.resume,
  InstanceOp.delete,
];

/// Whether [op], one of [bulkOps], can be done to [instance] as it is now. A
/// version of another one is never started: it may not run beside that one.
bool fits(InstanceOp op, InstanceSummary instance) => switch (op) {
  InstanceOp.start =>
    instance.isStopped &&
        instance.previousOf == null &&
        instance.newFor == null,
  InstanceOp.stop => instance.isRunning || instance.isPaused,
  InstanceOp.restart || InstanceOp.pause => instance.isRunning,
  InstanceOp.resume => instance.isPaused,
  _ => true,
};

/// What to call each of [instances]: its name, and where it is if another one
/// has that name too.
Map<InstanceRef, String> bulkLabels(List<InstanceSummary> instances) {
  String onHost(InstanceSummary i) => '${i.name} on ${i.hostName}';
  int count(bool Function(InstanceSummary) same) =>
      instances.where(same).length;
  return {
    for (final i in instances)
      i.ref: count((o) => o.name == i.name) == 1
          ? i.name
          : count((o) => onHost(o) == onHost(i)) == 1
          ? onHost(i)
          : '${onHost(i)} (${i.inProject})',
  };
}

/// How [op] went: [why] has each instance's label, with what went wrong or null.
String bulkSummary(InstanceOp op, Map<String, String?> why) {
  final done = switch (op) {
    InstanceOp.start => 'Started',
    InstanceOp.stop => 'Stopped',
    InstanceOp.restart => 'Restarted',
    InstanceOp.pause => 'Paused',
    InstanceOp.resume => 'Resumed',
    _ => 'Deleted',
  };
  final failed = [
    for (final MapEntry(:key, :value) in why.entries)
      if (value != null) '$key: $value',
  ];
  return failed.isEmpty
      ? '$done ${why.length}'
      : [
          '$done ${why.length - failed.length} of ${why.length}',
          ...failed,
        ].join('. ');
}
