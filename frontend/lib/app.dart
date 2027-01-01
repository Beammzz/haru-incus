import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import 'core/app_messenger.dart';
import 'core/app_name.dart';
import 'core/theme.dart';
import 'features/terminal/providers/open_shells.dart';
import 'features/terminal/providers/shell_notification.dart';
import 'features/shell_layout/widgets/shell_layout.dart' show isWide;
import 'router.dart';

class IncusUiApp extends ConsumerWidget {
  const IncusUiApp({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    ref
      ..watch(unloadQuestionProvider)
      ..watch(shellNotificationProvider);
    return MaterialApp.router(
      title: appName,
      debugShowCheckedModeBanner: false,
      theme: buildTheme(Brightness.light),
      darkTheme: buildTheme(Brightness.dark),
      themeMode: ThemeMode.system,
      routerConfig: ref.watch(routerProvider),
      // Smaller controls on a wide screen with a mouse, sheets on a phone.
      builder: (context, child) => Theme(
        data: buildTheme(
          Theme.of(context).brightness,
          dense: isDense(context),
          sheets: !isWide(context),
        ),
        child: AppMessenger(child: child!),
      ),
    );
  }
}
