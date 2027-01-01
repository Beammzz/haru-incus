import 'package:material_ui/material_ui.dart';

import 'tokens.dart';

/// What the app calls itself. Its programs, services and packages are still
/// named `incus-ui`.
const appName = 'HaruIncus';

/// The app's icon beside its name.
class AppName extends StatelessWidget {
  const AppName({required this.size, this.style, super.key});

  /// Of the icon.
  final double size;
  final TextStyle? style;

  @override
  Widget build(BuildContext context) => Row(
    mainAxisSize: MainAxisSize.min,
    spacing: Space.sm,
    children: [
      Image.asset(
        'assets/logo.png',
        width: size,
        height: size,
        filterQuality: FilterQuality.medium,
        excludeFromSemantics: true,
      ),
      Flexible(
        child: Text(
          appName,
          style: style,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
        ),
      ),
    ],
  );
}
