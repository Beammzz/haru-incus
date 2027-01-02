import '../../../api/incus_ui_api.dart';
import 'instance_view.dart';

/// What to ask before an operation on [target].
typedef Question = ({
  InstanceRef target,
  String title,
  String text,
  String action,
});

Question rollBackQuestion(InstanceRef target) => (
  target: target,
  title: 'Roll ${target.name} back?',
  text: 'The version running now is kept as ${target.name}-old.',
  action: 'Roll back',
);

/// Roll [target] back while it is marked as unfinished, by its last [swap].
Question finishQuestion(InstanceRef target, String swap) => (
  target: target,
  title: 'Finish or undo the $swap of ${target.name}?',
  text:
      'If the version before it is still there, it comes back and the new one '
      'is deleted.',
  action: 'Roll back',
);

/// What "Restore as x" asks about [kept], a kept version of x. It depends on
/// what the hub's rollback does with what is at x (`oci/rollback.rs`).
Question restoreQuestion(List<InstanceSummary> list, InstanceSummary kept) {
  final x = kept.previousOf!;
  InstanceRef named(String name) =>
      (hostId: kept.hostId, project: kept.inProject, name: name);
  InstanceSummary? at(String name) =>
      list.where((i) => i.ref == named(name)).firstOrNull;
  final target = named(x);
  Question ask(String text, {String? title}) => (
    target: target,
    title: title ?? 'Restore $x?',
    text: text,
    action: 'Restore',
  );

  if (kept.name == x) {
    return ask(
      'An update or rollback of it was cut short. This version stays $x, and '
      'an unfinished new version is deleted.',
    );
  }
  final there = at(x);
  if (there == null) {
    // A rollback cut short between its renames: `x-old` comes first.
    final oldFirst = kept.name == '$x-new' && at('$x-old')?.previousOf == x;
    return ask(
      oldFirst
          ? 'It is missing. $x-old becomes $x again, and this version is kept '
                'as $x-old.'
          : 'It is missing. This version becomes $x again, and an unfinished '
                'new version is deleted.',
    );
  }
  if (there.newFor == x) {
    return ask(
      'This version becomes $x again. The unfinished new version that is $x '
      'now is deleted, with its files outside a volume.',
    );
  }
  if (there.previousOf == x) {
    return ask(
      title: 'Finish the rollback of $x?',
      'It was cut short. The version that is $x now stays, and this one is '
      'kept as $x-old.',
    );
  }
  return rollBackQuestion(target);
}
