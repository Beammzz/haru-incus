import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/api/incus_ui_api.dart';
import 'package:incusui/features/create/data/create_extras.dart';
import 'package:incusui/features/create/data/create_form.dart';
import 'package:incusui/features/create/data/wizard_steps.dart';

const registries = ['docker.io', 'ghcr.io'];

CreateForm valid() => CreateForm(
  hostId: 'h-a',
  name: 'web',
  registry: 'docker.io',
  image: 'nginx',
);

VolumeRow newVolume([String source = 'data', String path = '/data']) =>
    VolumeRow(pool: 'default', source: source, path: path);

VolumeRow hostPath(String source) =>
    VolumeRow(kind: VolumeKind.path, source: source, path: '/x');

void main() {
  test('pasted_reference_is_split', () {
    expect(splitReference('ghcr.io/owner/app:1.2', registries), (
      registry: 'ghcr.io',
      image: 'owner/app',
      tag: '1.2',
    ));
    expect(splitReference(' docker.io/redis\n', registries), (
      registry: 'docker.io',
      image: 'redis',
      tag: 'latest',
    ));
    // Not a reference: a repository name, or a registry the hub doesn't have.
    expect(splitReference('owner/app', registries), isNull);
    expect(splitReference('quay.io/owner/app', registries), isNull);
    expect(splitReference('nginx', registries), isNull);
  });

  test('a_digest_reference_is_refused', () {
    final reference = 'ghcr.io/owner/app@sha256:${'a' * 64}';
    expect(splitReference(reference, registries), isNull);
    final errors = (valid()..image = reference).errors();
    expect(errors['image'], contains('digest'));
  });

  test('errors_match_the_hub_rules', () {
    expect(valid().errors(), isEmpty);
    expect(CreateForm().errors().keys, {'host', 'name', 'registry', 'image'});

    void refuses(String field, void Function(CreateForm) change) {
      final form = valid();
      change(form);
      expect(form.errors().keys, [field], reason: field);
    }

    void accepts(void Function(CreateForm) change) {
      final form = valid();
      change(form);
      expect(form.errors(), isEmpty);
    }

    for (final name in ['a' * 60, '1web', 'web-', 'we_b', 'we b']) {
      refuses('name', (f) => f.name = name);
    }
    accepts((f) => f.name = 'a' * 59);

    for (final image in [
      'Nginx',
      'a//b',
      '../x',
      'a b',
      'a/',
      '-a',
      'a.',
      'a..b',
      'a___b',
      'a' * 248, // 256 with `library/`
    ]) {
      refuses('image', (f) => f.image = image);
    }
    accepts((f) => f.image = 'a' * 247);
    accepts((f) => f.image = 'owner/a.b_c__d--e/f');

    for (final tag in ['', '.x', '-x', 'a/b', 'a:b', 'a' * 129]) {
      refuses('tag', (f) => f.tag = tag);
    }
    accepts((f) => f.tag = '_1.2-rc');

    for (final key in ['', '1A', 'A B', 'A=B']) {
      refuses('env.0.key', (f) => f.env.add(EnvRow(name: key, value: 'v')));
    }
    refuses(
      'env.1.key',
      (f) => f.env.addAll([EnvRow(name: 'A'), EnvRow(name: 'A')]),
    );
    for (final value in ['a\nb', 'a\rb', 'a\u0000', 'a\u0085']) {
      refuses('env.0.value', (f) => f.env.add(EnvRow(name: 'A', value: value)));
    }
    accepts((f) => f.env.add(EnvRow(name: '_a.b-1', value: 'a\tb c')));
    refuses('entrypoint', (f) => f.entrypoint = 'sh\nlxc.hook=x');
    accepts((f) => f.entrypoint = 'sh\t-c');

    for (final port in ['', '0', '65536']) {
      refuses(
        'ports.0.host',
        (f) => f.ports.add(PortRow(host: port, container: '80')),
      );
      refuses(
        'ports.0.container',
        (f) => f.ports.add(PortRow(host: '80', container: port)),
      );
    }
    refuses(
      'ports.1.host',
      (f) => f.ports.addAll([
        PortRow(host: '80', container: '80'),
        PortRow(host: '80', container: '81'),
      ]),
    );
    accepts(
      (f) => f.ports.addAll([
        PortRow(host: '53', container: '53'),
        PortRow(protocol: PortProtocol.udp, host: '53', container: '53'),
        PortRow(host: '65535', container: '1'),
      ]),
    );

    for (final source in ['', '-a', 'a/b', 'a' * 64]) {
      refuses('volumes.0.source', (f) => f.volumes.add(newVolume(source)));
    }
    refuses('volumes.0.pool', (f) => f.volumes.add(newVolume()..pool = null));
    refuses('volumes.0.pool', (f) => f.volumes.add(newVolume()..pool = 'a b'));
    for (final source in ['srv', '/srv/../etc', '/a\tb', '/a\nb']) {
      refuses('volumes.0.source', (f) => f.volumes.add(hostPath(source)));
    }
    for (final path in ['', 'data', '/', '/./', '/a/../b', '/a\tb', '/a\nb']) {
      refuses('volumes.0.path', (f) => f.volumes.add(newVolume('data', path)));
    }
    refuses(
      'volumes.1.path',
      (f) => f.volumes.addAll([newVolume('a'), newVolume('b')]),
    );
    accepts((f) => f.volumes.add(hostPath('/srv/my files')));
  });

  test('blank_rows_are_dropped', () {
    final form = valid()
      ..env.addAll([EnvRow(), EnvRow(name: '1', value: 'v')])
      ..ports.add(PortRow(protocol: PortProtocol.udp))
      ..volumes.add(VolumeRow(pool: 'default'));
    // The rows keep their place in the field names.
    expect(form.errors().keys, ['env.1.key']);
    form.env.removeLast();
    final request = form.toRequest();
    expect(request.env, isEmpty);
    expect(request.ports, isEmpty);
    expect(request.volumes, isEmpty);
    expect(request.entrypoint, isNull);
  });

  test('to_request', () {
    final form =
        CreateForm(
            hostId: 'h-a',
            name: ' web ',
            registry: 'ghcr.io',
            image: ' owner/app ',
            tag: '1.2',
            entrypoint: '/bin/app --serve',
          )
          ..env.add(EnvRow(name: 'A', value: ' b c '))
          ..ports.add(
            PortRow(protocol: PortProtocol.udp, host: '8080', container: '80'),
          )
          ..volumes.addAll([
            newVolume('data', '/data'),
            VolumeRow(
              kind: VolumeKind.existing,
              pool: 'fast',
              source: 'old',
              path: '/old',
            ),
            // A pool left from another kind of row isn't sent.
            VolumeRow(
              kind: VolumeKind.path,
              pool: 'default',
              source: '/srv/a',
              path: '/a',
            ),
          ]);
    expect(form.errors(), isEmpty);
    final request = form.toRequest();
    expect(
      (request.kind, request.name, request.registry, request.image),
      (CreateInstanceOciKind.oci, 'web', 'ghcr.io', 'owner/app'),
    );
    expect((request.tag, request.entrypoint), ('1.2', '/bin/app --serve'));
    expect(request.env.single.key, 'A');
    expect(request.env.single.value, ' b c ');
    final port = request.ports.single;
    expect(
      (port.protocol, port.host, port.container),
      (PortProtocol.udp, 8080, 80),
    );
    expect(
      [for (final v in request.volumes) (v.kind, v.pool, v.source, v.path)],
      [
        (VolumeKind.new2, 'default', 'data', '/data'),
        (VolumeKind.existing, 'fast', 'old', '/old'),
        (VolumeKind.path, null, '/srv/a', '/a'),
      ],
    );
  });

  test('create_extras_validates_config_and_devices', () {
    final extras = CreateExtras()
      ..autostart = 'true'
      ..autostartPriority = 'abc'
      ..rawConfig.addAll([
        RawConfigRow(key: 'volatile.uuid', value: '1'),
        RawConfigRow(key: 'boot.autostart', value: 'false'),
        RawConfigRow(key: 'limits.cpu.allowance', value: '50%\nline2'),
        RawConfigRow(key: 'raw.lxc', value: 'a=b\nc=d'),
      ])
      ..extraDevices.addAll([
        ExtraDeviceRow(name: 'bad/name', kind: ExtraDeviceKind.gpu),
        ExtraDeviceRow(
          name: 'nic1',
          kind: ExtraDeviceKind.nic,
          network: 'br0',
          managed: true,
          ipv4: 'not-an-ip',
          mac: 'bad-mac',
        ),
      ]);
    final errors = extras.errors(isVm: false, fromIso: false);
    expect(errors['autostart.priority'], isNotNull);
    expect(errors['config.0.key'], "Can't be set here.");
    expect(errors['config.1.key'], 'Given twice.');
    expect(errors['config.2.value'], contains('Line breaks'));
    expect(errors['config.3.value'], isNull);
    expect(errors['extra_devices.0.name'], 'Not a device name.');
    expect(errors['extra_devices.1.ipv4'], 'Not an IPv4 address.');
    expect(errors['extra_devices.1.mac'], 'Not a MAC address.');
    expect(extras.needsHostAccess(isVm: false, fromIso: false), isTrue);
  });

  test('wizard_steps_adapts_to_mode_and_maps_error_keys', () {
    expect(
      stepsFor(CreateMode.oci, fromIso: false),
      contains(CreateStep.setup),
    );
    expect(
      stepsFor(CreateMode.vm, fromIso: true),
      isNot(contains(CreateStep.setup)),
    );
    expect(stepForErrorKey('name', CreateMode.oci), CreateStep.basics);
    expect(stepForErrorKey('image', CreateMode.oci), CreateStep.source);
    expect(stepForErrorKey('disk', CreateMode.vm), CreateStep.resources);
    expect(stepForErrorKey('ports.0.host', CreateMode.oci), CreateStep.network);
    expect(
      stepForErrorKey('extra_devices.0.name', CreateMode.container),
      CreateStep.storage,
    );
    expect(
      stepForErrorKey('user_data', CreateMode.container),
      CreateStep.setup,
    );
    expect(
      stepForErrorKey('config.0.key', CreateMode.oci),
      CreateStep.advanced,
    );
  });
}
