import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../core/api.dart';
import '../../../../core/theme.dart';
import '../../../../core/tokens.dart';
import '../../../editor/data/editor_target.dart';
import '../../../editor/widgets/editor_sections.dart';
import '../../data/instance_view.dart';

/// What the instance is set to, and the ways to change it.
class ConfigTab extends ConsumerWidget {
  const ConfigTab({super.key, required this.instance});

  final InstanceRef instance;

  @override
  Widget build(BuildContext context, WidgetRef ref) => ListView(
    padding: EdgeInsets.all(pageEdge(context)),
    children: [
      Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: Widths.pageWide),
          child: EditorSections(
            target: InstanceTarget(ref.watch(apiProvider).instances, instance),
          ),
        ),
      ),
    ],
  );
}
