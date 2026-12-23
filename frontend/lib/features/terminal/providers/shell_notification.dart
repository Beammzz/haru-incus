import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'open_shells.dart';

/// `ShellService.kt` and `MainActivity.kt` have the other end.
const _channel = MethodChannel('dev.harumi.haruincus/shells');

/// Shows [text] in a notification that keeps the app running in the background,
/// or takes it away (null). Does nothing off Android.
final showShellNotificationProvider = Provider<void Function(String? text)>(
  (_) => (text) {
    if (kIsWeb || defaultTargetPlatform != TargetPlatform.android) return;
    // Without it a shell still works, as long as the app is in front.
    _channel.invokeMethod<void>('show', text).ignore();
  },
);

/// The notification while a shell is connected. Android freezes an app that is
/// not in front after some seconds and ends its connections, unless it has one.
/// The app keeps this alive.
final shellNotificationProvider = Provider<void>((ref) {
  final show = ref.watch(showShellNotificationProvider);
  final shells = ref.watch(openShellsProvider.notifier);
  void update() => show(shells.summary);
  // It can't be started from the background, and isn't seen before the user has
  // allowed notifications: so once more whenever the app is back in front.
  final app = AppLifecycleListener(
    onResume: () {
      if (shells.summary != null) update();
    },
  );
  // Listened to, not watched: that would wait for a frame, and an app in the
  // background has none.
  ref
    ..listen(openShellsProvider, (_, _) => update())
    ..onDispose(() {
      app.dispose();
      show(null);
    });
});
