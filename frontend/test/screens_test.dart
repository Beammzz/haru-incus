import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/device_store.dart';
import 'package:incusui/router.dart';
import 'package:material_ui/material_ui.dart' show MaterialApp;

import 'support/harness.dart';
import 'support/sample_hub.dart';

/// Every page fits, at each width where the layout changes: on a phone, with
/// the narrowest sidebar, below and from all columns, and on a big screen. With
/// a mouse (Linux) and with a finger (Android).
void main() {
  for (final width in [400.0, 840.0, 949.0, 950.0, 1600.0]) {
    for (final brightness in Brightness.values) {
      testWidgets(
        'pages_fit ($width px, ${brightness.name})',
        (tester) async {
          tester.platformDispatcher.platformBrightnessTestValue = brightness;
          addTearDown(
            tester.platformDispatcher.clearPlatformBrightnessTestValue,
          );
          await pumpApp(
            tester,
            hub: sampleHub(),
            size: Size(width, 800),
            // Every list of the frame open, and one instance pinned.
            choices: MemoryDeviceStore({
              'pins:$webOrigin': '[{"host":"h-a","name":"web"}]',
              'open:tasks': 'yes',
            }),
          );
          final router = ProviderScope.containerOf(
            tester.element(find.byType(MaterialApp)),
          ).read(routerProvider);
          for (final MapEntry(key: name, value: path) in samplePages.entries) {
            router.go(path);
            // Not until all is still: a spinner or a running log never is.
            for (var i = 0; i < 5; i++) {
              await tester.pump(const Duration(milliseconds: 200));
            }
            expect(tester.takeException(), isNull, reason: name);
            expect(
              router.routerDelegate.currentConfiguration.uri.toString(),
              path,
              reason: name,
            );
            expect(find.textContaining("Couldn't"), findsNothing, reason: name);
          }
          await tester.pumpWidget(const SizedBox());
          await tester.pump(const Duration(seconds: 10));
        },
        variant: const TargetPlatformVariant({
          TargetPlatform.linux,
          TargetPlatform.android,
        }),
      );
    }
  }
}
