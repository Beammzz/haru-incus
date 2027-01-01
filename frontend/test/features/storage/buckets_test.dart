import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/core/status_label.dart';
import 'package:incusui/features/auth/providers/auth_controller.dart';
import 'package:incusui/features/storage/data/storage_view.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _storage = '/api/v1/hosts/h-a/storage';
const _networks = '/api/v1/hosts/h-a/networks';
const _s3 = '/api/v1/hosts/h-a/s3';
const _buckets = '/api/v1/hosts/h-a/buckets';
const _bucket = '/api/v1/hosts/h-a/pools/default/buckets/photos';
const _keys = '$_bucket/keys';
const _secret = '$_keys/app/secret';

const _accepted = FakeReply(202, {'job_id': 'j1'});

/// As Incus has it: the last line break is part of it.
const _pem =
    '-----BEGIN CERTIFICATE-----\nMIIBexample\n-----END CERTIFICATE-----\n';

Map<String, Object?> _status(String mode, {String? address, String? network}) =>
    {
      'mode': mode,
      'address': address,
      'network': network,
      'certificate': _pem,
      'server_name': 'alpha',
    };

FakeReply _storageReply(
  Map<String, Object?> s3, {
  List<Map<String, Object?>>? buckets,
  List<String> pools = const ['default'],
}) => FakeReply(200, {
  ...hostStorage(
    pools: [for (final pool in pools) storagePool(pool)],
    buckets:
        buckets ??
        [
          storedBucket(
            'photos',
            size: 5 * 1073741824,
            keys: 1,
            url: 'https://192.0.2.1:8555/photos',
          ),
        ],
  ),
  's3': s3,
});

FakeHub _hub({
  Map<String, Object?>? s3,
  List<Map<String, Object?>>? networks,
  List<String> pools = const ['default'],
}) => signedInHub()
  ..reply('GET', _storage, _storageReply(s3 ?? _status('off'), pools: pools))
  ..reply(
    'GET',
    _networks,
    FakeReply(
      200,
      networks ??
          [
            hostNetwork('incusbr0', ipv4: '192.0.2.1/24'),
            hostNetwork('br0', managed: false),
          ],
    ),
  )
  ..reply('PUT', _s3, _accepted)
  ..reply('POST', _buckets, _accepted)
  ..reply('PATCH', _bucket, _accepted)
  ..reply('DELETE', _bucket, _accepted)
  ..reply(
    'GET',
    _keys,
    const FakeReply(200, [
      {'name': 'admin', 'role': 'admin', 'access_key': 'AKADMIN'},
      {'name': 'app', 'role': 'read-only', 'access_key': 'AKAPP'},
    ]),
  )
  ..reply('POST', '/api/v1/auth/reauth', const FakeReply(204));

/// Answers `reauth_required` until a code was given, then [then].
void _needsCode(FakeHub hub, String method, String path, FakeReply then) {
  hub.on(
    method,
    path,
    (_) => hub.sent('POST', '/api/v1/auth/reauth').isEmpty
        ? FakeReply.error(403, 'reauth_required', 'a fresh TOTP code is needed')
        : then,
  );
}

Future<FakeEvents> _open(
  WidgetTester tester,
  FakeHub hub, {
  Size size = wide,
}) async {
  final events = FakeEvents();
  await pumpApp(tester, hub: hub, events: events, size: size);
  GoRouter.of(tester.element(find.byType(Scaffold).first))
      .go('/storage?tab=buckets');
  await tester.pumpAndSettle();
  return events;
}

/// What was put on the clipboard.
List<String> _clipboard(WidgetTester tester) {
  final copied = <String>[];
  tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
    SystemChannels.platform,
    (call) async {
      if (call.method == 'Clipboard.setData') {
        copied.add((call.arguments as Map)['text'] as String);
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
  return copied;
}

Finder _key(String key) => find.byKey(ValueKey(key));

Future<void> _tap(WidgetTester tester, Finder finder) async {
  await tester.ensureVisible(finder);
  await tester.pumpAndSettle();
  await tester.tap(finder);
  await tester.pumpAndSettle();
}

/// Press what starts a job or a request: a running one's bar never settles.
Future<void> _press(WidgetTester tester, [String key = 'confirm']) async {
  await tester.ensureVisible(_key(key));
  await tester.tap(_key(key));
  await deliver(tester);
  await deliver(tester);
  await deliver(tester);
}

Future<void> _enterCode(WidgetTester tester) async {
  await tester.pump(const Duration(milliseconds: 500));
  await tester.enterText(_key('code'), '123456');
  await _press(tester, 'confirm-code');
  await tester.pump(const Duration(milliseconds: 500));
}

Future<void> _type(WidgetTester tester, String key, String text) async {
  await tester.enterText(_key(key), text);
  await tester.pump();
}

Future<void> _end(
  WidgetTester tester,
  FakeEvents events,
  String kind, {
  String? failure,
}) async {
  events.emit({
    'type': 'job.updated',
    'job': {
      'id': 'j1',
      'kind': kind,
      'host_id': 'h-a',
      'state': failure == null ? 'success' : 'failure',
      'message': ?failure,
    },
  });
  await tester.pumpAndSettle();
}

Object? _sent(FakeHub hub, String method, String path) =>
    hub.sent(method, path).single.json;

Future<void> _signOut(WidgetTester tester) async {
  final container = ProviderScope.containerOf(
    tester.element(find.byType(Scaffold).first),
  );
  unawaited(container.read(authProvider.notifier).logout());
  await tester.pumpAndSettle();
}

Future<void> _menu(WidgetTester tester, String action) async {
  await _tap(tester, _key('more-bucket:h-a/default/photos'));
  await _tap(tester, _key('$action-bucket'));
}

void main() {
  test('the_lines_for_the_host', () {
    expect(s3Port('192.0.2.1:8555'), 8555);
    expect(s3Port(':9001'), 9001);
    expect(s3Port('[2001:db8::1]:8555'), 8555);
    // Incus's own, when the address has none.
    expect(s3Port('2001:db8::1'), 9000);
    expect(s3Host('192.0.2.1:8555'), '192.0.2.1');
    expect(s3Host('[2001:db8::1]:8555'), '2001:db8::1');
    expect(
      firewallLine('incusbr0', 8555),
      'networking.firewall.interfaces.incusbr0.allowedTCPPorts = [ 8555 ];',
    );
    expect(
      firewallLine('br.5', 8555),
      'networking.firewall.interfaces."br.5".allowedTCPPorts = [ 8555 ];',
    );
    expect(nixName('with'), '"with"');
    expect(nixName(r'a"${b'), r'"a\"\${b"');
    expect(bucketNameError('my.bucket-1'), isNull);
    for (final bad in ['ab', 'Ab1', '-ab', 'a_b', 'a' * 64]) {
      expect(bucketNameError(bad), isNotNull, reason: bad);
    }
  });

  for (final size in [wide, narrow]) {
    testWidgets('s3_off_offers_to_turn_on (${size.width})', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub, size: size);
      expect(find.text('S3 on alpha'), findsOne);
      expect(find.textContaining('Off: nobody can reach'), findsOne);
      expect(find.textContaining('allowedTCPPorts'), findsNothing);
      expect(_key('s3-off:h-a'), findsNothing);
      // The networks are asked for only when a bridge has to be named.
      expect(hub.sent('GET', _networks), isEmpty);

      await _tap(tester, _key('s3-on:h-a'));
      // The default, and the only bridge.
      expect(find.text("This host's instances"), findsOne);
      expect(find.textContaining('On the bridge incusbr0'), findsOne);
      await _press(tester);
      expect(_sent(hub, 'PUT', _s3), {'mode': 'bridge', 'network': 'incusbr0'});
      final reads = hub.sent('GET', _storage).length;
      await _end(tester, events, 's3.set');
      expect(find.byType(AlertDialog), findsNothing);
      expect(hub.sent('GET', _storage).length, greaterThan(reads));
    });
  }

  testWidgets('lan_and_netbird_say_who_and_ask_for_a_code', (tester) async {
    final hub = _hub();
    _needsCode(hub, 'PUT', _s3, _accepted);
    final events = await _open(tester, hub, size: narrow);
    await _tap(tester, _key('s3-on:h-a'));
    await _tap(tester, find.text('Also LAN and NetBird'));
    expect(
      find.textContaining("Whatever the host's firewall lets in"),
      findsOne,
    );
    await _press(tester);
    await tester.pump(const Duration(milliseconds: 500));
    expect(find.textContaining('every address of alpha'), findsOne);
    await _enterCode(tester);
    expect(
      [for (final r in hub.sent('PUT', _s3)) r.json],
      [
        {'mode': 'everywhere'},
        {'mode': 'everywhere'},
      ],
    );
    await _end(tester, events, 's3.set');
    expect(find.byType(AlertDialog), findsNothing);
  });

  testWidgets('no_code_no_change', (tester) async {
    final hub = _hub();
    _needsCode(hub, 'PUT', _s3, _accepted);
    await _open(tester, hub);
    await _tap(tester, _key('s3-on:h-a'));
    await _tap(tester, find.text('Also LAN and NetBird'));
    await _press(tester);
    await tester.pump(const Duration(milliseconds: 500));
    await _press(tester, 'cancel-code');
    await tester.pumpAndSettle();
    expect(hub.sent('PUT', _s3), hasLength(1));
    expect(find.text('Also LAN and NetBird'), findsOne);
    expect(tester.widget<FilledButton>(_key('confirm')).onPressed, isNotNull);
  });

  testWidgets('without_a_bridge_address_only_lan_and_netbird', (tester) async {
    final hub = _hub(networks: [hostNetwork('lab')]);
    await _open(tester, hub);
    await _tap(tester, _key('s3-on:h-a'));
    expect(find.text("This host's instances"), findsNothing);
    expect(
      find.textContaining('no managed bridge of alpha has an IPv4 address'),
      findsOne,
    );
    // Not picked for them.
    await _press(tester);
    expect(hub.sent('PUT', _s3), isEmpty);
    expect(find.text('Pick who can connect.'), findsOne);
  });

  testWidgets('of_two_bridges_one_is_picked', (tester) async {
    final hub = _hub(
      networks: [
        hostNetwork('incusbr0', ipv4: '192.0.2.1/24'),
        hostNetwork('lab', ipv4: '198.51.100.1/24'),
      ],
    );
    await _open(tester, hub);
    await _tap(tester, _key('s3-on:h-a'));
    await _press(tester);
    expect(hub.sent('PUT', _s3), isEmpty);
    expect(find.text('Pick a bridge.'), findsOne);
    await _tap(tester, _key('s3-network'));
    await _tap(tester, find.text('lab').last);
    await _press(tester);
    expect(_sent(hub, 'PUT', _s3), {'mode': 'bridge', 'network': 'lab'});
  });

  testWidgets('on_a_bridge_it_gives_the_lines_and_the_certificate', (
    tester,
  ) async {
    final copied = _clipboard(tester);
    await _open(
      tester,
      _hub(
        s3: _status('bridge', address: '192.0.2.1:8600', network: 'br.5'),
      ),
      size: narrow,
    );
    expect(
      find.textContaining('https://192.0.2.1:8600 on the bridge br.5'),
      findsOne,
    );
    const firewall =
        'networking.firewall.interfaces."br.5".allowedTCPPorts = [ 8600 ];';
    expect(find.text(firewall), findsOne);
    expect(find.text('192.0.2.1 alpha'), findsOne);
    await _tap(tester, _key('copy-cert:h-a'));
    expect(copied, [_pem]);
    await _tap(tester, _key('copy-firewall:h-a'));
    await _tap(tester, _key('copy-hosts:h-a'));
    expect(copied, [_pem, firewall, '192.0.2.1 alpha']);
    expect(_key('s3-off:h-a'), findsOne);
    expect(_key('s3-change:h-a'), findsOne);
  });

  testWidgets('everywhere_the_address_is_not_made_up', (tester) async {
    await _open(tester, _hub(s3: _status('everywhere', address: ':8555')));
    expect(find.textContaining('Also LAN and NetBird'), findsOne);
    expect(
      find.textContaining(
        'networking.firewall.interfaces.incusbr0.allowedTCPPorts = [ 8555 ];\n'
        '# One more line per LAN or NetBird interface:\n'
        '# networking.firewall.interfaces.<interface>.allowedTCPPorts',
      ),
      findsOne,
    );
    expect(find.text("<the host's address> alpha"), findsOne);
    expect(
      find.textContaining("the host's address on your LAN or NetBird"),
      findsOne,
    );
  });

  testWidgets('a_broken_address_warns_and_turns_off', (tester) async {
    final hub = _hub(s3: _status('broken', address: '192.0.2.7:8555'));
    final events = await _open(tester, hub);
    final warning = find.textContaining(
      'Incus may not start again with this address',
    );
    expect(
      tester.widget<Text>(warning).style?.color,
      Theme.of(tester.element(warning)).colorScheme.error,
    );
    // Not by its colour alone.
    final mark = find.byWidgetPredicate(
      (w) => w is StatusMark && w.tone == StatusTone.error,
    );
    expect(
      find.descendant(
        of: find.ancestor(of: warning, matching: find.byType(Row)).first,
        matching: mark,
      ),
      findsOne,
    );
    expect(_key('s3-change:h-a'), findsNothing);
    await _tap(tester, _key('s3-off:h-a'));
    expect(find.text('Turn off S3 on alpha?'), findsOne);
    await _press(tester);
    expect(_sent(hub, 'PUT', _s3), {'mode': 'off'});
    const why =
        "Incus didn't answer in time, and S3 may be off: look under Storage";
    await _end(tester, events, 's3.set', failure: why);
    // In full, and until closed.
    expect(find.textContaining(why), findsOne);
    await tester.pump(const Duration(minutes: 2));
    await tester.pumpAndSettle();
    expect(find.textContaining(why), findsOne);
  });

  testWidgets('not_turned_off_when_it_changed_meanwhile', (tester) async {
    final hub = _hub(
      s3: _status('bridge', address: '192.0.2.1:8555', network: 'incusbr0'),
    );
    final events = await _open(tester, hub);
    await _tap(tester, _key('s3-off:h-a'));
    hub.reply(
      'GET',
      _storage,
      _storageReply(_status('everywhere', address: ':8555')),
    );
    events.emit({'type': 'storage.changed', 'host_id': 'h-a'});
    await tester.pumpAndSettle();
    await _press(tester);
    await tester.pumpAndSettle();
    expect(hub.sent('PUT', _s3), isEmpty);
    expect(
      find.text('S3 on alpha changed meanwhile. Nothing was done.'),
      findsOne,
    );
  });

  testWidgets('create_a_bucket_with_a_limit', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub, size: narrow);
    await _tap(tester, _key('create-bucket'));
    await _type(tester, 'bucket-name', 'Docs');
    await _press(tester);
    expect(hub.sent('POST', _buckets), isEmpty);
    expect(find.textContaining('3 to 63'), findsOne);
    await _type(tester, 'bucket-name', 'docs');
    await _type(tester, 'volume-size', '2');
    await _press(tester);
    expect(_sent(hub, 'POST', _buckets), {
      'pool': 'default',
      'name': 'docs',
      'size_mib': 2048,
    });
    await _end(tester, events, 'bucket.create');
    expect(find.byType(AlertDialog), findsNothing);
  });

  testWidgets('the_picked_pool_is_shown_and_sent', (tester) async {
    final hub = _hub(pools: ['default', 'slow']);
    await _open(tester, hub);
    await _tap(tester, _key('create-bucket'));
    await _tap(tester, _key('bucket-pool:h-a'));
    await _tap(tester, find.text('slow').last);
    expect(
      find.descendant(of: _key('bucket-pool:h-a'), matching: find.text('slow')),
      findsOne,
    );
    await _type(tester, 'bucket-name', 'docs');
    await _press(tester);
    expect((_sent(hub, 'POST', _buckets)! as Map)['pool'], 'slow');
  });

  testWidgets('change_the_limit_and_unchanged_sends_nothing', (tester) async {
    final hub = _hub();
    await _open(tester, hub);
    await _menu(tester, 'resize');
    await _press(tester);
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsNothing);
    expect(hub.sent('PATCH', _bucket), isEmpty);

    await _menu(tester, 'resize');
    await _type(tester, 'volume-size', '');
    await _press(tester);
    expect(_sent(hub, 'PATCH', _bucket), {'size_mib': 0});
  });

  testWidgets('delete_asks_for_the_name', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);
    await _menu(tester, 'delete');
    expect(find.textContaining('all that is in it'), findsOne);
    expect(tester.widget<FilledButton>(_key('confirm')).onPressed, isNull);
    await tester.enterText(
      find.widgetWithText(TextField, 'Type photos to confirm'),
      'photos',
    );
    await tester.pump();
    await _press(tester);
    expect(hub.sent('DELETE', _bucket), hasLength(1));
    await _end(tester, events, 'bucket.delete');
  });

  testWidgets('the_address_is_shown_and_copied', (tester) async {
    final copied = _clipboard(tester);
    await _open(tester, _hub());
    expect(find.text('https://192.0.2.1:8555/photos'), findsOne);
    await _menu(tester, 'copy');
    expect(copied, ['https://192.0.2.1:8555/photos']);
  });

  testWidgets('keys_are_read_when_opened_and_hold_no_secret', (tester) async {
    final hub = _hub();
    await _open(tester, hub);
    expect(hub.sent('GET', _keys), isEmpty);
    await _menu(tester, 'keys');
    expect(hub.sent('GET', _keys), hasLength(1));
    expect(find.text('Keys of photos'), findsOne);
    expect(find.text('AKAPP'), findsOne);
    expect(find.text('Read-only'), findsWidgets);
    expect(find.text('Admin (read and write)'), findsOne);
    expect(_key('secret:app'), findsNothing);
  });

  for (final size in [wide, narrow]) {
    testWidgets('a_new_secret_is_gone_once_closed (${size.width})', (
      tester,
    ) async {
      final copied = _clipboard(tester);
      final hub = _hub();
      _needsCode(
        hub,
        'POST',
        _keys,
        const FakeReply(201, {
          'name': 'backup',
          'role': 'admin',
          'access_key': 'AKNEW',
          'secret_key': 'sk-new',
        }),
      );
      _needsCode(
        hub,
        'GET',
        '$_keys/backup/secret',
        const FakeReply(200, {'secret_key': 'sk-new'}),
      );
      await _open(tester, hub, size: size);
      await _menu(tester, 'keys');
      await _type(tester, 'key-name', 'backup');
      await _tap(tester, _key('key-role'));
      await _tap(tester, find.text('Admin (read and write)').last);
      expect(
        find.descendant(
          of: _key('key-role'),
          matching: find.text('Admin (read and write)'),
        ),
        findsOne,
      );
      await _press(tester, 'create-key');
      await _enterCode(tester);
      await tester.pumpAndSettle();
      expect(hub.sent('POST', _keys).last.json, {
        'name': 'backup',
        'role': 'admin',
      });
      expect(find.text('sk-new'), findsOne);
      expect(find.text('AKNEW'), findsOne);
      await _tap(tester, _key('copy-secret:backup'));
      expect(copied, ['sk-new']);
      await _tap(tester, find.text('Close'));
      expect(find.text('sk-new'), findsNothing);

      hub
        ..reply(
          'GET',
          _keys,
          const FakeReply(200, [
            {'name': 'backup', 'role': 'admin', 'access_key': 'AKNEW'},
          ]),
        )
        // A new session of the hub's: the code is asked for again.
        ..on(
          'GET',
          '$_keys/backup/secret',
          (_) => hub.sent('POST', '/api/v1/auth/reauth').length < 2
              ? FakeReply.error(403, 'reauth_required', 'a code is needed')
              : const FakeReply(200, {'secret_key': 'sk-new'}),
        );
      await _menu(tester, 'keys');
      expect(find.text('sk-new'), findsNothing);
      await _press(tester, 'show-secret:backup');
      expect(find.text('sk-new'), findsNothing);
      await _enterCode(tester);
      await tester.pumpAndSettle();
      expect(find.text('sk-new'), findsOne);
    });
  }

  testWidgets('a_failed_key_keeps_the_typed_name', (tester) async {
    final hub = _hub();
    _needsCode(
      hub,
      'POST',
      _keys,
      FakeReply.error(409, 'conflict', 'the bucket already has a key'),
    );
    await _open(tester, hub);
    await _menu(tester, 'keys');
    await _type(tester, 'key-name', 'app');
    await _press(tester, 'create-key');
    await _enterCode(tester);
    await tester.pumpAndSettle();
    expect(find.text('the bucket already has a key'), findsOne);
    expect(find.widgetWithText(TextField, 'app'), findsOne);
  });

  testWidgets('a_secret_goes_with_the_session', (tester) async {
    final hub = _hub()
      ..reply('GET', _secret, const FakeReply(200, {'secret_key': 'sk-app'}));
    hub.reply('POST', '/api/v1/auth/logout', const FakeReply(204));
    _needsCode(
      hub,
      'GET',
      '$_keys/admin/secret',
      const FakeReply(200, {'secret_key': 'sk-admin'}),
    );
    await _open(tester, hub);
    await _menu(tester, 'keys');
    await _press(tester, 'show-secret:app');
    await tester.pumpAndSettle();
    expect(find.text('sk-app'), findsOne);
    await _press(tester, 'show-secret:admin');
    await tester.pump(const Duration(milliseconds: 500));
    expect(_key('code'), findsOne);
    await _signOut(tester);
    expect(find.text('sk-app'), findsNothing);
    expect(find.byType(AlertDialog), findsNothing);
  });

  const why = 'the bucket is busy, and S3 may be off: look under Storage';

  /// Turn S3 off, up to where its job runs.
  Future<FakeEvents> turningOff(WidgetTester tester, FakeHub hub) async {
    final events = await _open(tester, hub);
    await _tap(tester, _key('s3-off:h-a'));
    await _press(tester);
    await tester.pump(const Duration(milliseconds: 500));
    return events;
  }

  FakeHub on() => _hub(
    s3: _status('bridge', address: '192.0.2.1:8555', network: 'incusbr0'),
  )..reply('POST', '/api/v1/auth/logout', const FakeReply(204));

  testWidgets('a_failure_goes_with_the_session', (tester) async {
    final events = await turningOff(tester, on());
    await _end(tester, events, 's3.set', failure: why);
    expect(find.textContaining(why), findsOne);
    await _signOut(tester);
    expect(find.byType(SnackBar), findsNothing);
  });

  testWidgets('signing_out_while_a_job_runs_says_nothing', (tester) async {
    await turningOff(tester, on());
    await _signOut(tester);
    expect(find.byType(SnackBar), findsNothing);
    expect(find.textContaining("Couldn't"), findsNothing);
  });

  testWidgets('a_later_message_shows_over_a_failure', (tester) async {
    final copied = _clipboard(tester);
    final events = await turningOff(tester, on());
    await _end(tester, events, 's3.set', failure: why);
    await _tap(tester, _key('copy-hosts:h-a'));
    expect(copied, hasLength(1));
    expect(find.text('Copied'), findsOne);
    expect(find.textContaining(why), findsNothing);
    // And it goes by itself: nothing waits behind the failure.
    await tester.pump(const Duration(seconds: 10));
    await tester.pumpAndSettle();
    expect(find.byType(SnackBar), findsNothing);
  });

  testWidgets('a_failure_shows_at_once_over_another_message', (tester) async {
    _clipboard(tester);
    final events = await turningOff(tester, on());
    await _tap(tester, _key('copy-hosts:h-a'));
    expect(find.text('Copied'), findsOne);
    await _end(tester, events, 's3.set', failure: why);
    expect(find.textContaining(why), findsOne);
    expect(find.text('Copied'), findsNothing);
  });

  testWidgets('no_second_job_while_s3_is_turned_off', (tester) async {
    final events = await turningOff(tester, on());
    for (final key in ['s3-off:h-a', 's3-change:h-a']) {
      expect(tester.widget<OutlinedButton>(_key(key)).onPressed, isNull);
    }
    await _end(tester, events, 's3.set');
    expect(
      tester.widget<OutlinedButton>(_key('s3-off:h-a')).onPressed,
      isNotNull,
    );
  });

  for (final (address, url) in [
    ('192.0.2.1', 'https://192.0.2.1:9000'),
    ('2001:db8::1', 'https://[2001:db8::1]:9000'),
    ('[2001:db8::1]:8555', 'https://[2001:db8::1]:8555'),
  ]) {
    testWidgets('the_url_of_$address', (tester) async {
      await _open(
        tester,
        _hub(
          s3: _status('bridge', address: address, network: 'incusbr0'),
        ),
      );
      expect(find.textContaining('at $url on the bridge'), findsOne);
    });
  }

  testWidgets('says_that_the_bridge_lines_are_missing', (tester) async {
    final hub = _hub(s3: _status('everywhere', address: ':8555'))
      ..reply('GET', _networks, FakeReply.error(500, 'internal', 'no'));
    await _open(tester, hub);
    expect(
      find.textContaining("lines for the host's bridges are missing"),
      findsOne,
    );
    hub.reply(
      'GET',
      _networks,
      FakeReply(200, [hostNetwork('incusbr0', ipv4: '192.0.2.1/24')]),
    );
    await _tap(tester, find.text('Try again'));
    expect(find.textContaining('are missing'), findsNothing);
    expect(find.textContaining('interfaces.incusbr0.'), findsOne);
  });

  testWidgets('says_that_the_bridge_lines_are_being_read', (tester) async {
    final hub = _hub(s3: _status('everywhere', address: ':8555'))
      ..hold('GET', _networks, Completer<void>().future);
    await _open(tester, hub);
    expect(find.textContaining('Reading the networks'), findsOne);
  });

  testWidgets('a_delete_holds_the_dialog_until_it_answers', (tester) async {
    final answer = Completer<void>();
    final hub = _hub()
      ..reply(
        'DELETE',
        '$_keys/app',
        FakeReply.error(502, 'incus_error', 'Incus refused'),
      )
      ..hold('DELETE', '$_keys/app', answer.future);
    await _open(tester, hub);
    await _menu(tester, 'keys');
    await _press(tester, 'delete-key:app');
    await tester.pump(const Duration(milliseconds: 500));
    await _press(tester);
    await tester.pump(const Duration(milliseconds: 500));
    expect(find.byType(CircularProgressIndicator), findsOne);
    final close = find.widgetWithText(TextButton, 'Close');
    expect(tester.widget<TextButton>(close).onPressed, isNull);
    // Neither Back nor a tap beside it.
    await tester.binding.handlePopRoute();
    await tester.tapAt(const Offset(5, 5));
    await tester.pump(const Duration(milliseconds: 500));
    expect(find.text('Keys of photos'), findsOne);
    answer.complete();
    await tester.pumpAndSettle();
    expect(find.text('Incus refused'), findsOne);
    expect(find.text('AKAPP'), findsOne);
    expect(tester.widget<TextButton>(close).onPressed, isNotNull);
  });

  testWidgets('a_create_is_sent_once_and_a_lost_one_shows', (tester) async {
    final hub = _hub()..reply('POST', _keys, const FakeReply(502));
    await _open(tester, hub);
    await _menu(tester, 'keys');
    await _type(tester, 'key-name', 'backup');
    hub.reply(
      'GET',
      _keys,
      const FakeReply(200, [
        {'name': 'backup', 'role': 'read-only', 'access_key': 'AKNEW'},
      ]),
    );
    final create = tester.widget<FilledButton>(_key('create-key')).onPressed!;
    create();
    create();
    await tester.pumpAndSettle();
    expect(hub.sent('POST', _keys), hasLength(1));
    expect(find.text('AKNEW'), findsOne);
    expect(find.widgetWithText(TextField, 'backup'), findsOne);
  });

  testWidgets('delete_a_key', (tester) async {
    final hub = _hub()..reply('DELETE', '$_keys/app', const FakeReply(204));
    await _open(tester, hub);
    await _menu(tester, 'keys');
    await _press(tester, 'delete-key:app');
    await tester.pumpAndSettle();
    expect(find.text('Delete the key app?'), findsOne);
    await _press(tester);
    await tester.pumpAndSettle();
    expect(hub.sent('DELETE', '$_keys/app'), hasLength(1));
    expect(find.text('AKAPP'), findsNothing);
    expect(find.text('AKADMIN'), findsOne);
    // Not read again: the list is of when it was opened.
    expect(hub.sent('GET', _keys), hasLength(1));
  });

  testWidgets('long_names_scroll_over_the_keyboard', (tester) async {
    final long = 'a' * 63;
    final path = '/api/v1/hosts/h-a/pools/default/buckets/$long';
    final hub = _hub()
      ..reply(
        'GET',
        _storage,
        _storageReply(_status('off'), buckets: [storedBucket(long)]),
      )
      ..reply(
        'GET',
        '$path/keys',
        FakeReply(200, [
          {'name': long, 'role': 'admin', 'access_key': 'A' * 20},
        ]),
      );
    await _open(tester, hub, size: narrow);
    await _tap(tester, _key('more-bucket:h-a/default/$long'));
    await _tap(tester, _key('keys-bucket'));
    tester.view.viewInsets = const FakeViewPadding(bottom: 400);
    await tester.pumpAndSettle();
    await tester.ensureVisible(_key('create-key'));
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
  });
}
