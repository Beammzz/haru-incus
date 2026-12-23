import 'package:material_ui/material_ui.dart';

/// A page's title with its actions on the right, and before it the way [back].
class PageHeader extends StatelessWidget {
  const PageHeader({
    super.key,
    required this.title,
    this.back,
    this.actions = const [],
  });

  final String title;
  final Widget? back;
  final List<Widget> actions;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(24, 20, 24, 16),
      child: Row(
        children: [
          if (back case final back?) ...[back, const SizedBox(width: 4)],
          Expanded(
            child: Text(
              title,
              style: Theme.of(context).textTheme.headlineSmall,
            ),
          ),
          ...actions,
        ],
      ),
    );
  }
}
