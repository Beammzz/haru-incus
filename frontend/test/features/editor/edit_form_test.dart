import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/api/incus_ui_api.dart';
import 'package:incusui/features/editor/data/edit_form.dart';

import '../../support/harness.dart';

Editable _read({
  String version = 'v1',
  String description = 'the web server',
  Map<String, String> config = const {},
  Map<String, Map<String, String>> devices = const {},
  Map<String, (String, Map<String, String>)> inherited = const {},
}) => Editable.fromJson(
  editable(
    version: version,
    description: description,
    config: config,
    devices: devices,
    inherited: inherited,
  ),
);

/// The request for [fields] of a device, as the hub gets it.
Object? _spec(DeviceKind kind, Map<String, String> fields) =>
    deviceSpec(kind, fields).toJson();

void main() {
  group('settingsDiff', () {
    final now = _read(
      config: {
        'boot.autostart': 'true',
        'boot.autostart.delay': '5',
        'environment.TZ': 'Etc/UTC',
        'environment.PUID': '1000',
        // No form: never sent.
        'raw.lxc': 'x',
        'limits.memory': '1GiB',
      },
    );

    test('sends only the changed keys', () {
      final edited = SettingsDraft.of(now)
        ..config['environment.TZ'] = 'America/Lima'
        ..config['security.nesting'] = 'true';
      expect(settingsDiff(now, edited).toJson(), {
        'set': {'environment.TZ': 'America/Lima', 'security.nesting': 'true'},
        'version': 'v1',
      });
    });

    test('a cleared field goes to unset', () {
      final edited = SettingsDraft.of(now)
        ..config['boot.autostart.delay'] = ''
        ..config.remove('environment.PUID');
      expect(settingsDiff(now, edited).toJson(), {
        'unset': ['boot.autostart.delay', 'environment.PUID'],
        'version': 'v1',
      });
    });

    test('no change sends nothing', () {
      final diff = settingsDiff(now, SettingsDraft.of(now));
      expect(diff.toJson(), {'version': 'v1'});
      expect(diff.changesNothing, isTrue);
    });

    test('description and profiles only when changed', () {
      final edited = SettingsDraft.of(now)
        ..description = ''
        ..profiles = ['lan', 'default'];
      final diff = settingsDiff(now, edited);
      expect(diff.changesNothing, isFalse);
      expect(diff.toJson(), {
        'description': '',
        'profiles': ['lan', 'default'],
        'version': 'v1',
      });
    });

    test('a draft keeps only the keys with a form', () {
      expect(SettingsDraft.of(now).config.keys, isNot(contains('raw.lxc')));
      expect(
        SettingsDraft.of(now).config.keys,
        isNot(contains('limits.memory')),
      );
    });

    test('rebased, what was changed stays and the rest is new', () {
      final edited = SettingsDraft.of(now)
        ..config['environment.TZ'] = 'America/Lima'
        ..config.remove('environment.PUID');
      final later = _read(
        version: 'v2',
        description: 'renamed meanwhile',
        config: {
          'boot.autostart': 'false',
          'environment.TZ': 'Europe/Paris',
          'environment.PUID': '1000',
        },
      );
      final (:draft, :alsoChanged) = rebase(now, later, edited);
      // America/Lima would replace Europe/Paris: the form has to say so.
      expect(alsoChanged, {'environment.TZ'});
      expect(draft.description, 'renamed meanwhile');
      expect(settingsDiff(later, draft).toJson(), {
        'set': {'environment.TZ': 'America/Lima'},
        'unset': ['environment.PUID'],
        'version': 'v2',
      });
    });

    test('put back, or changed to the same, is no clash', () {
      final edited = SettingsDraft.of(now)
        ..description = 'mine'
        ..config['boot.autostart.delay'] = '9'
        ..config['environment.PUID'] = '2000';
      // Typed, then put back.
      edited.description = now.description;
      final later = _read(
        version: 'v2',
        description: 'theirs',
        config: {'boot.autostart.delay': '9', 'environment.PUID': '1001'},
      );
      final (:draft, :alsoChanged) = rebase(now, later, edited);
      expect(draft.description, 'theirs');
      expect(alsoChanged, {'environment.PUID'});
    });

    test('profiles changed on both sides clash', () {
      final was = _read();
      final edited = SettingsDraft.of(was)..profiles = ['default', 'lan'];
      final later = Editable.fromJson(
        editable(version: 'v2', profiles: ['default', 'restricted']),
      );
      final (:draft, :alsoChanged) = rebase(was, later, edited);
      expect(alsoChanged, {'profiles'});
      expect(draft.profiles, ['default', 'lan']);
    });
  });

  test('secrets are told by their key', () {
    for (final key in [
      'environment.PASSWORD',
      'cloud-init.user-data',
      'cloud-init.network-config',
      'user.user-data',
      'user.vendor-data',
      'systemd.credential.token',
      'smbios11.io.example',
    ]) {
      expect(isSecretKey(key), isTrue, reason: key);
    }
    expect(isSecretKey('boot.autostart'), isFalse);
  });

  test('a switch is told as it is when it is neither on nor off', () {
    for (final on in ['true', 'True', '1', 'yes', 'on']) {
      expect(switchText(on), 'On', reason: on);
    }
    for (final off in ['false', 'False', '0', 'no', 'off']) {
      expect(switchText(off), 'Off', reason: off);
    }
    expect(switchText('last-state'), 'Last state');
    expect(switchText('maybe'), 'maybe');
  });

  group('devices', () {
    test('each is told apart by its properties', () {
      for (final (props, kind) in <(Map<String, String>, DeviceKind)>[
        ({'type': 'disk', 'path': '/', 'pool': 'default'}, DeviceKind.rootDisk),
        (
          {'type': 'disk', 'pool': 'default', 'source': 'data', 'path': '/d'},
          DeviceKind.volume,
        ),
        (
          {'type': 'disk', 'source': '/srv/data', 'path': '/data'},
          DeviceKind.folder,
        ),
        ({'type': 'disk', 'source': 'cloud-init:config'}, DeviceKind.other),
        // An ISO or a block device of the host: the folder form has a path.
        ({'type': 'disk', 'source': '/srv/disc.iso'}, DeviceKind.other),
        ({'type': 'disk', 'source': '/dev/sdb', 'path': ''}, DeviceKind.other),
        ({'type': 'nic', 'network': 'incusbr0'}, DeviceKind.nic),
        (
          {'type': 'nic', 'nictype': 'bridged', 'parent': 'br0'},
          DeviceKind.nic,
        ),
        // The form would make a bridged card of it.
        (
          {'type': 'nic', 'nictype': 'macvlan', 'parent': 'eno1'},
          DeviceKind.other,
        ),
        // The form would drop what it can't hold.
        (
          {'type': 'nic', 'network': 'incusbr0', 'ipv4.address': 'none'},
          DeviceKind.other,
        ),
        (
          {
            'type': 'proxy',
            'listen': 'tcp:0.0.0.0:80',
            'connect': 'tcp:127.0.0.1:80',
          },
          DeviceKind.portForward,
        ),
        (
          {
            'type': 'proxy',
            'bind': 'host',
            'listen': 'udp:[::]:53',
            'connect': 'udp:127.0.0.1:53',
          },
          DeviceKind.portForward,
        ),
        // It listens inside the instance: no port forward.
        (
          {
            'type': 'proxy',
            'bind': 'instance',
            'listen': 'tcp:127.0.0.1:80',
            'connect': 'tcp:192.0.2.1:80',
          },
          DeviceKind.other,
        ),
        (
          {
            'type': 'proxy',
            'listen': 'tcp:0.0.0.0:80-90',
            'connect': 'tcp:127.0.0.1:80-90',
          },
          DeviceKind.other,
        ),
        (
          {
            'type': 'proxy',
            'listen': 'unix:/run/a.sock',
            'connect': 'tcp:127.0.0.1:80',
          },
          DeviceKind.other,
        ),
        ({'type': 'gpu'}, DeviceKind.gpu),
        ({'type': 'gpu', 'gputype': ''}, DeviceKind.gpu),
        ({'type': 'gpu', 'gputype': 'physical'}, DeviceKind.gpu),
        // A part of a card, not one or all of them.
        ({'type': 'gpu', 'gputype': 'mdev'}, DeviceKind.other),
        ({'type': 'gpu', 'gputype': 'mig'}, DeviceKind.other),
        ({'type': 'gpu', 'gputype': 'sriov'}, DeviceKind.other),
        ({'type': 'none'}, DeviceKind.removed),
        ({'type': 'usb', 'vendorid': '1234'}, DeviceKind.other),
      ]) {
        expect(deviceKind(props), kind, reason: '$props');
      }
    });

    test('own and inherited are one list, by name', () {
      final entries = deviceEntries(
        _read(
          devices: {
            'web': {'type': 'gpu'},
            'eth0': {'type': 'nic', 'network': 'br1'},
          },
          inherited: {
            'eth0': ('default', {'type': 'nic', 'network': 'incusbr0'}),
            'root': ('default', {'type': 'disk', 'path': '/', 'pool': 'p'}),
          },
        ),
      );
      expect([for (final e in entries) e.name], ['eth0', 'root', 'web']);
      final [eth0, root, web] = entries;
      expect(
        (eth0.own, eth0.profile, eth0.props['network']),
        (true, 'default', 'br1'),
      );
      expect((root.own, root.profile), (false, 'default'));
      expect((web.own, web.profile), (true, null));
    });

    test('a name that a device has is refused', () {
      const taken = {'eth0', 'root'};
      expect(deviceNameError('eth1', taken), isNull);
      expect(deviceNameError('eth0', taken), contains('already'));
      for (final bad in ['', '-a', 'a b', 'a/b']) {
        expect(deviceNameError(bad, taken), isNotNull, reason: bad);
      }
      expect(freeName('eth', taken), 'eth1');
    });

    test('a form starts from the device and sends it back', () {
      for (final (props, spec) in <(Map<String, String>, Object)>[
        (
          {
            'type': 'nic',
            'network': 'incusbr0',
            'ipv4.address': '192.0.2.10',
            'hwaddr': '00:16:3e:00:00:01',
          },
          {
            'ipv4': '192.0.2.10',
            'kind': 'nic',
            'mac': '00:16:3e:00:00:01',
            'managed': true,
            'network': 'incusbr0',
          },
        ),
        (
          {'type': 'nic', 'nictype': 'bridged', 'parent': 'br0'},
          {'kind': 'nic', 'managed': false, 'network': 'br0'},
        ),
        (
          {
            'type': 'proxy',
            'listen': 'udp:[2001:db8::1]:5353',
            'connect': 'udp:127.0.0.1:53',
          },
          {
            'connect_port': 53,
            'kind': 'port_forward',
            'listen_address': '2001:db8::1',
            'listen_port': 5353,
            'protocol': 'udp',
          },
        ),
        (
          {
            'type': 'disk',
            'source': '/srv/data',
            'path': '/data',
            'readonly': 'true',
          },
          {
            'kind': 'host_path',
            'path': '/data',
            'readonly': true,
            'source': '/srv/data',
          },
        ),
        (
          {'type': 'gpu', 'pci': '0000:01:00.0'},
          {'kind': 'gpu', 'pci': '0000:01:00.0'},
        ),
        // Sent only once "All GPUs" or one is picked.
        ({'type': 'gpu', 'vendorid': '10de'}, {'kind': 'gpu'}),
        (
          {'type': 'disk', 'path': '/', 'pool': 'default', 'size': '20GiB'},
          {'kind': 'root_disk', 'size_gib': 20},
        ),
      ]) {
        final kind = deviceKind(props);
        final fields = deviceFields(kind, props);
        expect(deviceErrors(kind, fields), isEmpty, reason: '$props');
        expect(_spec(kind, fields), spec, reason: '$props');
      }
    });

    test('what the hub would refuse has an error by its field', () {
      expect(
        deviceErrors(DeviceKind.nic, {
          ...deviceFields(DeviceKind.nic),
          'ipv4': '192.0.2.300',
          'mac': '00:16',
        }).keys,
        unorderedEquals(['network', 'ipv4', 'mac']),
      );
      expect(
        deviceErrors(DeviceKind.portForward, {
          ...deviceFields(DeviceKind.portForward),
          'address': 'localhost',
          'listen': '0',
          'connect': '70000',
        }).keys,
        unorderedEquals(['address', 'listen', 'connect']),
      );
      expect(
        deviceErrors(DeviceKind.folder, {
          ...deviceFields(DeviceKind.folder),
          'source': 'data',
          'path': '/',
        }).keys,
        unorderedEquals(['source', 'path']),
      );
      expect(
        deviceErrors(DeviceKind.rootDisk, deviceFields(DeviceKind.rootDisk)),
        contains('size'),
      );
      expect(deviceErrors(DeviceKind.gpu, {'pci': ''}), isEmpty);
    });

    test('read again, what was typed stays and clashes are told', () {
      Map<String, String> proxy(int listen, int connect) => {
        'type': 'proxy',
        'listen': 'tcp:0.0.0.0:$listen',
        'connect': 'tcp:127.0.0.1:$connect',
      };
      final was = proxy(8080, 80);
      final typed = {
        ...deviceFields(DeviceKind.portForward, was),
        'listen': '9000',
        // Typed, then put back.
        'connect': '80',
      };
      final (:fields, :alsoChanged) = rebaseDevice(
        DeviceKind.portForward,
        was,
        proxy(9100, 81),
        typed,
      );
      expect((fields['listen'], fields['connect']), ('9000', '81'));
      expect(alsoChanged, {'listen'});
    });

    test('a GPU picked in another way clashes with one picked here', () {
      final was = {'type': 'gpu', 'pci': '0000:01:00.0'};
      final (:fields, :alsoChanged) = rebaseDevice(
        DeviceKind.gpu,
        was,
        {'type': 'gpu', 'vendorid': '10de'},
        {'pci': '0000:02:00.0'},
      );
      expect(fields['pci'], '0000:02:00.0');
      expect(alsoChanged, {'pci'});
    });

    test('a GPU picked by vendor starts with nothing picked', () {
      final fields = deviceFields(DeviceKind.gpu, {
        'type': 'gpu',
        'vendorid': '10de',
      });
      expect(fields, isNot(contains('pci')));
    });

    test('a size is read only in whole GiB', () {
      expect(gibOf('20GiB'), 20);
      expect(gibOf('20GB'), isNull);
      expect(gibOf(null), isNull);
    });
  });
}
