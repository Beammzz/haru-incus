import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _web = '/api/v1/hosts/h-a/instances/web1';
const _editable = '$_web/editable';
const _settings = '$_web/settings';
const _yaml = '$_web/yaml';
const _changed = 'it was changed meanwhile; read it again';
const _accepted = FakeReply(202, {'job_id': 'j1'});

const _text = 'description: ""\nephemeral: false\n';

final _eth0 = (
  'default',
  {'type': 'nic', 'network': 'incusbr0', 'name': 'eth0'},
);

Map<String, Object?> _one({
  String version = 'v1',
  String kind = 'container',
  String description = 'the web server',
  Map<String, String> config = const {
    'environment.DB_PASSWORD': 'hunter2',
    'boot.autostart': 'true',
  },
  Map<String, Map<String, String>> devices = const {},
  Map<String, (String, Map<String, String>)>? inherited,
  List<(String, String)> gpus = const [],
  List<(String, bool)>? builtInGpus,
}) => editable(
  version: version,
  kind: kind,
  description: description,
  config: config,
  devices: devices,
  inherited: inherited ?? {'eth0': _eth0},
  gpus: gpus,
  builtInGpus: builtInGpus,
);

FakeHub _hub([Map<String, Object?>? read]) => signedInHub()
  ..reply(
    'GET',
    _web,
    FakeReply(200, instanceDetail(instance('h-a', 'alpha', 'web1'))),
  )
  ..reply('GET', _editable, FakeReply(200, read ?? _one()))
  ..reply(
    'GET',
    '/api/v1/hosts/h-a/networks',
    FakeReply(200, [
      hostNetwork('incusbr0', ipv4: '192.0.2.1/24'),
      hostNetwork('br0', managed: false),
    ]),
  )
  ..reply(
    'GET',
    '/api/v1/hosts/h-a/storage',
    FakeReply(
      200,
      hostStorage(
        pools: [storagePool('default')],
        volumes: [storedVolume('data')],
      ),
    ),
  )
  ..reply('POST', '/api/v1/auth/reauth', const FakeReply(204))
  ..reply('PATCH', _settings, _accepted)
  ..reply('PUT', '$_web/devices/eth0', _accepted)
  ..reply('GET', _yaml, const FakeReply(200, {'version': 'v1', 'yaml': _text}))
  ..reply('PUT', _yaml, _accepted);

Finder _key(String key) => find.byKey(ValueKey(key));

Finder inDialog(Finder finder) =>
    find.descendant(of: find.byType(AlertDialog), matching: finder);

Future<void> _tap(WidgetTester tester, String key) async {
  await tester.ensureVisible(_key(key));
  await tester.pumpAndSettle();
  await tester.tap(_key(key));
  await tester.pumpAndSettle();
}

/// The same while a job runs, whose bar never stands still.
Future<void> _press(WidgetTester tester, String key) async {
  await tester.ensureVisible(_key(key));
  await tester.pump();
  await tester.tap(_key(key));
  for (var i = 0; i < 4; i++) {
    await tester.pump(const Duration(milliseconds: 100));
  }
}

Future<void> _type(WidgetTester tester, String key, String text) async {
  await tester.ensureVisible(_key(key));
  await tester.enterText(_key(key), text);
  await tester.pump();
}

Future<void> _pick(WidgetTester tester, String key, String item) async {
  await _tap(tester, key);
  await tester.tap(find.text(item).last);
  await tester.pumpAndSettle();
}

GoRouter _router(WidgetTester tester) =>
    GoRouter.of(tester.element(find.byType(Scaffold).first));

String _location(WidgetTester tester) =>
    _router(tester).routerDelegate.currentConfiguration.uri.toString();

Future<void> _goSection(WidgetTester tester, String section) =>
    _tap(tester, 'section-$section');

Future<FakeEvents> _open(
  WidgetTester tester,
  FakeHub hub, {
  Size size = wide,
  String path = '/hosts/h-a/instances/web1?tab=config',
  String? section,
}) async {
  final events = FakeEvents();
  await pumpApp(tester, hub: hub, events: events, size: size);
  _router(tester).go(path);
  await tester.pumpAndSettle();
  if (section != null) await _goSection(tester, section);
  return events;
}

Future<void> _end(
  WidgetTester tester,
  FakeEvents events, {
  String kind = 'instance.config',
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
  await deliver(tester);
  await tester.pumpAndSettle();
}

bool _enabled(WidgetTester tester, String key) =>
    switch (tester.widget(_key(key))) {
      final ButtonStyleButton button => button.onPressed != null,
      final PopupMenuButton<Object?> menu => menu.enabled,
      final other => throw StateError('$other'),
    };

Object? _sent(FakeHub hub, String method, String path) =>
    hub.sent(method, path).last.json;

void main() {
  group('the Config tab', () {
    for (final size in [wide, narrow]) {
      testWidgets('shows every section (${size.width})', (tester) async {
        await _open(tester, _hub(), size: size);
        for (final id in [
          'general',
          'devices',
          'resources',
          'security',
          'boot',
          'environment',
          'cloud-init',
        ]) {
          expect(_key('section-$id'), findsOneWidget, reason: id);
        }
        expect(_key('edit-yaml'), findsOneWidget);
        expect(find.text('the web server'), findsOneWidget);
        await _goSection(tester, 'resources');
        expect(find.text('Memory limit'), findsOneWidget);
        await _goSection(tester, 'devices');
        expect(_key('add-device'), findsOneWidget);
        expect(tester.takeException(), isNull);
      });
    }

    testWidgets('filters devices by category', (tester) async {
      await _open(
        tester,
        _hub(
          _one(
            devices: {
              'gpu0': {'type': 'gpu'},
              'p80': {
                'type': 'proxy',
                'listen': 'tcp:0.0.0.0:8080',
                'connect': 'tcp:127.0.0.1:80',
              },
            },
          ),
        ),
      );
      await _goSection(tester, 'devices-network');
      expect(_key('device-row:eth0'), findsOneWidget);
      expect(_key('device-row:gpu0'), findsNothing);
      await _goSection(tester, 'devices-gpu');
      expect(_key('device-row:gpu0'), findsOneWidget);
      expect(_key('device-row:eth0'), findsNothing);
      await _goSection(tester, 'devices-proxy');
      expect(_key('device-row:p80'), findsOneWidget);
      expect(_key('device-row:gpu0'), findsNothing);
    });

    testWidgets('hides environment values until shown', (tester) async {
      await _open(tester, _hub(), section: 'environment');
      expect(find.textContaining('hunter2'), findsNothing);
      await _tap(tester, 'reveal:environment.DB_PASSWORD');
      expect(find.text('hunter2'), findsOneWidget);
    });

    testWidgets('shows a last-state autostart, and can turn it off', (
      tester,
    ) async {
      final hub = _hub(_one(config: {'boot.autostart': 'last-state'}));
      final events = await _open(tester, hub, section: 'boot');
      expect(find.text('Last state'), findsOneWidget);
      await _tap(tester, 'edit-boot');
      expect(inDialog(find.text('Last state')), findsOneWidget);
      await _pick(tester, 'set:boot.autostart', 'Off');
      expect(_enabled(tester, 'confirm'), isTrue);
      await _pick(tester, 'set:boot.autostart', 'Last state');
      expect(_enabled(tester, 'confirm'), isFalse);
      await _pick(tester, 'set:boot.autostart', 'Off');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PATCH', _settings), {
        'set': {'boot.autostart': 'false'},
        'version': 'v1',
      });
      await _end(tester, events);
    });

    testWidgets('sets a schedule of snapshots, and takes it away', (
      tester,
    ) async {
      final hub = _hub();
      final events = await _open(tester, hub, section: 'snapshots');
      await _tap(tester, 'edit-snapshots');
      await _tap(tester, 'schedule-preset:@daily');
      await _type(tester, 'set:snapshots.expiry', '7d');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PATCH', _settings), {
        'set': {'snapshots.schedule': '@daily', 'snapshots.expiry': '7d'},
        'version': 'v1',
      });
      final set = {'snapshots.schedule': '@daily', 'snapshots.expiry': '7d'};
      hub.reply('GET', _editable, FakeReply(200, _one(config: set)));
      await _end(tester, events);
      expect(find.text('@daily'), findsOneWidget);

      await _tap(tester, 'edit-snapshots');
      await _type(tester, 'set:snapshots.schedule', '');
      await _press(tester, 'confirm');
      expect(hub.sent('PATCH', _settings).last.json, {
        'unset': ['snapshots.schedule'],
        'version': 'v1',
      });
      await _end(tester, events);
    });

    testWidgets('shows a switch that is neither on nor off as it is', (
      tester,
    ) async {
      final hub = _hub(_one(config: {'security.nesting': 'maybe'}));
      final events = await _open(tester, hub, section: 'security');
      expect(find.text('maybe'), findsOneWidget);
      await _tap(tester, 'edit-security');
      expect(inDialog(find.text('maybe')), findsOneWidget);
      await _pick(tester, 'set:security.nesting', 'Off');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PATCH', _settings), {
        'set': {'security.nesting': 'false'},
        'version': 'v1',
      });
      await _end(tester, events);
    });

    testWidgets('has Secure Boot only for a VM', (tester) async {
      await _open(tester, _hub(), section: 'security');
      expect(find.text('Secure Boot'), findsNothing);
      expect(find.text('Privileged'), findsOneWidget);
      await _tap(tester, 'edit-security');
      expect(_key('set:security.secureboot'), findsNothing);
      expect(_key('set:security.nesting'), findsOneWidget);
    });

    testWidgets('has Secure Boot for a VM', (tester) async {
      await _open(tester, _hub(_one(kind: 'vm')), section: 'security');
      expect(find.text('Secure Boot'), findsOneWidget);
      expect(find.text('Privileged'), findsNothing);
      await _tap(tester, 'edit-security');
      expect(_key('set:security.secureboot'), findsOneWidget);
      expect(_key('set:security.privileged'), findsNothing);
    });

    testWidgets('is all off while the host is offline', (tester) async {
      final root = {'type': 'disk', 'path': '/', 'pool': 'default'};
      final events = await _open(
        tester,
        _hub(
          _one(
            devices: {
              'gpu0': {'type': 'gpu'},
            },
            inherited: {'eth0': _eth0, 'root': ('default', root)},
          ),
        ),
      );
      const bySection = <(String, List<String>)>[
        ('general', ['edit-general', 'edit-yaml']),
        ('resources', ['instance-limits', 'edit-root']),
        ('boot', ['edit-boot']),
        ('security', ['edit-security']),
        ('environment', ['edit-environment']),
        ('cloud-init', ['edit-cloud-init']),
        (
          'devices',
          [
            'add-device',
            'override:eth0',
            'drop:eth0',
            'edit:gpu0',
            'remove:gpu0',
          ],
        ),
      ];
      for (final (section, buttons) in bySection) {
        await _goSection(tester, section);
        for (final key in buttons) {
          expect(_enabled(tester, key), isTrue, reason: key);
        }
      }
      events.emit({
        'type': 'host.status',
        'host_id': 'h-a',
        'status': {'state': 'offline', 'last_seen': fiveMinutesAgo()},
      });
      await deliver(tester);
      await tester.pumpAndSettle();
      for (final (section, buttons) in bySection) {
        await _goSection(tester, section);
        for (final key in buttons) {
          expect(_enabled(tester, key), isFalse, reason: key);
        }
      }
    });

    testWidgets('says when what it shows is out of date', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub);
      hub.reply('GET', _editable, FakeReply.error(504, 'timeout', 'too slow'));
      events.emit({
        'type': 'instance.changed',
        'host_id': 'h-a',
        'name': 'web1',
      });
      await deliver(tester);
      await tester.pumpAndSettle();
      expect(
        find.text("Couldn't read the settings again: too slow"),
        findsOneWidget,
      );
      expect(find.text('the web server'), findsOneWidget);
      hub.reply('GET', _editable, FakeReply(200, _one()));
      await _tap(tester, 'read-settings');
      expect(find.textContaining("Couldn't"), findsNothing);
    });
  });

  group('a device of a profile', () {
    testWidgets('is marked and can be taken away', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub, section: 'devices');
      expect(find.text('from profile default'), findsOneWidget);
      expect(_key('override:eth0'), findsOneWidget);
      expect(find.text('Remove from this instance'), findsOneWidget);
      await _tap(tester, 'drop:eth0');
      expect(hub.sent('PUT', '$_web/devices/eth0'), isEmpty);
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PUT', '$_web/devices/eth0'), {
        'device': {'kind': 'removed'},
        'version': 'v1',
      });
      expect(hub.sent('GET', _editable), hasLength(1));
      await _end(tester, events);
      expect(hub.sent('GET', _editable), hasLength(2));
    });

    testWidgets('asks for a code when the hub does', (tester) async {
      final hub = _hub();
      hub.on(
        'PUT',
        '$_web/devices/eth0',
        (_) => hub.sent('POST', '/api/v1/auth/reauth').isEmpty
            ? FakeReply.error(403, 'reauth_required', 'a fresh code is needed')
            : _accepted,
      );
      final events = await _open(tester, hub, section: 'devices');
      await _tap(tester, 'drop:eth0');
      await _press(tester, 'confirm');
      await tester.enterText(_key('code'), '123456');
      await _press(tester, 'confirm-code');
      expect(hub.sent('PUT', '$_web/devices/eth0'), hasLength(2));
      await _end(tester, events);
    });

    testWidgets('is overridden from its own values', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub, section: 'devices');
      await _tap(tester, 'override:eth0');
      expect(find.text('Override eth0'), findsOneWidget);
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PUT', '$_web/devices/eth0'), {
        'device': {'kind': 'nic', 'managed': true, 'network': 'incusbr0'},
        'version': 'v1',
      });
      await _end(tester, events);
      expect(find.byType(AlertDialog), findsNothing);
    });

    testWidgets('taken away, it can be brought back', (tester) async {
      final hub = _hub(
        _one(
          devices: {
            'eth0': {'type': 'none'},
          },
        ),
      )..reply('DELETE', '$_web/devices/eth0', _accepted);
      final events = await _open(tester, hub, section: 'devices');
      await _tap(tester, 'restore:eth0');
      await _press(tester, 'confirm');
      expect(hub.sent('DELETE', '$_web/devices/eth0').single.query, {
        'version': 'v1',
      });
      await _end(tester, events);
    });
  });

  group('a device of its own', () {
    testWidgets('is removed after asking', (tester) async {
      final hub = _hub(
        _one(
          devices: {
            'gpu0': {'type': 'gpu'},
          },
        ),
      )..reply('DELETE', '$_web/devices/gpu0', _accepted);
      final events = await _open(tester, hub, section: 'devices');
      await _tap(tester, 'remove:gpu0');
      await _press(tester, 'confirm');
      expect(hub.sent('DELETE', '$_web/devices/gpu0').single.query, {
        'version': 'v1',
      });
      await _end(tester, events, failure: 'no such luck');
      expect(find.textContaining('no such luck'), findsOneWidget);
      expect(hub.sent('GET', _editable), hasLength(2));
    });

    testWidgets('a proxy inside the instance is no port forward', (
      tester,
    ) async {
      final inside = {
        'type': 'proxy',
        'bind': 'instance',
        'listen': 'tcp:127.0.0.1:80',
        'connect': 'tcp:192.0.2.1:80',
      };
      await _open(
        tester,
        _hub(_one(devices: {'in': inside})),
        section: 'devices',
      );
      expect(_key('edit:in'), findsNothing);
      expect(_key('remove:in'), findsOneWidget);
      expect(find.textContaining('proxy'), findsOneWidget);
    });

    testWidgets('is added, but not under a name that is taken', (tester) async {
      final hub = _hub()..reply('PUT', '$_web/devices/web', _accepted);
      final events = await _open(tester, hub, section: 'devices');
      await _tap(tester, 'add-device');
      await _tap(tester, 'add-port');
      await _type(tester, 'device-name', 'eth0');
      await _type(tester, 'device:listen', '8080');
      await _type(tester, 'device:connect', '80');
      await _tap(tester, 'confirm');
      expect(find.textContaining('already a device'), findsOneWidget);
      expect(hub.sent('PUT', '$_web/devices/eth0'), isEmpty);
      await _type(tester, 'device-name', 'web');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PUT', '$_web/devices/web'), {
        'device': {
          'connect_port': 80,
          'kind': 'port_forward',
          'listen_address': '0.0.0.0',
          'listen_port': 8080,
          'protocol': 'tcp',
        },
        'version': 'v1',
      });
      await _end(tester, events);
    });

    testWidgets('a network card is picked from the host', (tester) async {
      final hub = _hub()..reply('PUT', '$_web/devices/eth1', _accepted);
      final events = await _open(tester, hub, section: 'devices');
      await _tap(tester, 'add-device');
      await _tap(tester, 'add-nic');
      await _pick(tester, 'device:network', 'br0 (host bridge)');
      // Only a managed bridge gives a fixed address.
      expect(_key('device:ipv4'), findsNothing);
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PUT', '$_web/devices/eth1'), {
        'device': {'kind': 'nic', 'managed': false, 'network': 'br0'},
        'version': 'v1',
      });
      await _end(tester, events);
    });

    testWidgets('a network card is picked from its project', (tester) async {
      const networks = '/api/v1/hosts/h-a/networks';
      final hub = _hub();
      await _open(
        tester,
        hub,
        path: '/hosts/h-a/instances/web1?project=media&tab=config',
        section: 'devices',
      );
      await _tap(tester, 'add-device');
      await _tap(tester, 'add-nic');
      expect(hub.sent('GET', networks).last.query, {'project': 'media'});
    });

    testWidgets('a GPU that is picked by vendor says so', (tester) async {
      final hub = _hub(
        _one(
          devices: {
            'gpu0': {'type': 'gpu', 'vendorid': '10de'},
          },
          gpus: [('0000:01:00.0', 'Example GPU')],
        ),
      );
      await _open(tester, hub, section: 'devices');
      await _tap(tester, 'edit:gpu0');
      expect(find.textContaining('vendor'), findsWidgets);
      await _pick(tester, 'device:pci', 'Example GPU (0000:01:00.0)');
      expect(_enabled(tester, 'confirm'), isTrue);
    });

    testWidgets('a GPU picked by vendor is saved only once one is picked', (
      tester,
    ) async {
      final hub = _hub(
        _one(
          devices: {
            'gpu0': {'type': 'gpu', 'vendorid': '10de'},
          },
        ),
      )..reply('PUT', '$_web/devices/gpu0', _accepted);
      final events = await _open(tester, hub, section: 'devices');
      await _tap(tester, 'edit:gpu0');
      expect(find.text('All GPUs'), findsNothing);
      expect(_enabled(tester, 'confirm'), isFalse);
      await _pick(tester, 'device:pci', 'All GPUs');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PUT', '$_web/devices/gpu0'), {
        'device': {'kind': 'gpu'},
        'version': 'v1',
      });
      await _end(tester, events);
    });

    testWidgets('a built-in GPU is added by its name', (tester) async {
      final hub = _hub(_one(builtInGpus: [('msm_dpu', true)]))
        ..reply('PUT', '$_web/devices/gpu0', _accepted);
      final events = await _open(tester, hub, section: 'devices');
      await _tap(tester, 'add-device');
      await _tap(tester, 'add-gpu');
      expect(find.text('Built-in GPU (msm_dpu)'), findsOne);
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PUT', '$_web/devices/gpu0'), {
        'device': {'kind': 'gpu'},
        'version': 'v1',
      });
      await _end(tester, events);
    });

    testWidgets('a host without a GPU has none to add', (tester) async {
      await _open(
        tester,
        _hub(_one(builtInGpus: [('simple-framebuffer', false)])),
        section: 'devices',
      );
      await _tap(tester, 'add-device');
      await _tap(tester, 'add-gpu');
      expect(find.textContaining('No usable GPU'), findsOne);
      expect(find.textContaining('simple-framebuffer'), findsOne);
      expect(_enabled(tester, 'confirm'), isFalse);
    });

    testWidgets('a GPU of a profile picked by vendor is not widened unseen', (
      tester,
    ) async {
      final gpu = {'type': 'gpu', 'productid': '1234'};
      await _open(
        tester,
        _hub(_one(inherited: {'gpu0': ('default', gpu)})),
        section: 'devices',
      );
      await _tap(tester, 'override:gpu0');
      expect(_enabled(tester, 'confirm'), isFalse);
      await _pick(tester, 'device:pci', 'All GPUs');
      expect(_enabled(tester, 'confirm'), isTrue);
    });

    testWidgets('a volume is attached', (tester) async {
      final hub = _hub()..reply('POST', '$_web/volumes', _accepted);
      final events = await _open(tester, hub, section: 'devices');
      await _tap(tester, 'add-device');
      await _tap(tester, 'add-volume');
      await _pick(tester, 'attach-volume', 'default/data');
      await _type(tester, 'mount-path', '/data');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'POST', '$_web/volumes'), {
        'path': '/data',
        'pool': 'default',
        'volume': 'data',
      });
      await _end(tester, events, kind: 'volume.attach');
      expect(hub.sent('GET', _editable), hasLength(2));
    });

    testWidgets('a volume is detached', (tester) async {
      final volume = {
        'type': 'disk',
        'pool': 'default',
        'source': 'data',
        'path': '/data',
      };
      final hub = _hub(_one(devices: {'vol-0': volume}))
        ..reply('DELETE', '$_web/volumes/vol-0', _accepted);
      final events = await _open(tester, hub, section: 'devices');
      await _tap(tester, 'detach:vol-0');
      await _press(tester, 'confirm');
      expect(hub.sent('DELETE', '$_web/volumes/vol-0'), hasLength(1));
      await _end(tester, events, kind: 'volume.detach');
      expect(hub.sent('GET', _editable), hasLength(2));
    });

    testWidgets('the root disk only grows on a VM', (tester) async {
      final root = {
        'type': 'disk',
        'path': '/',
        'pool': 'default',
        'size': '20GiB',
      };
      final hub = _hub(_one(kind: 'vm', inherited: {'root': ('default', root)}))
        ..reply('PUT', '$_web/devices/root', _accepted);
      final events = await _open(tester, hub, section: 'resources');
      await _tap(tester, 'edit-root');
      await _type(tester, 'device:size', '10');
      expect(find.textContaining('only grows'), findsOneWidget);
      await _type(tester, 'device:size', '30');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PUT', '$_web/devices/root'), {
        'device': {'kind': 'root_disk', 'size_gib': 30},
        'version': 'v1',
      });
      await _end(tester, events);
    });
  });

  group('what is left alone', () {
    testWidgets('a disk of a profile stays its own without a new size', (
      tester,
    ) async {
      final root = {
        'type': 'disk',
        'path': '/',
        'pool': 'default',
        'size': '20GiB',
      };
      await _open(
        tester,
        _hub(_one(inherited: {'root': ('default', root)})),
        section: 'resources',
      );
      await _tap(tester, 'edit-root');
      expect(_enabled(tester, 'confirm'), isFalse);
      await _type(tester, 'device:size', '30');
      expect(_enabled(tester, 'confirm'), isTrue);
    });

    testWidgets('a profile that takes a device away has nothing to drop', (
      tester,
    ) async {
      await _open(
        tester,
        _hub(
          _one(
            inherited: {
              'eth0': ('lan', {'type': 'none'}),
            },
          ),
        ),
        section: 'devices',
      );
      expect(find.text('from profile lan'), findsOneWidget);
      expect(_key('drop:eth0'), findsNothing);
      expect(_key('override:eth0'), findsNothing);
    });

    testWidgets('a version that an update keeps', (tester) async {
      final hub = _hub()
        ..reply(
          'GET',
          _web,
          FakeReply(
            200,
            instanceDetail(instance('h-a', 'alpha', 'web1', previousOf: 'web')),
          ),
        );
      await _open(tester, hub);
      expect(find.textContaining('an update keeps'), findsOneWidget);
      expect(_enabled(tester, 'edit-general'), isFalse);
      expect(_enabled(tester, 'edit-yaml'), isFalse);
      await _goSection(tester, 'devices');
      expect(_enabled(tester, 'add-device'), isFalse);
    });
  });

  group('a settings form', () {
    testWidgets('sends what changed, and reads again', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub);
      await _tap(tester, 'edit-general');
      expect(_enabled(tester, 'confirm'), isFalse);
      await _type(tester, 'set:description', 'the new one');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PATCH', _settings), {
        'description': 'the new one',
        'version': 'v1',
      });
      hub.reply(
        'GET',
        _editable,
        FakeReply(200, _one(version: 'v2', description: 'the new one')),
      );
      await _end(tester, events);
      expect(find.byType(AlertDialog), findsNothing);
      expect(find.text('the new one'), findsOneWidget);
      // The next one is sent for what was read after the write.
      await _tap(tester, 'edit-general');
      await _type(tester, 'set:description', 'a third');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PATCH', _settings), {
        'description': 'a third',
        'version': 'v2',
      });
      await _end(tester, events);
    });

    testWidgets('of limits reads again after a save', (tester) async {
      final hub = _hub()
        ..reply(
          'GET',
          '/api/v1/hosts/h-a/projects/default/limits',
          const FakeReply(200, {
            'memory_mib': null,
            'cpus': null,
            'disk_gib': null,
            'kept_cpus': 0,
            'other_disk_mib': 0,
            'instances': [
              {
                'name': 'web1',
                'vm': false,
                'memory_mib': 1024,
                'cpus': null,
                'disk_gib': null,
              },
            ],
          }),
        )
        ..reply('PATCH', '$_web/limits', _accepted);
      final events = await _open(tester, hub, section: 'resources');
      await _tap(tester, 'instance-limits');
      await _type(tester, 'limit:web1/memory', '512');
      await _press(tester, 'confirm');
      expect(hub.sent('PATCH', '$_web/limits'), hasLength(1));
      await _end(tester, events, kind: 'instance.limits');
      expect(hub.sent('GET', _editable), hasLength(2));
    });

    testWidgets('asks for a code and sends again', (tester) async {
      final hub = _hub();
      hub.on(
        'PATCH',
        _settings,
        (_) => hub.sent('POST', '/api/v1/auth/reauth').isEmpty
            ? FakeReply.error(403, 'reauth_required', 'a fresh code is needed')
            : _accepted,
      );
      final events = await _open(tester, hub, section: 'security');
      await _tap(tester, 'edit-security');
      await _pick(tester, 'set:security.privileged', 'On');
      await _press(tester, 'confirm');
      await tester.enterText(_key('code'), '123456');
      await _press(tester, 'confirm-code');
      expect(hub.sent('PATCH', _settings), hasLength(2));
      expect(_sent(hub, 'PATCH', _settings), {
        'set': {'security.privileged': 'true'},
        'version': 'v1',
      });
      await _end(tester, events);
    });

    for (final (name, byJob) in [('409', false), ('a failed job', true)]) {
      testWidgets('after $name reads again and keeps what was typed', (
        tester,
      ) async {
        final hub = _hub();
        if (!byJob) {
          hub.reply(
            'PATCH',
            _settings,
            FakeReply.error(409, 'conflict', _changed),
          );
        }
        final events = await _open(tester, hub, section: 'boot');
        await _tap(tester, 'edit-boot');
        await _type(tester, 'set:boot.autostart.delay', '7');
        hub.reply(
          'GET',
          _editable,
          FakeReply(200, _one(version: 'v2', config: {})),
        );
        if (byJob) {
          await _press(tester, 'confirm');
          await _end(tester, events, failure: _changed);
        } else {
          await _tap(tester, 'confirm');
        }
        expect(find.textContaining('changed meanwhile'), findsWidgets);
        expect(hub.sent('GET', _editable), hasLength(2));
        hub.reply('PATCH', _settings, _accepted);
        await _press(tester, 'confirm');
        expect(_sent(hub, 'PATCH', _settings), {
          'set': {'boot.autostart.delay': '7'},
          'version': 'v2',
        });
        await _end(tester, events);
      });
    }

    testWidgets('sets and takes away variables', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub, section: 'environment');
      await _tap(tester, 'edit-environment');
      final dialog = find.byType(AlertDialog);
      expect(
        find.descendant(of: dialog, matching: find.text('hunter2')),
        findsNothing,
      );
      await _tap(tester, 'env.0.show');
      expect(
        find.descendant(of: dialog, matching: find.text('hunter2')),
        findsOneWidget,
      );
      await _tap(tester, 'env.0.remove');
      await _tap(tester, 'env-add');
      await _type(tester, 'env.0.key', 'TZ');
      await _type(tester, 'env.0.value', 'Etc/UTC');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PATCH', _settings), {
        'set': {'environment.TZ': 'Etc/UTC'},
        'unset': ['environment.DB_PASSWORD'],
        'version': 'v1',
      });
      await _end(tester, events);
    });

    testWidgets('says that cloud-init acts on the first start', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub, section: 'cloud-init');
      await _tap(tester, 'edit-cloud-init');
      expect(find.textContaining('first start'), findsOneWidget);
      await _type(tester, 'set:cloud-init.user-data', 'packages: [htop]');
      expect(find.textContaining('#cloud-config'), findsWidgets);
      await _tap(tester, 'confirm');
      expect(hub.sent('PATCH', _settings), isEmpty);
      await _type(
        tester,
        'set:cloud-init.user-data',
        '#cloud-config\npackages: [htop]\n',
      );
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PATCH', _settings), {
        'set': {'cloud-init.user-data': '#cloud-config\npackages: [htop]\n'},
        'version': 'v1',
      });
      await _end(tester, events);
    });
  });

  group('refused, a form', () {
    FakeReply refused() => FakeReply.error(409, 'conflict', _changed);
    testWidgets('shows the profiles that Save would replace', (tester) async {
      final hub = _hub()
        ..reply(
          'GET',
          '/api/v1/hosts/h-a/options',
          const FakeReply(200, {
            'pools': ['default'],
            'volumes': <Object>[],
            'vms': true,
            'profiles': ['default', 'lan', 'restricted'],
            'networks': ['incusbr0'],
          }),
        )
        ..reply('PATCH', _settings, refused());
      final events = await _open(tester, hub);
      await _tap(tester, 'edit-general');
      await _pick(tester, 'add-profile:default', 'lan');
      hub.reply(
        'GET',
        _editable,
        FakeReply(
          200,
          editable(version: 'v2', profiles: ['default', 'restricted']),
        ),
      );
      await _tap(tester, 'confirm');
      expect(find.text('Profiles: now default, restricted'), findsOneWidget);
      expect(_key('profile-remove:lan'), findsOneWidget);
      expect(hub.sent('PATCH', _settings), hasLength(1));
      hub.reply('PATCH', _settings, _accepted);
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PATCH', _settings), {
        'profiles': ['default', 'lan'],
        'version': 'v2',
      });
      await _end(tester, events);
    });

    testWidgets('names a variable changed meanwhile, not its value', (
      tester,
    ) async {
      final hub = _hub()..reply('PATCH', _settings, refused());
      await _open(tester, hub, section: 'environment');
      await _tap(tester, 'edit-environment');
      await _tap(tester, 'env.0.show');
      await _type(tester, 'env.0.value', 'mine');
      hub.reply(
        'GET',
        _editable,
        FakeReply(
          200,
          _one(version: 'v2', config: {'environment.DB_PASSWORD': 'theirs'}),
        ),
      );
      await _tap(tester, 'confirm');
      expect(find.text('DB_PASSWORD: changed meanwhile'), findsOneWidget);
      expect(find.textContaining('theirs'), findsNothing);
      expect(inDialog(find.text('mine')), findsOneWidget);
    });

    testWidgets('shows what a switch is now', (tester) async {
      final hub = _hub()..reply('PATCH', _settings, refused());
      await _open(tester, hub, section: 'boot');
      await _tap(tester, 'edit-boot');
      await _pick(tester, 'set:boot.autostart', 'Not set');
      await _type(tester, 'set:boot.autostart.delay', '7');
      hub.reply(
        'GET',
        _editable,
        FakeReply(
          200,
          _one(
            version: 'v2',
            config: {'boot.autostart': 'false', 'boot.autostart.delay': '9'},
          ),
        ),
      );
      await _tap(tester, 'confirm');
      expect(find.text('Autostart: now Off'), findsOneWidget);
      expect(find.text('Delay after it (s): now 9'), findsOneWidget);
    });

    testWidgets('of a device keeps what was typed and tells the clash', (
      tester,
    ) async {
      Map<String, Map<String, String>> proxy(int listen, int connect) => {
        'web': {
          'type': 'proxy',
          'listen': 'tcp:0.0.0.0:$listen',
          'connect': 'tcp:127.0.0.1:$connect',
        },
      };
      final hub = _hub(_one(devices: proxy(8080, 80)))
        ..reply('PUT', '$_web/devices/web', refused());
      final events = await _open(tester, hub, section: 'devices');
      await _tap(tester, 'edit:web');
      await _type(tester, 'device:listen', '9000');
      hub.reply(
        'GET',
        _editable,
        FakeReply(200, _one(version: 'v2', devices: proxy(9100, 81))),
      );
      await _tap(tester, 'confirm');
      expect(find.textContaining('changed meanwhile'), findsWidgets);
      expect(find.text('Host port: now 9100'), findsOneWidget);
      expect(inDialog(find.text('9000')), findsOneWidget);
      expect(inDialog(find.text('81')), findsOneWidget);
      hub.reply('PUT', '$_web/devices/web', _accepted);
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PUT', '$_web/devices/web'), {
        'device': {
          'connect_port': 81,
          'kind': 'port_forward',
          'listen_address': '0.0.0.0',
          'listen_port': 9000,
          'protocol': 'tcp',
        },
        'version': 'v2',
      });
      await _end(tester, events);
    });

    testWidgets('of a device takes the newer value of a field put back', (
      tester,
    ) async {
      Map<String, Map<String, String>> proxy(int listen) => {
        'web': {
          'type': 'proxy',
          'listen': 'tcp:0.0.0.0:$listen',
          'connect': 'tcp:127.0.0.1:80',
        },
      };
      final hub = _hub(_one(devices: proxy(8080)))
        ..reply('PUT', '$_web/devices/web', refused());
      final events = await _open(tester, hub, section: 'devices');
      await _tap(tester, 'edit:web');
      await _type(tester, 'device:listen', '9000');
      await _type(tester, 'device:listen', '8080');
      await _type(tester, 'device:connect', '82');
      hub.reply(
        'GET',
        _editable,
        FakeReply(200, _one(version: 'v2', devices: proxy(9100))),
      );
      await _tap(tester, 'confirm');
      expect(inDialog(find.text('9100')), findsOneWidget);
      expect(find.textContaining('Host port: now'), findsNothing);
      hub.reply('PUT', '$_web/devices/web', _accepted);
      await _press(tester, 'confirm');
      expect(
        (_sent(hub, 'PUT', '$_web/devices/web') as Map)['device'],
        containsPair('listen_port', 9100),
      );
      await _end(tester, events);
    });

    testWidgets('has nothing to save for a switch put back', (tester) async {
      // Written outside the app, not as the app writes it.
      final hub = _hub(_one(config: {'security.nesting': 'True'}));
      await _open(tester, hub, section: 'security');
      await _tap(tester, 'edit-security');
      await _pick(tester, 'set:security.nesting', 'Off');
      expect(_enabled(tester, 'confirm'), isTrue);
      await _pick(tester, 'set:security.nesting', 'On');
      expect(_enabled(tester, 'confirm'), isFalse);
    });
  });

  group('a variable named outside the app', () {
    const config = {
      'environment.bad name': 'x',
      'environment. spaced ': 'y',
      'environment.OK': '1',
    };

    testWidgets('leaves an untouched form untouched', (tester) async {
      await _open(tester, _hub(_one(config: config)), section: 'environment');
      await _tap(tester, 'edit-environment');
      expect(_enabled(tester, 'confirm'), isFalse);
    });

    testWidgets('does not hold up a change of another', (tester) async {
      final hub = _hub(_one(config: config));
      final events = await _open(tester, hub, section: 'environment');
      await _tap(tester, 'edit-environment');
      await _tap(tester, 'env-add');
      await _type(tester, 'env.3.key', 'also bad');
      await _type(tester, 'env.3.value', '2');
      await _tap(tester, 'confirm');
      expect(find.text('Not a variable name.'), findsOneWidget);
      await _type(tester, 'env.3.key', 'TZ');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PATCH', _settings), {
        'set': {'environment.TZ': '2'},
        'version': 'v1',
      });
      await _end(tester, events);
    });
  });

  group('without what can be edited', () {
    FakeHub hub(FakeReply read) => _hub()
      ..reply(
        'GET',
        _web,
        FakeReply(
          200,
          instanceDetail(
            instance('h-a', 'alpha', 'web1'),
            config: [
              {'key': 'environment.DB_PASSWORD', 'value': 'hunter2'},
              {'key': 'limits.memory', 'value': '384MB'},
            ],
            devices: [
              {
                'name': 'eth0',
                'props': [
                  {'key': 'network', 'value': 'incusbr0'},
                ],
              },
            ],
          ),
        ),
      )
      ..reply('GET', _editable, read);

    void expectReadOnly(String why) {
      expect(find.text('Editing is off: $why'), findsOneWidget);
      expect(find.text('384MB'), findsOneWidget);
      expect(find.text('incusbr0'), findsOneWidget);
      expect(find.textContaining('hunter2'), findsNothing);
      expect(_key('edit-general'), findsNothing);
      expect(_key('edit-yaml'), findsNothing);
    }

    testWidgets('an old agent still shows what is set', (tester) async {
      final fake = hub(
        FakeReply.error(409, 'agent_too_old', 'update incus-ui first'),
      );
      await _open(tester, fake);
      expectReadOnly('update incus-ui first');
      await _tap(tester, 'reveal:environment.DB_PASSWORD');
      expect(find.text('hunter2'), findsOneWidget);
      fake.reply('GET', _editable, FakeReply(200, _one()));
      await _tap(tester, 'read-settings');
      expect(_key('section-general'), findsOneWidget);
      expect(find.textContaining('Editing is off'), findsNothing);
    });

    testWidgets('an offline host still shows what was read', (tester) async {
      final events = await _open(
        tester,
        hub(FakeReply.error(409, 'host_offline', 'the host is offline')),
        path: '/hosts/h-a/instances/web1',
      );
      events.emit({
        'type': 'host.status',
        'host_id': 'h-a',
        'status': {'state': 'offline', 'last_seen': fiveMinutesAgo()},
      });
      await deliver(tester);
      await tester.pumpAndSettle();
      await tester.tap(find.widgetWithText(Tab, 'Config'));
      await tester.pumpAndSettle();
      expectReadOnly('the host is not online.');
      expect(_key('read-settings'), findsNothing);
    });
  });

  group('the YAML page', () {
    const page = '/hosts/h-a/instances/web1/yaml';

    testWidgets('is opened from the Config tab', (tester) async {
      await _open(tester, _hub());
      await _tap(tester, 'edit-yaml');
      expect(_location(tester), page);
      expect(find.textContaining('ephemeral: false'), findsOneWidget);
    });

    testWidgets('asks before changes are left', (tester) async {
      await _open(tester, _hub(), path: page);
      // Without changes, nothing is asked.
      await _tap(tester, 'back');
      expect(_location(tester), '/hosts/h-a/instances/web1?tab=config');
      await _tap(tester, 'edit-yaml');
      await _type(tester, 'yaml-text', '${_text}profiles: []\n');
      await _tap(tester, 'back');
      expect(find.text('Leave without saving?'), findsOneWidget);
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(_location(tester), page);
      expect(find.textContaining('profiles: []'), findsOneWidget);
      await tester.binding.handlePopRoute();
      await tester.pumpAndSettle();
      await _tap(tester, 'confirm');
      expect(_location(tester), '/hosts/h-a/instances/web1?tab=config');
    });

    testWidgets('keeps the text the hub refuses, with its line', (
      tester,
    ) async {
      final hub = _hub()
        ..reply(
          'PUT',
          _yaml,
          FakeReply.error(400, 'bad_request', 'line 3: not YAML'),
        );
      await _open(tester, hub, path: page);
      await _type(tester, 'yaml-text', '${_text}oops: [\n');
      await _tap(tester, 'save');
      expect(find.text("Couldn't save: line 3: not YAML"), findsOneWidget);
      expect(find.textContaining('oops: ['), findsOneWidget);
      expect(_sent(hub, 'PUT', _yaml), {
        'version': 'v1',
        'yaml': '${_text}oops: [\n',
      });
    });

    testWidgets('reads again after a save', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub, path: page);
      expect(_enabled(tester, 'save'), isFalse);
      await _type(tester, 'yaml-text', '${_text}config: {}\n');
      await _press(tester, 'save');
      hub.reply(
        'GET',
        _yaml,
        const FakeReply(200, {'version': 'v2', 'yaml': 'as stored\n'}),
      );
      await _end(tester, events);
      expect(find.text('as stored\n'), findsOneWidget);
      expect(find.text('Saved web1.'), findsOneWidget);
      expect(_enabled(tester, 'save'), isFalse);
    });

    testWidgets('asks for a code and saves', (tester) async {
      final hub = _hub();
      hub.on(
        'PUT',
        _yaml,
        (_) => hub.sent('POST', '/api/v1/auth/reauth').isEmpty
            ? FakeReply.error(403, 'reauth_required', 'a fresh code is needed')
            : _accepted,
      );
      final events = await _open(tester, hub, path: page);
      await _type(tester, 'yaml-text', 'mine\n');
      await _press(tester, 'save');
      await tester.enterText(_key('code'), '123456');
      await _press(tester, 'confirm-code');
      expect(_sent(hub, 'PUT', _yaml), {'version': 'v1', 'yaml': 'mine\n'});
      expect(hub.sent('PUT', _yaml), hasLength(2));
      await _end(tester, events);
    });

    testWidgets('says when it could not read a save back', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub, path: page);
      await _type(tester, 'yaml-text', 'mine\n');
      await _press(tester, 'save');
      hub.reply('GET', _yaml, FakeReply.error(504, 'timeout', 'too slow'));
      await _end(tester, events);
      expect(find.text("Couldn't read it again: too slow"), findsOneWidget);
      expect(find.text('mine\n'), findsOneWidget);
      expect(_key('read-again'), findsOneWidget);
    });

    for (final size in [wide, narrow]) {
      testWidgets('saves kept text over a change, shown beside it '
          '(${size.width})', (tester) async {
        final hub = _hub()
          ..reply('PUT', _yaml, FakeReply.error(409, 'conflict', _changed));
        final events = await _open(tester, hub, path: page, size: size);
        await _type(tester, 'yaml-text', 'mine\n');
        await _tap(tester, 'save');
        hub.reply(
          'GET',
          _yaml,
          const FakeReply(200, {'version': 'v2', 'yaml': 'theirs\n'}),
        );
        await _tap(tester, 'keep-text');
        expect(find.text('mine\n'), findsOneWidget);
        expect(find.text('theirs\n'), findsOneWidget);
        expect(find.textContaining("Couldn't"), findsNothing);
        expect(tester.takeException(), isNull);
        // Nothing is saved until Save is pressed again.
        expect(hub.sent('PUT', _yaml), hasLength(1));
        expect(_enabled(tester, 'save'), isTrue);

        hub.reply('PUT', _yaml, _accepted);
        await _press(tester, 'save');
        expect(_sent(hub, 'PUT', _yaml), {'version': 'v2', 'yaml': 'mine\n'});
        hub.reply(
          'GET',
          _yaml,
          const FakeReply(200, {'version': 'v3', 'yaml': 'mine\n'}),
        );
        await _end(tester, events);
        expect(_key('yaml-now'), findsNothing);
      });
    }

    testWidgets('drops what was there once the text is saved over it', (
      tester,
    ) async {
      final hub = _hub()
        ..reply('PUT', _yaml, FakeReply.error(409, 'conflict', _changed));
      final events = await _open(tester, hub, path: page);
      await _type(tester, 'yaml-text', 'mine\n');
      await _tap(tester, 'save');
      await _tap(tester, 'keep-text');
      await _type(tester, 'yaml-text', 'ours\n');
      hub.reply('PUT', _yaml, _accepted);
      await _press(tester, 'save');
      // Saved, but not read back: what it was before the save is no longer it.
      hub.reply('GET', _yaml, FakeReply.error(504, 'timeout', 'too slow'));
      await _end(tester, events);
      expect(find.text("Couldn't read it again: too slow"), findsOneWidget);
      expect(_key('yaml-now'), findsNothing);
    });

    testWidgets('drops what was there once that too is refused as changed', (
      tester,
    ) async {
      final hub = _hub()
        ..reply('PUT', _yaml, FakeReply.error(409, 'conflict', _changed));
      await _open(tester, hub, path: page);
      await _type(tester, 'yaml-text', 'mine\n');
      await _tap(tester, 'save');
      hub.reply(
        'GET',
        _yaml,
        const FakeReply(200, {'version': 'v2', 'yaml': 'theirs\n'}),
      );
      await _tap(tester, 'keep-text');
      expect(find.text('theirs\n'), findsOneWidget);
      // Changed once more: what stands beside the text is no longer it.
      await _tap(tester, 'save');
      expect(find.text("Couldn't save: $_changed"), findsOneWidget);
      expect(_key('yaml-now'), findsNothing);
      hub.reply(
        'GET',
        _yaml,
        const FakeReply(200, {'version': 'v3', 'yaml': 'newer\n'}),
      );
      await _tap(tester, 'keep-text');
      expect(find.text('newer\n'), findsOneWidget);
      expect(find.text('mine\n'), findsOneWidget);
    });

    testWidgets('offers to keep the text again when it cannot read', (
      tester,
    ) async {
      final hub = _hub()
        ..reply('PUT', _yaml, FakeReply.error(409, 'conflict', _changed));
      await _open(tester, hub, path: page);
      await _type(tester, 'yaml-text', 'mine\n');
      await _tap(tester, 'save');
      hub.reply('GET', _yaml, FakeReply.error(504, 'timeout', 'too slow'));
      await _tap(tester, 'keep-text');
      expect(find.text("Couldn't read it again: too slow"), findsOneWidget);
      expect(find.text('mine\n'), findsOneWidget);
      expect(_key('keep-text'), findsOneWidget);
      expect(_key('yaml-now'), findsNothing);
    });

    testWidgets('keeps the text when it was changed meanwhile', (tester) async {
      final hub = _hub()
        ..reply('PUT', _yaml, FakeReply.error(409, 'conflict', _changed));
      await _open(tester, hub, path: page);
      await _type(tester, 'yaml-text', 'mine\n');
      await _tap(tester, 'save');
      expect(find.text("Couldn't save: $_changed"), findsOneWidget);
      expect(find.text('mine\n'), findsOneWidget);
      hub.reply(
        'GET',
        _yaml,
        const FakeReply(200, {'version': 'v2', 'yaml': 'theirs\n'}),
      );
      await _tap(tester, 'read-again');
      await _tap(tester, 'confirm');
      expect(find.text('theirs\n'), findsOneWidget);
      expect(find.textContaining("Couldn't"), findsNothing);
    });
  });
}
