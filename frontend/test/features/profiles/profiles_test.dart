import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _list = '/api/v1/hosts/h-a/profiles';
const _web = '$_list/web';
const _page = '/hosts/h-a/profiles/web';
const _accepted = FakeReply(202, {'job_id': 'j1'});
const _changed = 'it was changed meanwhile; read it again';
const _busy = 'something else is being changed on this host; try again';
const _usersChanged =
    'the instances that use it changed, so nothing was saved; try again to '
    'see them';

/// The job's message when the agent gave up on Incus.
const _cutOff =
    'Incus did not answer within 30 s (the profile may have been saved, and '
    'some instances that use it may not have the change yet)';

/// The job's message when Incus saved the profile and then failed.
const _partly =
    'The following instances failed to update (profile change still saved):\n'
    ' - Project: default, Instance: web1: no room';

/// With a line for each of many instances.
final _manyFailed = [
  'The following instances failed to update (profile change still saved):',
  for (var i = 0; i < 40; i++) ' - Project: default, Instance: web$i: no room',
].join('\n');

const _text = 'description: web servers\nconfig: {}\ndevices: {}\n';

/// `web1` in `default` and `api` in `media`.
const _users = [('default', 'web1'), ('media', 'api')];

/// As the hub's digest: another one for other users.
String _digest(List<(String, String)> users) =>
    'seen:${users.map((u) => '${u.$1}/${u.$2}').join(',')}';

List<Map<String, Object?>> _usedBy(List<(String, String)> users) => [
  for (final (project, name) in users) {'project': project, 'name': name},
];

Map<String, Object?> _summary(
  String name, {
  String project = 'default',
  String description = '',
  List<String> devices = const [],
  List<(String, String)> users = const [],
}) => {
  'name': name,
  'project': project,
  'description': description,
  'devices': devices,
  'used_by': _usedBy(users),
};

Map<String, Object?> _detail({
  String version = 'v1',
  String description = 'web servers',
  Map<String, String> config = const {'limits.memory': '1GiB'},
  Map<String, Map<String, String>> devices = const {
    'eth0': {'type': 'nic', 'network': 'incusbr0'},
  },
  List<(String, String)> users = _users,
}) => {
  'editable': editable(
    version: version,
    kind: 'profile',
    description: description,
    profiles: const [],
    config: config,
    devices: devices,
  ),
  'used_by': _usedBy(users),
  'used_by_digest': _digest(users),
};

/// The profile `web` of `alpha`, which [users] have, beside `default`.
FakeHub _hub({
  List<(String, String)> users = _users,
  Map<String, Object?>? detail,
}) => signedInHub()
  ..reply(
    'GET',
    _list,
    FakeReply(200, [
      _summary('default', description: 'Default Incus profile'),
      _summary(
        'web',
        description: 'web servers',
        devices: ['eth0'],
        users: users,
      ),
    ]),
  )
  ..reply('GET', _web, FakeReply(200, detail ?? _detail(users: users)))
  ..reply(
    'GET',
    '$_list/default',
    FakeReply(200, _detail(config: const {}, users: const [])),
  )
  ..reply(
    'GET',
    '/api/v1/hosts/h-a/networks',
    FakeReply(200, [hostNetwork('incusbr0', ipv4: '192.0.2.1/24')]),
  )
  ..reply('POST', '/api/v1/auth/reauth', const FakeReply(204))
  ..reply('POST', _list, _accepted)
  ..reply('PATCH', '$_web/settings', _accepted)
  ..reply('PUT', '$_web/devices/eth0', _accepted)
  ..reply('DELETE', '$_web/devices/eth0', _accepted)
  ..reply(
    'GET',
    '$_web/yaml',
    const FakeReply(200, {'version': 'v1', 'yaml': _text}),
  )
  ..reply('PUT', '$_web/yaml', _accepted)
  ..reply('POST', '$_web/copy', _accepted)
  ..reply('POST', '$_web/rename', _accepted)
  ..reply('DELETE', _web, _accepted);

Finder _key(String key) => find.byKey(ValueKey(key));

Finder _inDialog(Finder finder) =>
    find.descendant(of: find.byType(AlertDialog), matching: finder);

Future<void> _tap(WidgetTester tester, String key) async {
  await tester.ensureVisible(_key(key).last);
  await tester.pumpAndSettle();
  await tester.tap(_key(key).last);
  await tester.pumpAndSettle();
}

/// The same while a job runs, whose bar never stands still.
Future<void> _press(WidgetTester tester, String key) async {
  await tester.ensureVisible(_key(key).last);
  await tester.pump();
  await tester.tap(_key(key).last);
  for (var i = 0; i < 4; i++) {
    await tester.pump(const Duration(milliseconds: 100));
  }
}

Future<void> _type(WidgetTester tester, String key, String text) async {
  await tester.ensureVisible(_key(key));
  await tester.enterText(_key(key), text);
  await tester.pump();
}

Future<void> _menu(WidgetTester tester, String item) async {
  await _tap(tester, 'profile-actions');
  await _tap(tester, item);
}

GoRouter _router(WidgetTester tester) =>
    GoRouter.of(tester.element(find.byType(Scaffold).first));

String _location(WidgetTester tester) =>
    _router(tester).routerDelegate.currentConfiguration.uri.toString();

Future<FakeEvents> _open(
  WidgetTester tester,
  FakeHub hub, {
  Size size = wide,
  String path = _page,
}) async {
  final events = FakeEvents();
  await pumpApp(tester, hub: hub, events: events, size: size);
  _router(tester).go(path);
  await tester.pumpAndSettle();
  return events;
}

Future<void> _end(
  WidgetTester tester,
  FakeEvents events, {
  String kind = 'profile.update',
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
      final PopupMenuItem<Object?> item => item.enabled,
      final other => throw StateError('$other'),
    };

Object? _sent(FakeHub hub, String method, String path) =>
    hub.sent(method, path).last.json;

/// Every request that changes something of a profile.
Iterable<RecordedRequest> _writes(FakeHub hub) =>
    hub.requests.where((r) => r.method != 'GET' && r.path.startsWith(_list));

/// Wants a fresh code for `method path`, once.
void _wantsCode(FakeHub hub, String method, String path) => hub.on(
  method,
  path,
  (_) => hub.sent('POST', '/api/v1/auth/reauth').isEmpty
      ? FakeReply.error(403, 'reauth_required', 'a fresh code is needed')
      : _accepted,
);

Future<void> _giveCode(WidgetTester tester) async {
  await tester.enterText(_key('code'), '123456');
  await _press(tester, 'confirm-code');
}

void main() {
  group('the list', () {
    for (final size in [wide, narrow]) {
      testWidgets('has the profiles of every online host (${size.width})', (
        tester,
      ) async {
        final hub = _hub()
          ..reply(
            'GET',
            '/api/v1/hosts',
            FakeReply(200, [...defaultHosts(), host('h-c', 'gamma')]),
          )
          ..reply(
            'GET',
            '/api/v1/hosts/h-c/profiles',
            FakeReply(200, [
              _summary('gpu', devices: ['gpu0', 'eth0']),
            ]),
          );
        await _open(tester, hub, path: '/profiles', size: size);
        expect(_key('profile:h-a/default/default'), findsOneWidget);
        expect(_key('profile:h-a/default/web'), findsOneWidget);
        expect(_key('profile:h-c/default/gpu'), findsOneWidget);
        expect(find.textContaining('Not shown: beta is offline'), findsOne);
        expect(find.text('gpu0, eth0'), findsOneWidget);
        expect(find.text('web1, media/api'), findsOneWidget);
        // Every project is `default`.
        expect(find.text('Project'), findsNothing);
        expect(hub.sent('GET', '/api/v1/hosts/h-b/profiles'), isEmpty);
        expect(tester.takeException(), isNull);
      });
    }

    testWidgets('has the project column once one is not default', (
      tester,
    ) async {
      final hub = _hub()
        ..reply(
          'GET',
          _list,
          FakeReply(200, [
            _summary('default'),
            _summary('default', project: 'media'),
          ]),
        );
      await _open(tester, hub, path: '/profiles');
      expect(find.text('Project'), findsOneWidget);
      expect(inRow(tester, 'profile:h-a/media/default', 'media'), findsOne);
    });

    for (final size in [wide, narrow]) {
      testWidgets('leads to a profile of another project (${size.width})', (
        tester,
      ) async {
        final hub = _hub()
          ..reply(
            'GET',
            _list,
            FakeReply(200, [_summary('web', project: 'media')]),
          );
        await _open(tester, hub, path: '/profiles', size: size);
        await _tap(tester, 'profile:h-a/media/web');
        expect(_location(tester), '$_page?project=media');
        expect(hub.sent('GET', _web).last.query, {'project': 'media'});
      });
    }

    testWidgets('opens a name the hub would not make', (tester) async {
      const odd = '$_list/web%20old';
      final hub = _hub()
        ..reply('GET', _list, FakeReply(200, [_summary('web old')]))
        ..reply('GET', odd, FakeReply(200, _detail(users: const [])))
        ..reply('PATCH', '$odd/settings', _accepted)
        ..reply('DELETE', odd, _accepted);
      final events = await _open(tester, hub, path: '/profiles');
      await _tap(tester, 'profile:h-a/default/web old');
      expect(find.text('web servers'), findsOneWidget);
      await _tap(tester, 'edit-general');
      await _type(tester, 'set:description', 'old ones');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PATCH', '$odd/settings'), {
        'description': 'old ones',
        'version': 'v1',
      });
      await _end(tester, events);
      await _menu(tester, 'delete-profile');
      await tester.enterText(_inDialog(find.byType(TextField)), 'web old');
      await tester.pump();
      await _press(tester, 'confirm');
      expect(hub.sent('DELETE', odd), hasLength(1));
      await _end(tester, events, kind: 'profile.delete');
    });

    testWidgets('reads again on profiles.changed and a profile job', (
      tester,
    ) async {
      final hub = _hub();
      final events = await _open(tester, hub, path: '/profiles');
      expect(hub.sent('GET', _list), hasLength(1));
      events.emit({'type': 'profiles.changed', 'host_id': 'h-a'});
      await deliver(tester);
      await tester.pumpAndSettle();
      expect(hub.sent('GET', _list), hasLength(2));
      await _end(tester, events, kind: 'profile.delete');
      expect(hub.sent('GET', _list), hasLength(3));
      // Of another host, or not about profiles.
      events.emit({'type': 'profiles.changed', 'host_id': 'h-b'});
      await _end(tester, events, kind: 'network.delete');
      expect(hub.sent('GET', _list), hasLength(3));
    });

    testWidgets('is reached from the sidebar', (tester) async {
      await _open(tester, _hub(), path: '/instances');
      await tester.tap(sidebarPage('Profiles'));
      await tester.pumpAndSettle();
      expect(_location(tester), '/profiles');
      await _tap(tester, 'profile:h-a/default/web');
      expect(sidebarSelected(tester), 4);
    });

    testWidgets('is reached from a host on a phone', (tester) async {
      await _open(tester, _hub(), path: '/hosts/h-a', size: narrow);
      await _tap(tester, 'to-profiles');
      expect(_location(tester), '/profiles?host=h-a');
      await _tap(tester, 'profile:h-a/default/web');
      await _tap(tester, 'back');
      expect(_location(tester), '/profiles?host=h-a');
    });
  });

  group('a profile page', () {
    for (final size in [wide, narrow]) {
      testWidgets('says what uses it and shows its sections (${size.width})', (
        tester,
      ) async {
        await _open(tester, _hub(), size: size);
        expect(find.text('Used by'), findsOneWidget);
        expect(_key('user:web1'), findsOneWidget);
        expect(_key('user:media/api'), findsOneWidget);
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
        expect(tester.takeException(), isNull);
      });
    }

    testWidgets('has no profiles, and both kinds of settings', (tester) async {
      await _open(tester, _hub());
      expect(find.text('Profiles'), findsOneWidget, reason: 'the sidebar');
      await _tap(tester, 'section-security');
      expect(find.text('Nesting'), findsOneWidget);
      expect(find.text('Privileged'), findsOneWidget);
      expect(find.text('Secure Boot'), findsOneWidget);
      await _tap(tester, 'section-resources');
      expect(_key('instance-limits'), findsNothing);
      await _tap(tester, 'section-general');
      await _tap(tester, 'edit-general');
      expect(_inDialog(find.text('Profiles')), findsNothing);
    });

    testWidgets('leaves volumes and the root disk to the YAML', (tester) async {
      final devices = {
        'root': {'type': 'disk', 'path': '/', 'pool': 'default'},
        'data': {
          'type': 'disk',
          'pool': 'default',
          'source': 'data',
          'path': '/data',
        },
        'none0': {'type': 'none'},
      };
      await _open(tester, _hub(detail: _detail(devices: devices)));
      await _tap(tester, 'section-resources');
      expect(_key('edit-root'), findsNothing);
      expect(find.text('The root disk is changed in YAML.'), findsOneWidget);
      await _tap(tester, 'section-devices');
      for (final name in ['root', 'data']) {
        expect(
          find.descendant(
            of: _key('device-row:$name'),
            matching: find.byType(TextButton),
          ),
          findsNothing,
          reason: name,
        );
      }
      expect(find.text('Takes away one of an earlier profile'), findsOne);
      expect(_key('remove:none0'), findsOneWidget);
      await _tap(tester, 'section-devices');
      await _tap(tester, 'add-device');
      expect(_key('add-volume'), findsNothing);
      expect(_key('add-folder'), findsOneWidget);
    });

    testWidgets('asks who uses it before a save, and Cancel sends nothing', (
      tester,
    ) async {
      final hub = _hub();
      final events = await _open(tester, hub);
      await _tap(tester, 'section-resources');
      await _tap(tester, 'edit-resources');
      await _type(tester, 'set:limits.memory', '2GiB');
      await _type(tester, 'set:limits.cpu', '2');
      await _tap(tester, 'confirm');
      expect(find.text('Save for 2 instances?'), findsOneWidget);
      expect(find.textContaining('web1\nmedia/api'), findsOneWidget);
      await tester.tap(find.widgetWithText(TextButton, 'Cancel').last);
      await tester.pumpAndSettle();
      expect(_writes(hub), isEmpty);
      // The form is as it was.
      expect(find.text('Edit resources'), findsOneWidget);
      expect(find.text('2GiB'), findsOneWidget);
      await _tap(tester, 'confirm');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PATCH', '$_web/settings'), {
        'set': {'limits.memory': '2GiB', 'limits.cpu': '2'},
        'version': 'v1',
      });
      await _end(tester, events);
      expect(find.text('Edit resources'), findsNothing);
    });

    testWidgets('asks by who uses it now, not when it was opened', (
      tester,
    ) async {
      final hub = _hub(users: const []);
      await _open(tester, hub);
      hub.reply('GET', _web, FakeReply(200, _detail()));
      await _tap(tester, 'edit-general');
      await _type(tester, 'set:description', 'other');
      await _tap(tester, 'confirm');
      expect(find.text('Save for 2 instances?'), findsOneWidget);
    });

    testWidgets('saves one that nothing uses without asking', (tester) async {
      final hub = _hub(users: const []);
      final events = await _open(tester, hub);
      expect(find.text('No instance uses it.'), findsOneWidget);
      await _tap(tester, 'section-resources');
      await _tap(tester, 'edit-resources');
      await _type(tester, 'set:limits.memory', '');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PATCH', '$_web/settings'), {
        'unset': ['limits.memory'],
        'version': 'v1',
      });
      await _end(tester, events);
    });

    testWidgets('asks nothing once the form is cancelled', (tester) async {
      final hub = _hub();
      await _open(tester, hub);
      await _tap(tester, 'edit-general');
      await _type(tester, 'set:description', 'mine');
      final answer = Completer<void>();
      hub.hold('GET', _web, answer.future);
      await tester.tap(_key('confirm'));
      await tester.pump();
      await tester.tap(find.text('Cancel'));
      await tester.pump();
      answer.complete();
      await tester.pumpAndSettle();
      expect(find.byType(AlertDialog), findsNothing);
      expect(_writes(hub), isEmpty);
    });

    testWidgets('sends nothing when it cannot read who uses it', (
      tester,
    ) async {
      final hub = _hub();
      await _open(tester, hub);
      await _tap(tester, 'edit-general');
      await _type(tester, 'set:description', 'mine');
      hub.reply('GET', _web, FakeReply.error(504, 'timeout', 'too slow'));
      await _tap(tester, 'confirm');
      expect(find.text('too slow'), findsOneWidget);
      expect(find.text('mine'), findsOneWidget);
      expect(_writes(hub), isEmpty);
    });

    for (final why in [_changed, _busy]) {
      testWidgets('keeps what was typed when refused: $why', (tester) async {
        final hub = _hub(users: const [])
          ..reply(
            'PATCH',
            '$_web/settings',
            FakeReply.error(409, 'conflict', why),
          );
        await _open(tester, hub);
        await _tap(tester, 'edit-general');
        await _type(tester, 'set:description', 'mine');
        await _tap(tester, 'confirm');
        expect(find.text(why), findsOneWidget);
        expect(find.text('mine'), findsOneWidget);
        expect(_enabled(tester, 'confirm'), isTrue);
      });
    }

    testWidgets('adds a device for the project of the profile', (tester) async {
      final hub = _hub(users: const [])
        ..reply('PUT', '$_web/devices/eth1', _accepted);
      final events = await _open(tester, hub, path: '$_page?project=media');
      await _tap(tester, 'section-devices');
      await _tap(tester, 'add-device');
      await _tap(tester, 'add-nic');
      expect(hub.sent('GET', '/api/v1/hosts/h-a/networks').last.query, {
        'project': 'media',
      });
      await _tap(tester, 'device:network');
      await tester.tap(find.text('incusbr0').last);
      await tester.pumpAndSettle();
      await _press(tester, 'confirm');
      expect(hub.sent('PUT', '$_web/devices/eth1').last.query, {
        'project': 'media',
        'used_by_digest': _digest(const []),
      });
      await _end(tester, events);
    });

    testWidgets('asks who uses it before a device is removed', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub);
      await _tap(tester, 'section-devices');
      await _tap(tester, 'remove:eth0');
      expect(find.text('Remove eth0?'), findsOneWidget);
      expect(find.textContaining('web1\nmedia/api'), findsOneWidget);
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(_writes(hub), isEmpty);
      await _tap(tester, 'section-devices');
      await _tap(tester, 'remove:eth0');
      await _press(tester, 'confirm');
      expect(hub.sent('DELETE', '$_web/devices/eth0').last.query, {
        'version': 'v1',
        'used_by_digest': _digest(_users),
      });
      await _end(tester, events);
    });

    testWidgets('asks for a code when a save reaches the host', (tester) async {
      final hub = _hub(users: const []);
      _wantsCode(hub, 'PATCH', '$_web/settings');
      final events = await _open(tester, hub);
      await _tap(tester, 'edit-general');
      await _type(tester, 'set:description', 'mine');
      await _press(tester, 'confirm');
      expect(find.text('This gives more access to the host.'), findsOneWidget);
      await _giveCode(tester);
      expect(hub.sent('PATCH', '$_web/settings'), hasLength(2));
      await _end(tester, events);
    });

    testWidgets('reads again on profiles.changed and a profile job', (
      tester,
    ) async {
      final hub = _hub();
      final events = await _open(tester, hub);
      hub.reply(
        'GET',
        _web,
        FakeReply(200, _detail(version: 'v2', description: 'changed')),
      );
      events.emit({'type': 'profiles.changed', 'host_id': 'h-a'});
      await deliver(tester);
      await tester.pumpAndSettle();
      expect(find.text('changed'), findsOneWidget);
      hub.reply(
        'GET',
        _web,
        FakeReply(200, _detail(version: 'v3', description: 'again')),
      );
      await _end(tester, events);
      expect(find.text('again'), findsOneWidget);
    });

    testWidgets('says when it is gone', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub);
      hub.reply(
        'GET',
        _web,
        FakeReply.error(404, 'not_found', 'no such profile'),
      );
      events.emit({'type': 'profiles.changed', 'host_id': 'h-a'});
      await deliver(tester);
      await tester.pumpAndSettle();
      expect(find.text('This profile no longer exists.'), findsOneWidget);
      expect(find.text('General'), findsNothing);
      expect(_key('profile-actions'), findsNothing);
    });

    testWidgets('is all off while its host is offline, and keeps what was '
        'read', (tester) async {
      final events = await _open(tester, _hub());
      events.emit({
        'type': 'host.status',
        'host_id': 'h-a',
        'status': {'state': 'offline', 'last_seen': fiveMinutesAgo()},
      });
      await deliver(tester);
      await tester.pumpAndSettle();
      expect(find.text('web servers'), findsOneWidget);
      expect(_key('user:web1'), findsOneWidget);
      for (final key in ['profile-actions', 'edit-general', 'edit-yaml']) {
        expect(_enabled(tester, key), isFalse, reason: key);
      }
      for (final (section, button) in [
        ('section-resources', 'edit-resources'),
        ('section-boot', 'edit-boot'),
        ('section-security', 'edit-security'),
        ('section-environment', 'edit-environment'),
        ('section-cloud-init', 'edit-cloud-init'),
      ]) {
        await _tap(tester, section);
        expect(_enabled(tester, button), isFalse, reason: button);
      }
      await _tap(tester, 'section-devices');
      expect(_enabled(tester, 'add-device'), isFalse, reason: 'add-device');
      expect(tester.widget<TextButton>(_key('edit:eth0')).onPressed, isNull);
      expect(tester.widget<TextButton>(_key('remove:eth0')).onPressed, isNull);
    });
  });

  group('the YAML page of a profile', () {
    testWidgets('is opened from the profile, and asks before a save', (
      tester,
    ) async {
      final hub = _hub();
      final events = await _open(tester, hub);
      await _tap(tester, 'edit-yaml');
      expect(_location(tester), '$_page/yaml');
      expect(sidebarSelected(tester), 4);
      await _type(tester, 'yaml-text', 'mine\n');
      await _tap(tester, 'save');
      expect(find.text('Save for 2 instances?'), findsOneWidget);
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(_writes(hub), isEmpty);
      expect(find.text('mine\n'), findsOneWidget);
      expect(_enabled(tester, 'save'), isTrue);
      await _tap(tester, 'save');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'PUT', '$_web/yaml'), {
        'version': 'v1',
        'yaml': 'mine\n',
      });
      await _end(tester, events);
      expect(find.text('Saved web.'), findsOneWidget);
      await _tap(tester, 'back');
      expect(_location(tester), _page);
    });

    testWidgets('keeps the text when the host is busy', (tester) async {
      final hub = _hub(users: const [])
        ..reply('PUT', '$_web/yaml', FakeReply.error(409, 'conflict', _busy));
      await _open(tester, hub, path: '$_page/yaml');
      await _type(tester, 'yaml-text', 'mine\n');
      await _tap(tester, 'save');
      expect(find.text("Couldn't save: $_busy"), findsOneWidget);
      expect(find.text('mine\n'), findsOneWidget);
      expect(_enabled(tester, 'save'), isTrue);
    });
  });

  group('a change that some instances could not take', () {
    /// Never "Couldn't save" or "Couldn't remove": the profile is saved.
    void expectNoDenial() =>
        expect(find.textContaining("Couldn't"), findsNothing);

    testWidgets('keeps the settings form, with nothing left to save', (
      tester,
    ) async {
      final hub = _hub();
      final events = await _open(tester, hub);
      await _tap(tester, 'edit-general');
      await _type(tester, 'set:description', 'mine');
      await _tap(tester, 'confirm');
      await _press(tester, 'confirm');
      hub.reply(
        'GET',
        _web,
        FakeReply(200, _detail(version: 'v2', description: 'mine')),
      );
      await _end(tester, events, failure: _partly);
      expect(_inDialog(find.text(_partly)), findsOneWidget);
      expect(_inDialog(find.text('mine')), findsOneWidget);
      expect(_enabled(tester, 'confirm'), isFalse);
      expectNoDenial();
    });

    testWidgets('keeps the form of a device, with nothing left to save', (
      tester,
    ) async {
      const mac = '00:16:3e:00:00:01';
      final hub = _hub();
      final events = await _open(tester, hub);
      await _tap(tester, 'section-devices');
      await _tap(tester, 'edit:eth0');
      await _type(tester, 'device:mac', mac);
      await _tap(tester, 'confirm');
      await _press(tester, 'confirm');
      hub.reply(
        'GET',
        _web,
        FakeReply(
          200,
          _detail(
            version: 'v2',
            devices: {
              'eth0': {'type': 'nic', 'network': 'incusbr0', 'hwaddr': mac},
            },
          ),
        ),
      );
      await _end(tester, events, failure: _partly);
      expect(_inDialog(find.text(_partly)), findsOneWidget);
      expect(_inDialog(find.text(mac)), findsOneWidget);
      expect(_enabled(tester, 'confirm'), isFalse);
      expectNoDenial();
    });

    testWidgets('closes the form of a new device, which is there', (
      tester,
    ) async {
      final hub = _hub()..reply('PUT', '$_web/devices/eth1', _accepted);
      final events = await _open(tester, hub);
      await _tap(tester, 'section-devices');
      await _tap(tester, 'add-device');
      await _tap(tester, 'add-nic');
      await _tap(tester, 'device:network');
      await tester.tap(find.text('incusbr0').last);
      await tester.pumpAndSettle();
      await _tap(tester, 'confirm');
      await _press(tester, 'confirm');
      hub.reply(
        'GET',
        _web,
        FakeReply(
          200,
          _detail(
            version: 'v2',
            devices: {
              'eth0': {'type': 'nic', 'network': 'incusbr0'},
              'eth1': {'type': 'nic', 'network': 'incusbr0'},
            },
          ),
        ),
      );
      await _end(tester, events, failure: _partly);
      expect(find.byType(AlertDialog), findsNothing);
      expect(find.textContaining('already a device'), findsNothing);
      expect(
        find.descendant(
          of: find.byType(SnackBar),
          matching: find.text(_partly),
        ),
        findsOneWidget,
      );
      expect(_key('device-row:eth1'), findsOneWidget);
      expectNoDenial();
    });

    testWidgets('does not say that a removed device could not be', (
      tester,
    ) async {
      final hub = _hub(users: const []);
      final events = await _open(tester, hub);
      await _tap(tester, 'section-devices');
      await _tap(tester, 'remove:eth0');
      await _press(tester, 'confirm');
      hub.reply(
        'GET',
        _web,
        FakeReply(200, _detail(version: 'v2', devices: {}, users: const [])),
      );
      await _end(tester, events, failure: _partly);
      expect(find.text(_partly), findsOneWidget);
      expectNoDenial();
    });

    testWidgets('has its YAML read again, and nothing left to save', (
      tester,
    ) async {
      final hub = _hub(users: const []);
      final events = await _open(tester, hub, path: '$_page/yaml');
      await _type(tester, 'yaml-text', 'mine\n');
      await _press(tester, 'save');
      hub.reply(
        'GET',
        '$_web/yaml',
        const FakeReply(200, {'version': 'v2', 'yaml': 'as saved\n'}),
      );
      await _end(tester, events, failure: _partly);
      expect(find.text(_partly), findsOneWidget);
      expect(find.text('as saved\n'), findsOneWidget);
      expect(_enabled(tester, 'save'), isFalse);
      expect(_key('keep-text'), findsNothing);
      expectNoDenial();
      // Nothing is lost by leaving.
      await _tap(tester, 'back');
      expect(find.text('Leave without saving?'), findsNothing);
      expect(_location(tester), _page);
    });

    testWidgets('says both when its YAML cannot be read again', (tester) async {
      final hub = _hub(users: const []);
      final events = await _open(tester, hub, path: '$_page/yaml');
      await _type(tester, 'yaml-text', 'mine\n');
      await _press(tester, 'save');
      hub.reply(
        'GET',
        '$_web/yaml',
        FakeReply.error(504, 'timeout', 'too slow'),
      );
      await _end(tester, events, failure: _partly);
      expect(
        find.text("$_partly\n\nCouldn't read it again: too slow"),
        findsOneWidget,
      );
      expect(find.textContaining("Couldn't save"), findsNothing);
      expect(_key('read-again'), findsOneWidget);
      expect(find.text('mine\n'), findsOneWidget);
      // It is saved, so leaving loses nothing.
      await _tap(tester, 'back');
      expect(_location(tester), _page);
    });

    testWidgets('says it also after the YAML page was left', (tester) async {
      final hub = _hub(users: const []);
      final events = await _open(tester, hub, path: '$_page/yaml');
      await _type(tester, 'yaml-text', 'mine\n');
      await _press(tester, 'save');
      _router(tester).go('/profiles');
      await tester.pump(const Duration(milliseconds: 500));
      await _press(tester, 'confirm');
      expect(_location(tester), '/profiles');
      await _end(tester, events, failure: _partly);
      expect(find.text('web: $_partly'), findsOneWidget);
      expectNoDenial();
    });

    testWidgets('keeps a long message of the YAML page low on a phone', (
      tester,
    ) async {
      final hub = _hub(users: const []);
      final events = await _open(
        tester,
        hub,
        path: '$_page/yaml',
        size: narrow,
      );
      await _type(tester, 'yaml-text', 'mine\n');
      await _press(tester, 'save');
      await _end(tester, events, failure: _manyFailed);
      expect(tester.takeException(), isNull);
      final box = find.ancestor(
        of: find.text(_manyFailed),
        matching: find.byType(SingleChildScrollView),
      );
      expect(tester.getSize(box.first).height, lessThanOrEqualTo(160));
      expect(tester.getSize(_key('yaml-text')).height, greaterThan(300));
    });

    testWidgets('keeps a long message below the pages low on a phone', (
      tester,
    ) async {
      final hub = _hub(users: const []);
      final events = await _open(tester, hub, size: narrow);
      await _tap(tester, 'section-devices');
      await _tap(tester, 'remove:eth0');
      await _press(tester, 'confirm');
      await _end(tester, events, failure: _manyFailed);
      expect(tester.takeException(), isNull);
      expect(find.text(_manyFailed), findsOneWidget);
      expect(tester.getSize(find.byType(SnackBar)).height, lessThan(250));
    });
  });

  group('who the person saw that a save changes', () {
    /// `db` got the profile besides [_users].
    const more = [..._users, ('default', 'db')];

    void nowUsedByMore(FakeHub hub) => hub
      ..reply('GET', _web, FakeReply(200, _detail(users: more)))
      ..reply('GET', _list, FakeReply(200, [_summary('web', users: more)]));

    String? digestSent(FakeHub hub, String method, String path) =>
        hub.sent(method, path).last.query['used_by_digest'] as String?;

    testWidgets('goes with a settings form, and after the code', (
      tester,
    ) async {
      final hub = _hub();
      _wantsCode(hub, 'PATCH', '$_web/settings');
      final events = await _open(tester, hub);
      await _tap(tester, 'edit-general');
      await _type(tester, 'set:description', 'mine');
      await _tap(tester, 'confirm');
      // What is read from here on wasn't asked about.
      nowUsedByMore(hub);
      await _press(tester, 'confirm');
      await _giveCode(tester);
      expect(
        [
          for (final r in hub.sent('PATCH', '$_web/settings'))
            r.query['used_by_digest'],
        ],
        [_digest(_users), _digest(_users)],
      );
      await _end(tester, events);
    });

    testWidgets('goes with a device form', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub);
      await _tap(tester, 'section-devices');
      await _tap(tester, 'edit:eth0');
      await _type(tester, 'device:mac', '00:16:3e:00:00:01');
      await _tap(tester, 'confirm');
      nowUsedByMore(hub);
      await _press(tester, 'confirm');
      expect(digestSent(hub, 'PUT', '$_web/devices/eth0'), _digest(_users));
      await _end(tester, events);
    });

    testWidgets('goes with a removal', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub);
      await _tap(tester, 'section-devices');
      await _tap(tester, 'remove:eth0');
      nowUsedByMore(hub);
      await _press(tester, 'confirm');
      expect(digestSent(hub, 'DELETE', '$_web/devices/eth0'), _digest(_users));
      await _end(tester, events);
    });

    testWidgets('goes with the YAML', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub, path: '$_page/yaml');
      await _type(tester, 'yaml-text', 'mine\n');
      await _tap(tester, 'save');
      nowUsedByMore(hub);
      await _press(tester, 'confirm');
      expect(digestSent(hub, 'PUT', '$_web/yaml'), _digest(_users));
      await _end(tester, events);
    });

    testWidgets('is asked again once a save is refused for it', (tester) async {
      final hub = _hub()
        ..reply(
          'PATCH',
          '$_web/settings',
          FakeReply.error(409, 'conflict', _usersChanged),
        );
      final events = await _open(tester, hub);
      await _tap(tester, 'edit-general');
      await _type(tester, 'set:description', 'mine');
      await _tap(tester, 'confirm');
      nowUsedByMore(hub);
      await _press(tester, 'confirm');
      await tester.pumpAndSettle();
      expect(find.text(_usersChanged), findsOneWidget);
      expect(find.text('mine'), findsOneWidget);
      // The page behind says it too.
      expect(_key('user:db'), findsOneWidget);
      hub.reply('PATCH', '$_web/settings', _accepted);
      await _tap(tester, 'confirm');
      expect(find.text('Save for 3 instances?'), findsOneWidget);
      expect(find.textContaining('web1\nmedia/api\ndb'), findsOneWidget);
      await _press(tester, 'confirm');
      expect(digestSent(hub, 'PATCH', '$_web/settings'), _digest(more));
      await _end(tester, events);
    });

    testWidgets('keeps the YAML of a save refused for it', (tester) async {
      final hub = _hub()
        ..reply(
          'PUT',
          '$_web/yaml',
          FakeReply.error(409, 'conflict', _usersChanged),
        );
      final events = await _open(tester, hub, path: '$_page/yaml');
      await _type(tester, 'yaml-text', 'mine\n');
      await _tap(tester, 'save');
      nowUsedByMore(hub);
      await _press(tester, 'confirm');
      await tester.pumpAndSettle();
      expect(find.text("Couldn't save: $_usersChanged"), findsOneWidget);
      expect(find.text('mine\n'), findsOneWidget);
      hub.reply('PUT', '$_web/yaml', _accepted);
      await _tap(tester, 'save');
      expect(find.text('Save for 3 instances?'), findsOneWidget);
      await _press(tester, 'confirm');
      expect(digestSent(hub, 'PUT', '$_web/yaml'), _digest(more));
      await _end(tester, events);
    });
  });

  group('a save that was cut off, which may or may not be saved', () {
    Future<FakeEvents> cutOff(
      WidgetTester tester,
      FakeHub hub,
      FakeReply read,
    ) async {
      final events = await _open(tester, hub, path: '$_page/yaml');
      await _type(tester, 'yaml-text', 'mine\n');
      await _press(tester, 'save');
      hub.reply('GET', '$_web/yaml', read);
      await _end(tester, events, failure: _cutOff);
      return events;
    }

    testWidgets('keeps the typed YAML, beside what it is now', (tester) async {
      final hub = _hub(users: const []);
      final events = await cutOff(
        tester,
        hub,
        const FakeReply(200, {'version': 'v2', 'yaml': 'as before\n'}),
      );
      expect(find.text(_cutOff), findsOneWidget);
      expect(find.text('mine\n'), findsOneWidget);
      expect(
        tester.widget<SelectableText>(_key('yaml-now')).data,
        'as before\n',
      );
      expect(find.textContaining("Couldn't"), findsNothing);
      // For the version that is there now.
      await _press(tester, 'save');
      expect(_sent(hub, 'PUT', '$_web/yaml'), {
        'version': 'v2',
        'yaml': 'mine\n',
      });
      await _end(tester, events);
    });

    testWidgets('keeps the YAML as unsaved when it cannot be read', (
      tester,
    ) async {
      await cutOff(
        tester,
        _hub(users: const []),
        FakeReply.error(504, 'timeout', 'too slow'),
      );
      expect(
        find.text("$_cutOff\n\nCouldn't read it again: too slow"),
        findsOneWidget,
      );
      expect(find.text('mine\n'), findsOneWidget);
      expect(_enabled(tester, 'save'), isTrue);
      await _tap(tester, 'back');
      expect(find.text('Leave without saving?'), findsOneWidget);
    });

    testWidgets('drops what it showed before when the next one cannot be '
        'read', (tester) async {
      final hub = _hub(users: const []);
      final events = await cutOff(
        tester,
        hub,
        const FakeReply(200, {'version': 'v2', 'yaml': 'as before\n'}),
      );
      expect(_key('yaml-now'), findsOneWidget);
      await _press(tester, 'save');
      hub.reply(
        'GET',
        '$_web/yaml',
        FakeReply.error(504, 'timeout', 'too slow'),
      );
      await _end(tester, events, failure: _cutOff);
      expect(_key('yaml-now'), findsNothing);
      expect(find.text('mine\n'), findsOneWidget);
    });

    testWidgets('keeps the form of a new device', (tester) async {
      final hub = _hub()..reply('PUT', '$_web/devices/eth1', _accepted);
      final events = await _open(tester, hub);
      await _tap(tester, 'section-devices');
      await _tap(tester, 'add-device');
      await _tap(tester, 'add-nic');
      await _tap(tester, 'device:network');
      await tester.tap(find.text('incusbr0').last);
      await tester.pumpAndSettle();
      await _tap(tester, 'confirm');
      await _press(tester, 'confirm');
      await _end(tester, events, failure: _cutOff);
      expect(_inDialog(find.text(_cutOff)), findsOneWidget);
      expect(_enabled(tester, 'confirm'), isTrue);
    });

    testWidgets('does not say that a device could not be removed', (
      tester,
    ) async {
      final events = await _open(tester, _hub(users: const []));
      await _tap(tester, 'section-devices');
      await _tap(tester, 'remove:eth0');
      await _press(tester, 'confirm');
      await _end(tester, events, failure: _cutOff);
      expect(find.text(_cutOff), findsOneWidget);
      expect(find.textContaining("Couldn't"), findsNothing);
    });
  });

  group('left while who uses it is read', () {
    testWidgets('a cancelled form sends nothing, also with no users', (
      tester,
    ) async {
      final hub = _hub(users: const []);
      await _open(tester, hub);
      await _tap(tester, 'edit-general');
      await _type(tester, 'set:description', 'mine');
      final answer = Completer<void>();
      hub.hold('GET', _web, answer.future);
      await tester.tap(_key('confirm'));
      await tester.pump();
      await tester.tap(find.text('Cancel'));
      await tester.pump();
      answer.complete();
      await tester.pumpAndSettle();
      expect(find.byType(AlertDialog), findsNothing);
      expect(_writes(hub), isEmpty);
    });

    testWidgets('a removal is not asked about over another page', (
      tester,
    ) async {
      final hub = _hub();
      await _open(tester, hub);
      final answer = Completer<void>();
      hub.hold('GET', _web, answer.future);
      await _tap(tester, 'section-devices');
      await _press(tester, 'remove:eth0');
      await _press(tester, 'edit-yaml');
      expect(_location(tester), '$_page/yaml');
      answer.complete();
      await tester.pumpAndSettle();
      expect(find.byType(AlertDialog), findsNothing);
      expect(_writes(hub), isEmpty);
    });
  });

  group('the menu', () {
    testWidgets('of default has no Rename or Delete', (tester) async {
      await _open(tester, _hub(), path: '/hosts/h-a/profiles/default');
      await _tap(tester, 'profile-actions');
      expect(_key('copy-profile'), findsOneWidget);
      expect(_key('rename-profile'), findsNothing);
      expect(_key('delete-profile'), findsNothing);
    });

    testWidgets('keeps a used profile from being deleted', (tester) async {
      await _open(tester, _hub());
      await _tap(tester, 'profile-actions');
      expect(_enabled(tester, 'delete-profile'), isFalse);
      expect(find.text('Used by web1, media/api'), findsOneWidget);
    });

    testWidgets('deletes one once its name is typed', (tester) async {
      final hub = _hub(users: const []);
      final events = await _open(tester, hub);
      await _menu(tester, 'delete-profile');
      expect(_enabled(tester, 'confirm'), isFalse);
      await tester.enterText(_inDialog(find.byType(TextField)), 'we');
      await tester.pump();
      expect(_enabled(tester, 'confirm'), isFalse);
      await tester.enterText(_inDialog(find.byType(TextField)), 'web');
      await tester.pump();
      await _press(tester, 'confirm');
      expect(hub.sent('DELETE', _web), hasLength(1));
      await _end(tester, events, kind: 'profile.delete');
      expect(_location(tester), '/profiles?host=h-a');
    });

    testWidgets('asks for a code to delete one that sets something', (
      tester,
    ) async {
      final hub = _hub(users: const []);
      _wantsCode(hub, 'DELETE', _web);
      final events = await _open(tester, hub);
      await _menu(tester, 'delete-profile');
      await tester.enterText(_inDialog(find.byType(TextField)), 'web');
      await tester.pump();
      await _press(tester, 'confirm');
      await _giveCode(tester);
      expect(hub.sent('DELETE', _web), hasLength(2));
      await _end(tester, events, kind: 'profile.delete');
      expect(_location(tester), '/profiles?host=h-a');
    });

    testWidgets('renames it, with a code, and goes to the new name', (
      tester,
    ) async {
      final hub = _hub()..reply('GET', '$_list/www', FakeReply(200, _detail()));
      _wantsCode(hub, 'POST', '$_web/rename');
      final events = await _open(tester, hub);
      await _menu(tester, 'rename-profile');
      await _type(tester, 'profile-name', 'www');
      await _press(tester, 'confirm');
      await _giveCode(tester);
      expect(_sent(hub, 'POST', '$_web/rename'), {'name': 'www'});
      await _end(tester, events, kind: 'profile.rename');
      expect(_location(tester), '/hosts/h-a/profiles/www');
    });

    testWidgets('copies it within its project, and shows the copy', (
      tester,
    ) async {
      final hub = _hub()
        ..reply('GET', '$_list/web2', FakeReply(200, _detail()));
      final events = await _open(tester, hub, path: '$_page?project=media');
      await _menu(tester, 'copy-profile');
      await _type(tester, 'profile-name', 'web2');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'POST', '$_web/copy'), {'name': 'web2'});
      expect(hub.sent('POST', '$_web/copy').last.query, {'project': 'media'});
      await _end(tester, events, kind: 'profile.create');
      expect(_location(tester), '/hosts/h-a/profiles/web2?project=media');
    });
  });

  group('creating a profile', () {
    testWidgets('offers only projects with profiles of their own', (
      tester,
    ) async {
      final hub = _hub()
        ..reply(
          'GET',
          _list,
          FakeReply(200, [
            _summary('default'),
            _summary('default', project: 'lab'),
          ]),
        )
        ..reply(
          'GET',
          '/api/v1/hosts/h-a/projects',
          FakeReply(200, [
            hostProject('default'),
            hostProject('lab', separate: true),
            // Separate, but not in what it has of profiles.
            hostProject('media', separate: true),
          ]),
        )
        ..reply('GET', '$_list/db', FakeReply(200, _detail()));
      final events = await _open(tester, hub, path: '/profiles');
      await _tap(tester, 'create-profile');
      await _tap(tester, 'profile-project');
      expect(find.text('media'), findsNothing);
      await tester.tap(find.text('lab').last);
      await tester.pumpAndSettle();
      await _type(tester, 'profile-name', ' db ');
      await _type(tester, 'profile-description', 'databases');
      await _press(tester, 'confirm');
      expect(_sent(hub, 'POST', _list), {
        'name': 'db',
        'description': 'databases',
      });
      expect(hub.sent('POST', _list).last.query, {'project': 'lab'});
      await _end(tester, events, kind: 'profile.create');
      expect(_location(tester), '/hosts/h-a/profiles/db?project=lab');
    });

    testWidgets('forgets the project when another host is picked', (
      tester,
    ) async {
      final hub = _hub()
        ..reply(
          'GET',
          '/api/v1/hosts',
          FakeReply(200, [...defaultHosts(), host('h-c', 'gamma')]),
        )
        ..reply(
          'GET',
          _list,
          FakeReply(200, [_summary('default', project: 'lab')]),
        )
        ..reply(
          'GET',
          '/api/v1/hosts/h-c/profiles',
          FakeReply(200, [
            _summary('default'),
            _summary('default', project: 'media'),
          ]),
        )
        ..reply('POST', '/api/v1/hosts/h-c/profiles', _accepted);
      final events = await _open(tester, hub, path: '/profiles');
      await _tap(tester, 'create-profile');
      await _tap(tester, 'profile-project');
      await tester.tap(find.text('lab').last);
      await tester.pumpAndSettle();
      await _type(tester, 'profile-name', 'db');
      await _tap(tester, 'profile-host');
      await tester.tap(find.text('gamma').last);
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      expect(_inDialog(find.text('lab')), findsNothing);
      await _press(tester, 'confirm');
      final sent = hub.sent('POST', '/api/v1/hosts/h-c/profiles').single;
      expect(sent.query, isEmpty);
      expect(sent.json, {'name': 'db'});
      // Closed while it runs, and elsewhere by the time it is done.
      await tester.tap(find.text('Close'));
      await tester.pump(const Duration(seconds: 1));
      _router(tester).go('/hosts');
      await tester.pump(const Duration(seconds: 1));
      await _end(tester, events, kind: 'profile.create');
      expect(_location(tester), '/hosts');
    });

    testWidgets('shows why the hub refuses a name', (tester) async {
      const why =
          "name: 1 to 63 letters, digits, '-', '_' or '.', starting and ending "
          'with a letter or digit';
      final hub = _hub()
        ..reply('POST', _list, FakeReply.error(400, 'bad_request', why));
      await _open(tester, hub, path: '/profiles');
      await _tap(tester, 'create-profile');
      // Only one project: none to pick.
      expect(_key('profile-project'), findsNothing);
      expect(_enabled(tester, 'confirm'), isFalse);
      await _type(tester, 'profile-name', '-db');
      await _tap(tester, 'confirm');
      expect(find.text(why), findsOneWidget);
      expect(find.text('-db'), findsOneWidget);
    });
  });
}
