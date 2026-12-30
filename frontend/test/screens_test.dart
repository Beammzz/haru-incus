import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/device_store.dart';
import 'package:incusui/router.dart';
import 'package:material_ui/material_ui.dart'
    show Dialog, MaterialApp, Navigator, NavigatorState;

import 'support/harness.dart';
import 'support/fake_events.dart';
import 'support/sample_hub.dart';

/// The Config tab of an instance.
const _config = '/hosts/h-a/instances/web?tab=config';

/// A profile that nothing uses, and one that instances do.
const _spare = '/hosts/h-a/profiles/spare';
const _media = '/hosts/h-a/profiles/media-server-with-a-rather-long-name';

/// An image with two names, and publishing an instance.
final _image = 'more-image:h-a/default/${'1' * 64}';
const _web = '/hosts/h-a/instances/web';

/// The dialogs of Storage, Networks, Profiles, Projects, Images and an editor,
/// and the VM from an ISO: the page, and the taps that open them.
final _dialogs = <(String, List<String>)>[
  ('/images', ['upload-image']),
  ('/images', ['upload-image', 'Two files']),
  ('/images', [_image, 'edit-image']),
  ('/images', [_image, 'download-image']),
  ('/images', [_image, 'delete-image']),
  (_web, ['more:h-a/web', 'publish:h-a/web']),
  (_web, ['more:h-a/web', 'copy:h-a/web']),
  (_web, ['more:h-a/web', 'export:h-a/web']),
  ('/instances', ['import']),
  ('/storage', ['create-volume']),
  ('/storage', ['more-volume:h-a/default/data', 'resize-volume']),
  ('/storage', ['more-volume:h-a/default/windows-data', 'attach-volume']),
  ('/storage', ['more-volume:h-a/default/windows-data', 'rename-volume']),
  ('/storage', ['more-volume:h-a/default/windows-data', 'delete-volume']),
  ('/storage?tab=isos', ['add-iso']),
  ('/storage?tab=isos', ['add-iso', 'Upload']),
  (
    '/storage?tab=isos',
    ['more-volume:h-a/default/debian-13.iso', 'eject-volume:desktop'],
  ),
  ('/storage?tab=buckets', ['create-bucket']),
  ('/storage?tab=buckets', ['more-bucket:h-a/default/photos', 'keys-bucket']),
  ('/storage?tab=buckets', ['more-bucket:h-a/default/photos', 'resize-bucket']),
  ('/storage?tab=buckets', ['more-bucket:h-a/default/photos', 'delete-bucket']),
  ('/storage?tab=buckets', ['s3-change:h-a']),
  ('/storage?tab=buckets', ['s3-off:h-a']),
  ('/storage?tab=buckets', ['s3-off:h-c']),
  ('/projects', ['create-project']),
  ('/projects', ['more-project:h-a/media', 'project-limits']),
  ('/networks', ['create-network']),
  ('/networks', ['more-network:h-a/incusbr0', 'edit-network']),
  ('/networks', ['more-network:h-a/lab', 'delete-network']),
  ('/profiles', ['create-profile']),
  (_spare, ['profile-actions', 'copy-profile']),
  (_spare, ['profile-actions', 'rename-profile']),
  (_spare, ['profile-actions', 'delete-profile']),
  (_media, ['section-resources', 'edit-resources']),
  (_media, ['section-devices', 'add-device', 'add-nic']),
  // With the instances that it changes.
  (_media, ['section-devices', 'remove:eth0']),
  (_config, ['section-general', 'edit-general']),
  (_config, ['section-boot', 'edit-boot']),
  (_config, ['section-security', 'edit-security']),
  (_config, ['section-environment', 'edit-environment']),
  (_config, ['section-cloud-init', 'edit-cloud-init']),
  (_config, ['section-resources', 'edit-root']),
  (_config, ['section-devices', 'add-device', 'add-volume']),
  (_config, ['section-devices', 'add-device', 'add-folder']),
  (_config, ['section-devices', 'add-device', 'add-nic']),
  (_config, ['section-devices', 'add-device', 'add-port']),
  (_config, ['section-devices', 'add-device', 'add-gpu']),
  (_config, ['section-devices', 'edit:gpu0']),
  (_config, ['section-devices', 'override:eth0']),
  (_config, ['section-devices', 'drop:eth0']),
];

Future<void> _settle(WidgetTester tester) async {
  for (var i = 0; i < 5; i++) {
    await tester.pump(const Duration(milliseconds: 200));
  }
}

/// Tap what has the key [what], or else the text.
Future<void> _tap(WidgetTester tester, String what) async {
  final byKey = find.byKey(ValueKey(what));
  final text = find.text(what);
  // Further down on a phone, and not built yet.
  if (byKey.evaluate().isEmpty && text.evaluate().isEmpty) {
    await tester.scrollUntilVisible(
      byKey,
      200,
      // The page's, not the sidebar's.
      scrollable: find
          .descendant(
            of: find.byType(CustomScrollView),
            matching: find.byType(Scrollable),
          )
          .first,
    );
  }
  if (byKey.evaluate().isEmpty) {
    expect(text, findsWidgets, reason: what);
  }
  final finder = byKey.evaluate().isEmpty ? text.last : byKey;
  await tester.ensureVisible(finder);
  await _settle(tester);
  await tester.tap(finder);
  await _settle(tester);
}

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

  for (final width in [400.0, 840.0, 1600.0]) {
    for (final brightness in Brightness.values) {
      testWidgets(
        'dialogs_fit ($width px, ${brightness.name})',
        (tester) async {
          tester.platformDispatcher.platformBrightnessTestValue = brightness;
          addTearDown(
            tester.platformDispatcher.clearPlatformBrightnessTestValue,
          );
          await pumpApp(
            tester,
            hub: sampleHub(),
            events: FakeEvents(),
            size: Size(width, 800),
          );
          final router = ProviderScope.containerOf(
            tester.element(find.byType(MaterialApp)),
          ).read(routerProvider);
          for (final (path, taps) in _dialogs) {
            final reason = '$path ${taps.join(' ')}';
            router.go(path);
            await _settle(tester);
            for (final what in taps) {
              await _tap(tester, what);
            }
            expect(tester.takeException(), isNull, reason: reason);
            expect(find.byType(Dialog), findsOne, reason: reason);
            expect(
              find.textContaining("Couldn't"),
              findsNothing,
              reason: reason,
            );
            tester.state<NavigatorState>(find.byType(Navigator).first).pop();
            await _settle(tester);
            expect(find.byType(Dialog), findsNothing, reason: reason);
          }
          // Walk through the Create wizard steps, including VM from an ISO and
          // ExtraDeviceDialog.
          router.go('/create');
          await _settle(tester);
          for (final what in [
            'mode-vm',
            'step-source',
            'ISO',
            'windows',
            'step-resources',
            'step-network',
            'step-storage',
            'step-advanced',
            'step-review',
          ]) {
            await _tap(tester, what);
          }
          expect(tester.takeException(), isNull, reason: 'create from an ISO');
          await _tap(tester, 'step-storage');
          await _tap(tester, 'extra-device-add');
          await _tap(tester, 'add-extra-gpu');
          expect(tester.takeException(), isNull, reason: 'extra device dialog');
          expect(find.byType(Dialog), findsOne);
          tester.state<NavigatorState>(find.byType(Navigator).first).pop();
          await _settle(tester);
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
