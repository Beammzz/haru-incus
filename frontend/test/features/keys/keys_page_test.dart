import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/format.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _keysPath = '/api/v1/keys';

Map<String, Object?> _apiKey(
  int id,
  String name, {
  bool enabled = true,
  bool allHosts = false,
  List<String> hostIds = const ['h-a'],
  Map<String, Object?> permissions = const {},
  int? hostShellUntil,
  int? createdAt,
  int? expiresAt,
  int? lastUsed,
  String? lastIp,
}) {
  final now = DateTime.now().millisecondsSinceEpoch ~/ 1000;
  return {
    'id': id,
    'name': name,
    'enabled': enabled,
    'all_hosts': allHosts,
    'host_ids': hostIds,
    'permissions': {
      'hosts': 'none',
      'instances': 'none',
      'settings': 'none',
      'logs': 'none',
      'system_logs': 'none',
      'snippets': 'none',
      'updates': 'none',
      'delete': false,
      'shell': false,
      ...permissions,
    },
    'host_shell_until': hostShellUntil,
    'created_at': createdAt ?? now - 3600,
    'expires_at': expiresAt ?? now + 30 * 86400,
    'last_used': lastUsed,
    'last_ip': lastIp,
  };
}

Future<void> _openSettings(WidgetTester tester) async {
  await tester.tap(
    find.descendant(
      of: find.byType(NavigationRail),
      matching: find.text('Settings'),
    ),
  );
  await tester.pumpAndSettle();
}

Future<void> _openKeys(WidgetTester tester) async {
  await _openSettings(tester);
  await tester.tap(find.text('API keys'));
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('settings has API keys and navigates to /settings/keys', (
    tester,
  ) async {
    final hub = signedInHub()
      ..reply('GET', _keysPath, const FakeReply(200, []));
    await pumpApp(tester, hub: hub);

    await _openSettings(tester);
    expect(find.text('API keys'), findsOneWidget);

    await tester.tap(find.text('API keys'));
    await tester.pumpAndSettle();

    expect(find.text('New key'), findsOneWidget);
    expect(hub.sent('GET', _keysPath), isNotEmpty);
  });

  testWidgets('list shows name, hosts, end date, last use, Off and Expired', (
    tester,
  ) async {
    final now = DateTime.now().millisecondsSinceEpoch ~/ 1000;
    final activeEnds = now + 20 * 86400;
    final offEnds = now + 10 * 86400;
    final expiredEnds = now - 86400;

    final hub = signedInHub()
      ..reply(
        'GET',
        _keysPath,
        FakeReply(200, [
          _apiKey(
            1,
            'claude-cloud',
            hostIds: ['h-a', 'h-b'],
            expiresAt: activeEnds,
            lastUsed: fiveMinutesAgo(),
            lastIp: '203.0.113.9',
          ),
          _apiKey(
            2,
            'backup-script',
            enabled: false,
            allHosts: true,
            hostIds: const [],
            expiresAt: offEnds,
          ),
          _apiKey(3, 'old-ci', hostIds: ['h-a'], expiresAt: expiredEnds),
        ]),
      );

    await pumpApp(tester, hub: hub);
    await _openKeys(tester);

    expect(find.text('claude-cloud'), findsOneWidget);
    expect(find.textContaining('alpha, beta'), findsOneWidget);
    expect(find.textContaining(formatDay(activeEnds)), findsOneWidget);
    expect(find.textContaining('5 min ago'), findsOneWidget);
    expect(find.textContaining('203.0.113.9'), findsOneWidget);

    expect(find.text('backup-script'), findsOneWidget);
    expect(find.textContaining('All hosts'), findsOneWidget);
    expect(find.text('Off'), findsOneWidget);

    expect(find.text('old-ci'), findsOneWidget);
    expect(find.text('Expired'), findsOneWidget);
  });

  testWidgets(
    'new key starts with everything None, no host and 30 days, and requires name and host',
    (tester) async {
      final hub = signedInHub()
        ..reply('GET', _keysPath, const FakeReply(200, []));
      await pumpApp(tester, hub: hub);
      await _openKeys(tester);

      await tester.tap(find.text('New key'));
      await tester.pumpAndSettle();

      // Default 30 days selected.
      final daysButton = tester.widget<SegmentedButton<int>>(
        find.byKey(const ValueKey('key-days')),
      );
      expect(daysButton.selected, {30});

      // All permission areas start at none/off.
      for (final areaId in [
        'hosts',
        'instances',
        'settings',
        'logs',
        'systemLogs',
        'snippets',
        'updates',
        'delete',
        'shell',
        'hostShell',
      ]) {
        final seg = tester.widget<SegmentedButton<Object?>>(
          find.byKey(ValueKey('area-$areaId')),
        );
        expect(seg.selected.single.toString(), endsWith('.none'));
      }

      // Create button is disabled without a name and a host.
      FilledButton createButton() => tester.widget<FilledButton>(
        find.byKey(const ValueKey('create-key-submit')),
      );
      expect(createButton().onPressed, isNull);

      // Name alone is not enough.
      await tester.enterText(
        find.byKey(const ValueKey('new-key-name')),
        'agent-1',
      );
      await tester.pump();
      expect(createButton().onPressed, isNull);

      // Selecting a host enables Create.
      await tester.tap(find.byKey(const ValueKey('host-h-a')));
      await tester.pump();
      expect(createButton().onPressed, isNotNull);

      // Clearing the name disables Create again.
      await tester.enterText(find.byKey(const ValueKey('new-key-name')), '   ');
      await tester.pump();
      expect(createButton().onPressed, isNull);
    },
  );

  testWidgets(
    'notes of the spec are shown at container settings, both logs and snippets',
    (tester) async {
      final hub = signedInHub()
        ..reply('GET', _keysPath, const FakeReply(200, []));
      await pumpApp(tester, hub: hub);
      await _openKeys(tester);

      await tester.tap(find.text('New key'));
      await tester.pumpAndSettle();

      // Notes for settings, logs, system_logs, and snippets.
      expect(find.text('Container settings'), findsOneWidget);
      expect(
        find.textContaining('passwords'),
        findsNWidgets(3), // settings, container logs, system logs
      );
      expect(
        find.textContaining('next container made from it'),
        findsOneWidget,
      );

      // Turning on a risky (!) area opens its warning; Cancel leaves it off.
      final shellSeg = find.byKey(const ValueKey('area-shell'));
      await tester.ensureVisible(shellSeg);
      await tester.tap(
        find.descendant(of: shellSeg, matching: find.text('On')),
      );
      await tester.pumpAndSettle();
      expect(
        find.text('Can read and change everything in the containers.'),
        findsOneWidget,
      );
      await tester.tap(find.text('Cancel').last);
      await tester.pumpAndSettle();
      expect(
        tester
            .widget<SegmentedButton<Object?>>(shellSeg)
            .selected
            .single
            .toString(),
        endsWith('.none'),
      );
    },
  );

  testWidgets(
    'creating a key asks for a code, shows token, and only Done closes it',
    (tester) async {
      String? copied;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copied =
                (call.arguments as Map<Object?, Object?>)['text'] as String?;
          }
          return null;
        },
      );
      addTearDown(
        () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
          SystemChannels.platform,
          null,
        ),
      );

      final created = _apiKey(
        1,
        'ci-bot',
        hostIds: ['h-a'],
        permissions: {'instances': 'read'},
      );
      var fresh = false;
      final stored = <Map<String, Object?>>[];
      final hub = signedInHub()
        ..on('GET', _keysPath, (_) => FakeReply(200, stored))
        ..on('POST', '/api/v1/auth/reauth', (_) {
          fresh = true;
          return const FakeReply(204);
        })
        ..on('POST', _keysPath, (req) {
          if (!fresh) {
            return FakeReply.error(
              403,
              'reauth_required',
              'enter a fresh code',
            );
          }
          stored.add(created);
          return FakeReply(201, {
            'key': created,
            'token': 'iui_test_secret_token_1234567890',
          });
        });

      await pumpApp(tester, hub: hub);
      await _openKeys(tester);

      await tester.tap(find.text('New key'));
      await tester.pumpAndSettle();

      await tester.enterText(
        find.byKey(const ValueKey('new-key-name')),
        'ci-bot',
      );
      await tester.tap(find.byKey(const ValueKey('host-h-a')));
      await tester.pump();
      await tester.tap(
        find.descendant(
          of: find.byKey(const ValueKey('area-instances')),
          matching: find.text('Read'),
        ),
      );
      await tester.pump();

      await tester.tap(find.byKey(const ValueKey('create-key-submit')));
      await tester.pumpAndSettle();

      // Hub asked for a fresh code.
      expect(find.text('Enter a new code'), findsOneWidget);
      await tester.enterText(find.byKey(const ValueKey('code')), '123456');
      await tester.tap(find.byKey(const ValueKey('confirm-code')));
      await tester.pumpAndSettle();

      // Token dialog is shown.
      expect(find.text('iui_test_secret_token_1234567890'), findsOneWidget);

      await tester.tap(find.byTooltip('Copy'));
      await tester.pumpAndSettle();
      expect(copied, 'iui_test_secret_token_1234567890');

      // Neither a tap outside nor Back closes the token dialog.
      await tester.tapAt(const Offset(5, 5));
      await tester.pumpAndSettle();
      await tester.binding.handlePopRoute();
      await tester.pumpAndSettle();
      expect(find.text('iui_test_secret_token_1234567890'), findsOneWidget);

      // Only Done closes it.
      await tester.tap(find.text('Done'));
      await tester.pumpAndSettle();
      expect(find.text('iui_test_secret_token_1234567890'), findsNothing);
      expect(find.text('ci-bot'), findsOneWidget);
    },
  );

  testWidgets(
    'a create whose reply is lost shows the error and reloads the list',
    (tester) async {
      final stored = <Map<String, Object?>>[];
      final hub = signedInHub()
        ..on('GET', _keysPath, (_) => FakeReply(200, stored))
        ..on('POST', _keysPath, (_) {
          // Simulate the hub creating the key before the reply is lost.
          stored.add(_apiKey(7, 'lost-reply-key', hostIds: ['h-a']));
          return FakeReply.error(502, 'bad_gateway', 'reply lost');
        });

      await pumpApp(tester, hub: hub);
      await _openKeys(tester);

      await tester.tap(find.text('New key'));
      await tester.pumpAndSettle();

      await tester.enterText(
        find.byKey(const ValueKey('new-key-name')),
        'lost-reply-key',
      );
      await tester.tap(find.byKey(const ValueKey('host-h-a')));
      await tester.pump();

      await tester.tap(find.byKey(const ValueKey('create-key-submit')));
      await tester.pumpAndSettle();

      // Error is shown in the dialog.
      expect(find.textContaining('reply lost'), findsOneWidget);
      // List was read again in the background.
      expect(hub.sent('GET', _keysPath).length, greaterThanOrEqualTo(2));

      // Closing the dialog reveals the created key in the list.
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(find.text('lost-reply-key'), findsOneWidget);
    },
  );
}
