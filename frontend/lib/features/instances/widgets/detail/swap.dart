import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart' show InstanceSummary;
import '../../../../core/confirm.dart';
import '../../data/instance_op.dart';
import '../../data/instance_view.dart';
import '../../data/version_question.dart';
import '../../providers/instance_actions.dart';
import '../../providers/instances_provider.dart';
import '../instance_action_buttons.dart' show runOp;

/// What the cards for going to another version of an instance need to know.
typedef SwapState = ({
  /// Whether the version before it is kept.
  bool kept,

  /// The swap that runs on it, started here.
  InstanceOp? swap,
  bool busy,

  /// Why nothing can be started.
  String? blocked,
});

/// The state of [instance], or of the one it is a version of. [online] says
/// whether its host is, [current] whether its details could be read just now.
SwapState watchSwap(
  WidgetRef ref,
  InstanceSummary instance, {
  required bool online,
  required bool current,
}) {
  final own = instance.ref;
  // The instance this is a version of, or is. A restore runs on it.
  final main = (
    hostId: own.hostId,
    project: own.project,
    name: instance.previousOf ?? instance.newFor ?? own.name,
  );
  final (:loaded, :kept, :stale) = ref.watch(
    instancesProvider.select((list) {
      final all = list.value;
      return (
        // Not while events may have been missed: a kept version could be
        // missing from it.
        loaded: all != null && !list.isLoading && !list.hasError,
        kept: all?.any((i) => i.isKeptFor(own)) ?? false,
        stale: all?.any((i) => i.ref == own && i.stale) ?? false,
      );
    }),
  );
  final (:swap, :busy) = ref.watch(
    instanceActionsProvider.select((ops) {
      final op = ops[main.key];
      return (
        swap: (op?.isSwap ?? false) ? op : null,
        busy: op != null || ops.containsKey(own.key),
      );
    }),
  );
  final blocked = !online
      ? 'The host is not online.'
      : !current || stale
      ? 'Wait until the data is up to date.'
      // Without it, what gets deleted is unknown.
      : !loaded
      ? "The instance list isn't loaded."
      : null;
  return (kept: kept, swap: swap, busy: busy, blocked: blocked);
}

String swapText(InstanceOp swap) => switch (swap) {
  InstanceOp.update => 'Updating…',
  InstanceOp.rebuild => 'Rebuilding…',
  _ => 'Rolling back…',
};

/// Ask [question], then run [op]: update or rollback.
Future<void> askToSwap(
  BuildContext context,
  WidgetRef ref,
  InstanceOp op,
  Question question,
) async {
  final (:target, :title, :text, :action) = question;
  final sure = await confirm(context, title: title, text: text, action: action);
  if (!sure || !context.mounted) return;
  final ops = ref.read(instanceActionsProvider.notifier);
  await runOp(
    context,
    op,
    target.name,
    () => op == InstanceOp.update ? ops.update(target) : ops.rollback(target),
  );
}
