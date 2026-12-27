import 'package:material_ui/material_ui.dart';

import '../../../core/confirm.dart';
import '../data/editor_target.dart';

/// What a write to a profile does to the [instances] that have it.
String reachText(List<String> instances) =>
    'This changes every instance that uses the profile, at once:\n\n'
    '${instances.join('\n')}';

/// Whether to write to [target]. If that changes instances besides, they are
/// listed and it is asked; else it is just done. Throws if they can't be read.
Future<bool> mayWrite(BuildContext context, EditorTarget target) async {
  final instances = await target.affected();
  if (instances.isEmpty) return true;
  // The form or page was left while they were read: nothing is to be sent.
  if (!context.mounted || ModalRoute.of(context)?.isCurrent == false) {
    return false;
  }
  final count = instances.length == 1
      ? '1 instance'
      : '${instances.length} instances';
  return confirm(
    context,
    title: 'Save for $count?',
    text: reachText(instances),
    action: 'Save',
  );
}
