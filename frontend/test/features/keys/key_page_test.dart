import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/app.dart';
import 'package:incusui/core/api.dart';
import 'package:incusui/core/events.dart';
import 'package:incusui/core/session.dart';
import 'package:incusui/core/unload.dart';
import 'package:incusui/features/keys/providers/keys_provider.dart';
import 'package:incusui/features/terminal/providers/screen_awake.dart';
import 'package:incusui/router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/fake_shells.dart';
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

Map<String, Object?> _activity({
  required int lastAt,
  int? firstAt,
  int count = 1,
  required String method,
  required String path,
  required int status,
  String? area,
  String? ip = '203.0.113.9',
}) => {
  'first_at': firstAt ?? lastAt,
  'last_at': lastAt,
  'count': count,
  'method': method,
  'path': path,
  'status': status,
  'area': area,
  'ip': ip,
};

GoRouter _router(WidgetTester tester) =>
    ProviderScope.containerOf(tester.element(find.byType(MaterialApp)))
        .read(routerProvider);

Future<void> _openKeyPage(
  WidgetTester tester, {
  required FakeHub hub,
  int id = 1,
  Size size = wide,
}) async {
  await pumpApp(tester, hub: hub, size: size);
  _router(tester).go('/settings/keys/$id');
  await tester.pumpAndSettle();
}

Future<void> _pumpWithClock(
  WidgetTester tester, {
  required FakeHub hub,
  required DateTime Function() clock,
  Size size = wide,
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1.0;
  addTearDown(tester.view.reset);
  final socket = FakeEvents();
  final shell = FakeShells();
  await tester.pumpWidget(
    ProviderScope(
      retry: (_, _) => null,
      overrides: [
        authModeProvider.overrideWithValue(AuthMode.cookie),
        webOriginProvider.overrideWithValue(webOrigin),
        sessionStoreProvider.overrideWithValue(MemorySessionStore()),
        dioProvider.overrideWith(
          (ref) => createDio(ref)..interceptors.add(hub),
        ),
        keepScreenOnProvider.overrideWithValue((_) async {}),
        askBeforeUnloadProvider.overrideWithValue((_) {}),
        hubSocketConnectorProvider.overrideWithValue(
          (uri, {bearer}) => uri.path.endsWith('/shell')
              ? shell.connect(uri, bearer: bearer)
              : socket.connect(uri, bearer: bearer),
        ),
        keysClockProvider.overrideWithValue(clock),
      ],
      child: const IncusUiApp(),
    ),
  );
  await tester.pumpAndSettle();
}

void main() {
  testWidgets(
    'a switch sends exact PATCH {"permissions":{"logs":"read"}} and nothing else',
    (tester) async {
      final key = _apiKey(1, 'claude-cloud', hostIds: ['h-a']);
      final hub = signedInHub()
        ..reply('GET', _keysPath, FakeReply(200, [key]))
        ..reply('GET', '$_keysPath/1/activity', const FakeReply(200, []))
        ..on('PATCH', '$_keysPath/1', (req) {
          return FakeReply(
            200,
            _apiKey(
              1,
              'claude-cloud',
              hostIds: ['h-a'],
              permissions: {'logs': 'read'},
            ),
          );
        });

      await _openKeyPage(tester, hub: hub);

      final logsSeg = find.byKey(const ValueKey('area-logs'));
      await tester.ensureVisible(logsSeg);
      await tester.tap(
        find.descendant(of: logsSeg, matching: find.text('Read')),
      );
      await tester.pumpAndSettle();

      final patches = hub.sent('PATCH', '$_keysPath/1');
      expect(patches, hasLength(1));
      expect(patches.single.json, {
        'permissions': {'logs': 'read'},
      });
    },
  );

  testWidgets(
    'optimistic switch shows new value at once, reverts on error with SnackBar',
    (tester) async {
      final gate = Completer<void>();
      final key = _apiKey(1, 'claude-cloud', hostIds: ['h-a']);
      final hub = signedInHub()
        ..reply('GET', _keysPath, FakeReply(200, [key]))
        ..reply('GET', '$_keysPath/1/activity', const FakeReply(200, []))
        ..hold('PATCH', '$_keysPath/1', gate.future)
        ..reply(
          'PATCH',
          '$_keysPath/1',
          FakeReply.error(500, 'internal', 'database locked'),
        );

      await _openKeyPage(tester, hub: hub);

      final logsSeg = find.byKey(const ValueKey('area-logs'));
      await tester.ensureVisible(logsSeg);
      await tester.tap(
        find.descendant(of: logsSeg, matching: find.text('Read')),
      );
      await tester.pump();

      // Immediately shows Read while PATCH is still in flight.
      expect(
        tester
            .widget<SegmentedButton<Object?>>(logsSeg)
            .selected
            .single
            .toString(),
        endsWith('.read'),
      );

      // Complete the failed PATCH: reverts to None and shows SnackBar.
      gate.complete();
      await tester.pumpAndSettle();

      expect(
        tester
            .widget<SegmentedButton<Object?>>(logsSeg)
            .selected
            .single
            .toString(),
        endsWith('.none'),
      );
      expect(find.byType(SnackBar), findsOneWidget);
      expect(find.textContaining('database locked'), findsOneWidget);
    },
  );

  testWidgets(
    'turning on (!) shows warning then asks for code; Cancel leaves it off; turning off asks nothing',
    (tester) async {
      var fresh = false;
      var shellOn = false;
      final hub = signedInHub()
        ..on(
          'GET',
          _keysPath,
          (_) => FakeReply(200, [
            _apiKey(
              1,
              'claude-cloud',
              hostIds: ['h-a'],
              permissions: {'shell': shellOn},
            ),
          ]),
        )
        ..reply('GET', '$_keysPath/1/activity', const FakeReply(200, []))
        ..on('POST', '/api/v1/auth/reauth', (_) {
          fresh = true;
          return const FakeReply(204);
        })
        ..on('PATCH', '$_keysPath/1', (req) {
          final body = req.json as Map<String, Object?>;
          final perms = body['permissions'] as Map<String, Object?>?;
          final nextShell = perms?['shell'] as bool? ?? shellOn;
          if (nextShell && !fresh) {
            return FakeReply.error(
              403,
              'reauth_required',
              'enter a fresh code',
            );
          }
          shellOn = nextShell;
          return FakeReply(
            200,
            _apiKey(
              1,
              'claude-cloud',
              hostIds: ['h-a'],
              permissions: {'shell': shellOn},
            ),
          );
        });

      await _openKeyPage(tester, hub: hub);

      final shellSeg = find.byKey(const ValueKey('area-shell'));
      await tester.ensureVisible(shellSeg);

      // 1) Tap On -> shows spec warning; Cancel sends nothing and leaves it Off.
      await tester.tap(
        find.descendant(of: shellSeg, matching: find.text('On')),
      );
      await tester.pumpAndSettle();
      expect(
        find.text('Can read and change everything in the containers.'),
        findsOneWidget,
      );
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(hub.sent('PATCH', '$_keysPath/1'), isEmpty);
      expect(
        tester
            .widget<SegmentedButton<Object?>>(shellSeg)
            .selected
            .single
            .toString(),
        endsWith('.none'),
      );

      // 2) Tap On -> Allow -> asks for fresh code; Cancel sends nothing more and leaves it Off.
      await tester.tap(
        find.descendant(of: shellSeg, matching: find.text('On')),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('Allow'));
      await tester.pumpAndSettle();
      expect(find.text('Enter a new code'), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('cancel-code')));
      await tester.pumpAndSettle();
      expect(hub.sent('PATCH', '$_keysPath/1'), hasLength(1));
      expect(
        tester
            .widget<SegmentedButton<Object?>>(shellSeg)
            .selected
            .single
            .toString(),
        endsWith('.none'),
      );

      // 3) Tap On -> Allow -> enter code -> turns On.
      await tester.tap(
        find.descendant(of: shellSeg, matching: find.text('On')),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('Allow'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byKey(const ValueKey('code')), '123456');
      await tester.tap(find.byKey(const ValueKey('confirm-code')));
      await tester.pumpAndSettle();
      expect(
        tester
            .widget<SegmentedButton<Object?>>(shellSeg)
            .selected
            .single
            .toString(),
        endsWith('.write'),
      );

      // 4) Turning it off asks nothing (no warning, no code).
      fresh = false;
      final patchesBefore = hub.sent('PATCH', '$_keysPath/1').length;
      await tester.tap(
        find.descendant(of: shellSeg, matching: find.text('Off')),
      );
      await tester.pumpAndSettle();
      expect(find.text('Enter a new code'), findsNothing);
      expect(find.text('Allow'), findsNothing);
      expect(hub.sent('PATCH', '$_keysPath/1'), hasLength(patchesBefore + 1));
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
    'host shell shows "On until 14:32" and goes to Off by itself at that time',
    (tester) async {
      // 13:32 local time -> 1 hour later is 14:32 local time.
      var fakeNow = DateTime(2026, 12, 24, 13, 32);
      final until =
          DateTime(2026, 12, 24, 14, 32).millisecondsSinceEpoch ~/ 1000;

      final hub = signedInHub()
        ..reply(
          'GET',
          _keysPath,
          FakeReply(200, [
            _apiKey(1, 'claude-cloud', hostIds: ['h-a'], hostShellUntil: until),
          ]),
        )
        ..reply('GET', '$_keysPath/1/activity', const FakeReply(200, []));

      await _pumpWithClock(tester, hub: hub, clock: () => fakeNow);
      _router(tester).go('/settings/keys/1');
      await tester.pumpAndSettle();

      final hostShellSeg = find.byKey(const ValueKey('area-hostShell'));
      await tester.ensureVisible(hostShellSeg);
      expect(find.text('On until 14:32'), findsOneWidget);
      expect(
        tester
            .widget<SegmentedButton<Object?>>(hostShellSeg)
            .selected
            .single
            .toString(),
        endsWith('.write'),
      );

      // Advance clock and pump past 14:32.
      fakeNow = DateTime(2026, 12, 24, 14, 32, 1);
      await tester.pump(const Duration(hours: 1, seconds: 1));
      await tester.pumpAndSettle();

      expect(find.text('On until 14:32'), findsNothing);
      expect(
        tester
            .widget<SegmentedButton<Object?>>(hostShellSeg)
            .selected
            .single
            .toString(),
        endsWith('.none'),
      );
    },
  );

  testWidgets(
    'Extend offers 7, 30 and 90 days; New secret and Delete ask first; New secret shows token; Delete returns to list',
    (tester) async {
      final stored = <Map<String, Object?>>[
        _apiKey(1, 'claude-cloud', hostIds: ['h-a']),
      ];
      final hub = signedInHub()
        ..on('GET', _keysPath, (_) => FakeReply(200, stored))
        ..reply('GET', '$_keysPath/1/activity', const FakeReply(200, []))
        ..on('PATCH', '$_keysPath/1', (req) {
          final body = req.json as Map<String, Object?>;
          final days = body['expires_in_days'] as int;
          final now = DateTime.now().millisecondsSinceEpoch ~/ 1000;
          stored[0] = _apiKey(
            1,
            'claude-cloud',
            hostIds: ['h-a'],
            expiresAt: now + days * 86400,
          );
          return FakeReply(200, stored[0]);
        })
        ..reply(
          'POST',
          '$_keysPath/1/secret',
          const FakeReply(200, {'token': 'iui_rotated_secret_token_987654'}),
        )
        ..on('DELETE', '$_keysPath/1', (_) {
          stored.clear();
          return const FakeReply(204);
        });

      await _openKeyPage(tester, hub: hub);

      // Extend offers 7, 30 and 90 days.
      await tester.tap(find.text('Extend'));
      await tester.pumpAndSettle();
      expect(find.text('7 days'), findsOneWidget);
      expect(find.text('30 days'), findsOneWidget);
      expect(find.text('90 days'), findsOneWidget);

      await tester.tap(find.text('90 days'));
      await tester.pumpAndSettle();
      expect(hub.sent('PATCH', '$_keysPath/1').single.json, {
        'expires_in_days': 90,
      });

      // New secret asks confirmation first; Cancel does not call endpoint.
      final newSecretBtn = find.text('New secret');
      await tester.ensureVisible(newSecretBtn);
      await tester.tap(newSecretBtn);
      await tester.pumpAndSettle();
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(hub.sent('POST', '$_keysPath/1/secret'), isEmpty);

      // Confirm New secret -> shows token with showToken.
      await tester.tap(newSecretBtn);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('confirm')));
      await tester.pumpAndSettle();
      expect(find.text('iui_rotated_secret_token_987654'), findsOneWidget);
      await tester.tap(find.text('Done'));
      await tester.pumpAndSettle();

      // Delete asks confirmation first; Cancel does not delete.
      final deleteBtn = find.text('Delete');
      await tester.ensureVisible(deleteBtn);
      await tester.tap(deleteBtn);
      await tester.pumpAndSettle();
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(hub.sent('DELETE', '$_keysPath/1'), isEmpty);

      // Confirm Delete -> deletes and navigates back to /settings/keys.
      await tester.tap(deleteBtn);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('confirm')));
      await tester.pumpAndSettle();
      expect(hub.sent('DELETE', '$_keysPath/1'), hasLength(1));
      expect(find.text('New key'), findsOneWidget);
    },
  );

  testWidgets(
    'activity shows time, method, path, refused for 401/403/404, and ×3',
    (tester) async {
      final t1 = DateTime(2026, 12, 24, 12, 31).millisecondsSinceEpoch ~/ 1000;
      final t2 = DateTime(2026, 12, 24, 12, 30).millisecondsSinceEpoch ~/ 1000;
      final t3 = DateTime(2026, 12, 24, 12, 29).millisecondsSinceEpoch ~/ 1000;
      final t4 = DateTime(2026, 12, 24, 12, 28).millisecondsSinceEpoch ~/ 1000;

      final hub = signedInHub()
        ..reply(
          'GET',
          _keysPath,
          FakeReply(200, [
            _apiKey(1, 'claude-cloud', hostIds: ['h-a']),
          ]),
        )
        ..reply(
          'GET',
          '$_keysPath/1/activity',
          FakeReply(200, [
            _activity(
              lastAt: t1,
              count: 3,
              method: 'POST',
              path: '/api/v1/hosts/h-a/instances/web/actions',
              status: 403,
              area: 'instances',
            ),
            _activity(
              lastAt: t2,
              count: 1,
              method: 'GET',
              path: '/api/v1/hosts/h-b/instances',
              status: 404,
            ),
            _activity(
              lastAt: t3,
              count: 1,
              method: 'GET',
              path: '/api/v1/hosts',
              status: 401,
            ),
            _activity(
              lastAt: t4,
              count: 1,
              method: 'POST',
              path: '/api/v1/snippets',
              status: 201,
              area: 'snippets',
            ),
          ]),
        );

      await _openKeyPage(tester, hub: hub);

      final activity = find.text('Activity');
      await tester.ensureVisible(activity);
      await tester.pumpAndSettle();

      expect(find.text('12:31'), findsOneWidget);
      expect(find.text('POST'), findsNWidgets(2));
      expect(
        find.text('/api/v1/hosts/h-a/instances/web/actions'),
        findsOneWidget,
      );
      expect(find.text('×3'), findsOneWidget);
      // 403, 404 and 401 each show "refused", 201 does not.
      expect(find.text('refused'), findsNWidgets(3));
    },
  );

  testWidgets('unknown id shows "This key no longer exists."', (tester) async {
    final hub = signedInHub()
      ..reply(
        'GET',
        _keysPath,
        FakeReply(200, [
          _apiKey(1, 'claude-cloud', hostIds: ['h-a']),
        ]),
      );

    await _openKeyPage(tester, hub: hub, id: 999);

    expect(find.text('This key no longer exists.'), findsOneWidget);
  });

  testWidgets('at 360 px wide nothing overflows', (tester) async {
    final t1 = DateTime(2026, 12, 24, 12, 31).millisecondsSinceEpoch ~/ 1000;
    final until = DateTime.now().millisecondsSinceEpoch ~/ 1000 + 3600;
    final hub = signedInHub()
      ..reply(
        'GET',
        _keysPath,
        FakeReply(200, [
          _apiKey(
            1,
            'claude-cloud-with-a-fairly-long-name',
            hostIds: ['h-a', 'h-b'],
            hostShellUntil: until,
            lastUsed: fiveMinutesAgo(),
            lastIp: '203.0.113.9',
          ),
        ]),
      )
      ..reply(
        'GET',
        '$_keysPath/1/activity',
        FakeReply(200, [
          _activity(
            lastAt: t1,
            count: 3,
            method: 'POST',
            path: '/api/v1/hosts/phone-1/instances/very-long-instance-name/actions',
            status: 403,
            area: 'instances',
          ),
        ]),
      );

    await _openKeyPage(tester, hub: hub, size: const Size(360, 800));
    // Scroll down to render everything including activity.
    await tester.drag(find.byType(ListView), const Offset(0, -600));
    await tester.pumpAndSettle();

    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'editing hosts sends minimal PATCH and handles fresh code when widening',
    (tester) async {
      var fresh = false;
      var hostIds = ['h-a'];
      var allHosts = false;
      final hub = signedInHub()
        ..on(
          'GET',
          _keysPath,
          (_) => FakeReply(200, [
            _apiKey(
              1,
              'claude-cloud',
              allHosts: allHosts,
              hostIds: hostIds,
              permissions: {'shell': true},
            ),
          ]),
        )
        ..reply('GET', '$_keysPath/1/activity', const FakeReply(200, []))
        ..on('POST', '/api/v1/auth/reauth', (_) {
          fresh = true;
          return const FakeReply(204);
        })
        ..on('PATCH', '$_keysPath/1', (req) {
          if (!fresh) {
            return FakeReply.error(
              403,
              'reauth_required',
              'enter a fresh code',
            );
          }
          final body = req.json as Map<String, Object?>;
          allHosts = body['all_hosts'] as bool;
          hostIds = (body['host_ids'] as List<Object?>).cast<String>();
          return FakeReply(
            200,
            _apiKey(
              1,
              'claude-cloud',
              allHosts: allHosts,
              hostIds: hostIds,
              permissions: {'shell': true},
            ),
          );
        });

      await _openKeyPage(tester, hub: hub);

      await tester.tap(find.byKey(const ValueKey('edit-hosts')));
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const ValueKey('edit-host-h-b')));
      await tester.pump();
      await tester.tap(find.byKey(const ValueKey('save-hosts')));
      await tester.pumpAndSettle();

      expect(find.text('Enter a new code'), findsOneWidget);
      await tester.enterText(find.byKey(const ValueKey('code')), '123456');
      await tester.tap(find.byKey(const ValueKey('confirm-code')));
      await tester.pumpAndSettle();

      final patches = hub.sent('PATCH', '$_keysPath/1');
      expect(patches.last.json, {
        'all_hosts': false,
        'host_ids': ['h-a', 'h-b'],
      });
      expect(find.text('Hosts: alpha, beta'), findsOneWidget);
    },
  );
}
