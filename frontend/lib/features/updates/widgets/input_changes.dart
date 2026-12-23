import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' show FlakeInputStatus;
import '../../cloud_init/widgets/setting_field.dart' show codeStyle;
import '../data/update_view.dart';

/// Flake inputs with their old and new revision, one below the other.
class InputChanges extends StatelessWidget {
  const InputChanges(this.inputs, {super.key});

  final List<FlakeInputStatus> inputs;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 4,
    children: [
      for (final input in inputs)
        Wrap(
          spacing: 8,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            Text(
              input.name,
              style: const TextStyle(fontWeight: FontWeight.w500),
            ),
            InputChange(input),
          ],
        ),
    ],
  );
}

/// The old and the new revision of one.
class InputChange extends StatelessWidget {
  const InputChange(this.input, {super.key});

  final FlakeInputStatus input;

  @override
  Widget build(BuildContext context) => Text(
    input.change,
    // Its font also has the arrow, which the web's normal one lacks.
    style: codeStyle.copyWith(
      color: Theme.of(context).colorScheme.onSurfaceVariant,
    ),
  );
}
