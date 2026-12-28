import 'package:material_ui/material_ui.dart';

import '../../../core/confirm.dart';
import '../data/editor_target.dart';

/// What a write to a profile does to the [instances] that have it.
String reachText(List<String> instances) =>
    'This changes every instance that uses the profile, at once:\n\n'
    '${instances.join('\n')}';

/// Whether to write to [target]: null if not. If that changes instances
/// besides, they are listed and it is asked; else it is just done. What is
/// returned goes with the write. Throws if they can't be read.
Future<Affected?> mayWrite(BuildContext context, EditorTarget target) async {
  final affected = await target.affected();
  // The form or page was left while they were read: nothing is to be sent.
  if (!context.mounted || ModalRoute.of(context)?.isCurrent == false) {
    return null;
  }
  final instances = affected.instances;
  if (instances.isEmpty) return affected;
  final count = instances.length == 1
      ? '1 instance'
      : '${instances.length} instances';
  final sure = await confirm(
    context,
    title: 'Save for $count?',
    text: reachText(instances),
    action: 'Save',
  );
  return sure ? affected : null;
}
