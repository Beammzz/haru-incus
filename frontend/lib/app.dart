import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import 'core/theme.dart';
import 'features/terminal/providers/open_shells.dart';
import 'features/terminal/providers/shell_notification.dart';
import 'router.dart';

class IncusUiApp extends ConsumerWidget {
  const IncusUiApp({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    ref
      ..watch(unloadQuestionProvider)
      ..watch(shellNotificationProvider);
    return MaterialApp.router(
      title: 'incus-ui',
      debugShowCheckedModeBanner: false,
      theme: buildTheme(Brightness.light),
      darkTheme: buildTheme(Brightness.dark),
      themeMode: ThemeMode.system,
      routerConfig: ref.watch(routerProvider),
    );
  }
}
