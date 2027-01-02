import 'dart:convert';
import 'dart:math';

import 'fake_hub.dart';
import 'harness.dart';

const _gib = 1 << 30;
const _seen = 7200;

int _ago(int seconds) =>
    DateTime.now().millisecondsSinceEpoch ~/ 1000 - seconds;

Map<String, Object?> _info(
  double? cpu,
  double memory,
  double disk, {
  int gib = 32,
}) => {
  'cpu_used': ?cpu,
  'hostname': 'host',
  'uptime_s': 1036800,
  'load1': 1.24,
  'mem_total': gib * _gib,
  'mem_used': (gib * _gib * memory).round(),
  'disk_total': 500 * _gib,
  'disk_used': (500 * _gib * disk).round(),
};

final _web = instance(
  'h-a',
  'homelab',
  'web',
  kind: 'oci',
  networks: [
    ('docker0', '172.17.0.1', 'internal'),
    ('eth0', '192.0.2.21', 'main'),
    ('eth1', '203.0.113.21', 'nic'),
    ('wt0', '198.51.100.21', 'vpn'),
  ],
  image: 'docker.io/library/caddy:2',
);

final _instances = [
  _web,
  instance(
    'h-a',
    'homelab',
    'db',
    ipv4: ['192.0.2.22'],
    image: 'Debian trixie amd64',
  ),
  instance(
    'h-a',
    'homelab',
    'desktop',
    kind: 'vm',
    status: 'Stopped',
    image: 'Ubuntu noble amd64',
  ),
  instance(
    'h-a',
    'homelab',
    'media-server-with-a-rather-long-name',
    ipv4: ['192.0.2.24'],
    image: 'Debian trixie amd64',
  ),
  instance(
    'h-a',
    'homelab',
    'jellyfin',
    project: 'media',
    kind: 'oci',
    ipv4: ['192.0.2.25'],
    image: 'docker.io/jellyfin/jellyfin (OCI)',
  ),
  instance(
    'h-c',
    'phone-1',
    'dns',
    ipv4: ['192.0.2.31'],
    image: 'Alpine 3.22 arm64',
  ),
  instance(
    'h-c',
    'phone-1',
    'broken',
    status: 'Error',
    image: 'Alpine 3.22 arm64',
  ),
  instance('h-b', 'nas', 'backup', image: 'Debian trixie amd64', stale: true),
];

Map<String, Object?> _s3(String mode, String address, {String? network}) => {
  'mode': mode,
  'address': address,
  'network': network,
  'certificate':
      '-----BEGIN CERTIFICATE-----\nexample\n-----END CERTIFICATE-----\n',
  'server_name': 'host',
};

Map<String, Object?> _file(String name, {String kind = 'file', int? size}) => {
  'name': name,
  'kind': kind,
  'size': size ?? 5120,
  'mode': 420,
  'uid': 0,
  'gid': 0,
  'modified': 1797742800,
  'target': null,
  'target_kind': null,
};

Map<String, Object?> _task(
  String id,
  String kind,
  String host,
  String? target, {
  String? action,
  String state = 'success',
  String? message,
  required int ago,
}) => {
  'id': id,
  'kind': kind,
  'action': ?action,
  'host_id': host == 'homelab' ? 'h-a' : 'h-c',
  'host_name': host,
  'target': ?target,
  'state': state,
  'message': ?message,
  'started_at': _ago(ago),
  if (state != 'running') 'finished_at': _ago(ago - 4),
};

Map<String, Object?> _key(int id, String name, {bool expired = false}) => {
  'id': id,
  'name': name,
  'enabled': !expired,
  'all_hosts': !expired,
  'host_ids': [if (expired) 'h-a'],
  'permissions': {
    'hosts': 'read',
    'instances': 'write',
    'settings': 'none',
    'logs': 'read',
    'system_logs': 'none',
    'snippets': 'none',
    'updates': 'none',
    'delete': false,
    'shell': false,
  },
  'host_shell_until': null,
  'created_at': _ago(864000),
  'expires_at': _ago(expired ? 86400 : -2592000),
  'last_used': _ago(600),
  'last_ip': '203.0.113.9',
};

/// A day of a host: [base] with a slow wave, some noise and now and then a peak;
/// unknown for the last [gone] points.
Map<String, Object?> _day(
  String id, {
  required double cpu,
  required double memory,
  required double net,
  int gone = 0,
}) {
  const points = 96;
  final random = Random(id.hashCode);
  List<double?> wave(double base, double swing) => [
    for (var i = 0; i < points; i++)
      i >= points - gone
          ? null
          : base *
                (1 + swing * sin(i / 9) + swing * (random.nextDouble() - .5)),
  ];
  final load = wave(cpu, .3);
  return hostHistory(
    id,
    points,
    cpu: load,
    cpuMax: [
      for (final v in load)
        v == null ? null : min(1, v * (1.2 + random.nextDouble())),
    ],
    memory: wave(memory, .04),
    net: wave(net, .6),
  );
}

/// Every `GET` of the app, with something on each page: hosts that are full,
/// offline and nearly idle, and instances in each state.
Map<String, Object?> sampleReplies() {
  const base = '/api/v1';
  const web = '$base/hosts/h-a/instances/web';
  final snippet = {
    'id': 1,
    'name': 'base packages',
    'text': '#cloud-config\npackages: [htop, git]\n',
    'updated_at': _ago(86400),
  };
  return {
    '$base/hosts': [
      host('h-a', 'homelab', isHubHost: true, info: _info(.23, .62, .41)),
      host(
        'h-b',
        'nas',
        status: {'state': 'offline', 'last_seen': _ago(_seen)},
        lastSeen: _ago(_seen),
      ),
      host('h-c', 'phone-1', info: _info(.88, .91, .3, gib: 8)),
    ],
    '$base/instances': _instances,
    for (final (id, storage, networks) in [
      (
        'h-a',
        {
          ...hostStorage(
            pools: [storagePool('default', driver: 'zfs', used: 88 * _gib)],
            volumes: [
              storedVolume('data', size: 20 * _gib, instances: ['web', 'db']),
              {
                ...storedVolume('films', size: 200 * _gib),
                'instances': ['jellyfin'],
                'users': [
                  {'project': 'media', 'name': 'jellyfin'},
                ],
              },
              {...storedVolume('scratch', size: 10 * _gib), 'project': 'lab'},
              storedVolume('windows-data', kind: 'block', size: 64 * _gib),
              storedVolume(
                'debian-13.iso',
                kind: 'iso',
                size: 4 * _gib,
                instances: ['desktop'],
              ),
            ],
            buckets: [
              storedBucket(
                'photos',
                size: 50 * _gib,
                keys: 2,
                url: 'https://192.0.2.1:8555/photos',
              ),
            ],
          ),
          's3': _s3('bridge', '192.0.2.1:8555', network: 'incusbr0'),
        },
        [
          hostNetwork(
            'incusbr0',
            ipv4: '192.0.2.1/24',
            ipv6: '2001:db8::1/64',
            instances: ['web', 'db'],
            profiles: ['default'],
          ),
          hostNetwork('lab', ipv4: '203.0.113.1/24'),
          hostNetwork('br0', managed: false),
        ],
      ),
      (
        'h-c',
        {
          ...hostStorage(
            pools: [storagePool('default', used: null, total: null)],
          ),
          's3': _s3('broken', '198.51.100.77:8555'),
        },
        [hostNetwork('incusbr0', ipv4: '198.51.100.1/24')],
      ),
    ]) ...{
      '$base/hosts/$id/storage': storage,
      '$base/hosts/$id/networks': networks,
    },
    '$base/hosts/h-a/local-images': [
      {
        'fingerprint': '1' * 64,
        'project': 'default',
        'aliases': ['golden/web-server-with-a-rather-long-name', 'web'],
        'description': 'The web base with the usual tools already set up',
        'kind': 'container',
        'oci': false,
        'architecture': 'x86_64',
        'size': 314572800,
        'created_at': 1796119200,
        'cached': false,
        'cloud_init': true,
      },
      {
        'fingerprint': '2' * 64,
        'project': 'media',
        'aliases': <String>[],
        'description': '',
        'kind': 'vm',
        'oci': false,
        'architecture': 'x86_64',
        'size': 2147483648,
        'created_at': null,
        'cached': true,
        'cloud_init': false,
      },
    ],
    '$base/hosts/h-a/local-images/${'1' * 64}/files': {
      'files': [
        {'part': 'metadata', 'name': '${'1' * 12}-metadata.tar.xz'},
        {'part': 'rootfs', 'name': '${'1' * 12}.squashfs'},
      ],
    },
    '$base/hosts/h-c/local-images': <Object>[],
    '$base/hosts/h-a/profiles': [
      {
        'name': 'default',
        'project': 'default',
        'description': 'Default Incus profile',
        'devices': ['eth0', 'root'],
        'used_by': [
          for (final name in ['web', 'db', 'desktop'])
            {'project': 'default', 'name': name},
        ],
      },
      {
        'name': 'media-server-with-a-rather-long-name',
        'project': 'default',
        'description': 'The folders and the GPU that the media apps share',
        'devices': ['films', 'gpu0', 'music', 'photos'],
        'used_by': [
          {'project': 'media', 'name': 'jellyfin'},
          {'project': 'default', 'name': 'web'},
        ],
      },
      {
        'name': 'spare',
        'project': 'default',
        'description': '',
        'devices': <String>[],
        'used_by': <Object>[],
      },
      {
        'name': 'default',
        'project': 'lab',
        'description': '',
        'devices': <String>[],
        'used_by': <Object>[],
      },
    ],
    '$base/hosts/h-c/profiles': [
      {
        'name': 'default',
        'project': 'default',
        'description': '',
        'devices': ['root'],
        'used_by': <Object>[],
      },
    ],
    for (final (name, users) in [
      (
        'media-server-with-a-rather-long-name',
        [('media', 'jellyfin'), ('default', 'web')],
      ),
      ('spare', <(String, String)>[]),
    ])
      '$base/hosts/h-a/profiles/$name': {
        'editable': editable(
          kind: 'profile',
          description: 'The folders and the GPU that the media apps share',
          profiles: const [],
          config: {
            'limits.memory': '2GiB',
            'limits.cpu': '0-3',
            'environment.A_RATHER_LONG_VARIABLE_NAME_FOR_A_PHONE': 'example',
          },
          devices: {
            'eth0': {'type': 'nic', 'network': 'incusbr0'},
            'films': {
              'type': 'disk',
              'pool': 'default',
              'source': 'films',
              'path': '/films',
            },
            'root': {'type': 'disk', 'path': '/', 'pool': 'default'},
            'lan': {'type': 'none'},
          },
        ),
        'used_by': [
          for (final (project, name) in users)
            {'project': project, 'name': name},
        ],
        'used_by_digest': 'seen',
      },
    '$base/hosts/h-a/profiles/spare/yaml': {
      'version': 'v1',
      'yaml': 'description: ""\nconfig: {}\ndevices: {}\n',
    },
    '$base/hosts/h-a/projects': [
      hostProject('default', instances: 5, others: 9),
      hostProject(
        'media',
        description: 'Arr and Jellyfin',
        instances: 2,
        memory: (3 * _gib, 5 * _gib ~/ 2),
        cpus: (4, 4),
      ),
      hostProject('lab', separate: true),
    ],
    '$base/hosts/h-a/projects/media/limits': {
      'memory_mib': 3072,
      'cpus': 4,
      'disk_gib': null,
      'kept_cpus': 1,
      'other_disk_mib': 0,
      'instances': [
        for (final (name, memory, cpus) in [
          ('jellyfin', 2048, 2),
          ('radarr', 512, 1),
        ])
          {
            'name': name,
            'vm': false,
            'memory_mib': memory,
            'cpus': cpus,
            'disk_gib': null,
          },
      ],
    },
    '$base/hosts/h-c/projects': [hostProject('default', instances: 1)],
    '$base/metrics/hosts': metricsHistory([
      _day('h-a', cpu: .23, memory: .62, net: 12e6),
      _day('h-b', cpu: .1, memory: .4, net: 2e6, gone: 8),
      _day('h-c', cpu: .7, memory: .9, net: 3e5),
    ]),
    '$base/metrics/instances': [
      for (final (host, name, cpu, mib) in [
        ('h-a', 'web', .34, 210),
        ('h-a', 'db', .12, 1830),
        ('h-a', 'media-server-with-a-rather-long-name', .58, 5120),
        ('h-c', 'dns', .03, 64),
      ])
        {
          'host_id': host,
          'name': name,
          'cpu': cpu,
          'memory_used': mib << 20,
          'memory_total': 8 * _gib,
        },
    ],
    '$base/settings/metrics': metricsSettings(
      prometheus: true,
      hasToken: true,
      lastReadAt: _ago(12),
    ),
    web: {
      ...instanceDetail(
        _web,
        ociImage: 'docker.io/library/caddy:2',
        config: [
          {'key': 'environment.DB_PASSWORD', 'value': 'example'},
          {'key': 'limits.memory', 'value': '1GiB'},
        ],
        devices: [
          {
            'name': 'eth0',
            'props': [
              {'key': 'type', 'value': 'nic'},
              {'key': 'network', 'value': 'incusbr0'},
            ],
          },
        ],
      ),
      'addresses': [
        for (final (nic, family, address, role) in [
          ('eth0', 'inet', '192.0.2.21', 'main'),
          ('eth0', 'inet6', '2001:db8:4f2c:81d0:a9e3:21ff:fe5d:77b1', 'nic'),
          ('wt0', 'inet', '198.51.100.21', 'vpn'),
          ('docker0', 'inet', '172.17.0.1', 'internal'),
          ('br-4f2c81d0a9e3', 'inet', '172.18.0.1', 'internal'),
        ])
          {'nic': nic, 'family': family, 'address': address, 'role': role},
      ],
    },
    '$web/editable': editable(
      kind: 'oci',
      description: 'The reverse proxy in front of the other services',
      config: {
        'boot.autostart': 'true',
        'environment.DB_PASSWORD': 'example',
        'environment.A_RATHER_LONG_VARIABLE_NAME_FOR_A_PHONE': 'example',
        'cloud-init.user-data': '#cloud-config\npackages: [htop]\n',
        'limits.memory': '1GiB',
        'raw.lxc': 'lxc.cap.drop =',
      },
      devices: {
        'data': {
          'type': 'disk',
          'pool': 'default',
          'source': 'data',
          'path': '/var/lib/data',
        },
        'media': {
          'type': 'disk',
          'source': '/srv/media/with/a/rather/long/path/on/the/host',
          'path': '/media',
          'readonly': 'true',
        },
        'web': {
          'type': 'proxy',
          'listen': 'tcp:0.0.0.0:8080',
          'connect': 'tcp:127.0.0.1:80',
        },
        'gpu0': {'type': 'gpu', 'vendorid': '10de'},
      },
      inherited: {
        'eth0': ('default', {'type': 'nic', 'network': 'incusbr0'}),
        'root': (
          'default',
          {'type': 'disk', 'path': '/', 'pool': 'default', 'size': '20GiB'},
        ),
      },
      gpus: [('0000:01:00.0', 'Example GPU')],
    ),
    '$web/yaml': {
      'version': 'v1',
      'yaml':
          'description: The reverse proxy\nephemeral: false\n'
          'profiles:\n  - default\nconfig:\n  limits.memory: 1GiB\n'
          'devices: {}\n',
    },
    '$web/snapshots': [
      for (final (name, size) in [('before-upgrade', 96608256), ('snap0', 0)])
        {
          'name': name,
          'created_at': _ago(90000),
          'expires_at': size == 0 ? null : 1797742800,
          'stateful': false,
          'size': size,
        },
    ],
    '$web/log': {
      'text': 'serving initial configuration\nserver running on :443\n',
      'truncated': false,
    },
    '$web/files': {
      'entries': [
        _file('etc', kind: 'folder'),
        _file('Caddyfile'),
        _file('access-log-with-a-long-name-of-2026-12-24.log', size: 3 << 20),
      ],
      'truncated': false,
    },
    '$web/oci/update-check': {
      'image': 'docker.io/library/caddy:2',
      'running_digest': 'sha256:${'a1b2' * 16}',
      'latest_digest': 'sha256:${'c3d4' * 16}',
      'update_available': true,
    },
    '$base/registries': [
      {'name': 'docker.io'},
      {'name': 'ghcr.io'},
    ],
    '$base/hosts/h-a/generations': [
      hostGeneration(42, current: true),
      hostGeneration(41, booted: true),
    ],
    '$base/hosts/h-a/cleanup': hostCleanup(
      removable: [36, 35],
      last: cleanupRun(automatic: true),
    ),
    '$base/updates': {
      'hosts': [
        hostUpdate(
          'h-a',
          'homelab',
          isHubHost: true,
          inputs: [flakeInput('incus-ui'), flakeInput('nixpkgs')],
          rebootNeeded: true,
          lastRun: updateRun('r-1', 'h-a', state: 'succeeded'),
        ),
        hostUpdate('h-b', 'nas', online: false),
        hostUpdate('h-c', 'phone-1', configured: false),
      ],
      'active_rollout': null,
      'last_rollout': rollout(
        ['h-a', 'h-c'],
        state: 'failed',
        index: 1,
        message: 'the build failed',
      ),
    },
    '$base/hosts/h-a/pools/default/buckets/photos/keys': [
      {'name': 'admin', 'role': 'admin', 'access_key': 'EXAMPLEADMINKEY00001'},
      {
        'name': 'backup',
        'role': 'read-only',
        'access_key': 'EXAMPLEREADKEY000002',
      },
    ],
    '$base/hosts/h-c/options': {
      'pools': ['default'],
      'volumes': <Object>[],
      'vms': false,
      'profiles': ['default'],
      'networks': ['incusbr0'],
    },
    '$base/tasks': {
      'tasks': [
        _task(
          't-5',
          'iso.download',
          'homelab',
          'ubuntu-26.04.iso',
          state: 'running',
          message: '1.2 GiB of 5.8 GiB',
          ago: 20,
        ),
        _task(
          't-4',
          'instance.action',
          'homelab',
          'db',
          action: 'restart',
          state: 'running',
          ago: 5,
        ),
        _task(
          't-3',
          'instance.action',
          'homelab',
          'web',
          action: 'start',
          ago: 90,
        ),
        _task(
          't-2',
          'instance.action',
          'phone-1',
          'broken',
          action: 'start',
          state: 'failure',
          message: 'not enough memory',
          ago: 3600,
        ),
      ],
    },
    '$base/keys': [_key(1, 'agent'), _key(2, 'old-ci', expired: true)],
    '$base/keys/1/activity': [
      {
        'first_at': _ago(700),
        'last_at': _ago(600),
        'count': 3,
        'method': 'GET',
        'path': '/api/v1/instances',
        'area': 'instances',
        'status': 200,
        'ip': '203.0.113.9',
      },
    ],
    '$base/cloud-init/snippets': [
      {...snippet}..remove('text'),
    ],
    '$base/cloud-init/snippets/1': snippet,
  };
}

/// The pages those replies fill, by what to call them.
const samplePages = {
  'instances': '/instances',
  'instance': '/hosts/h-a/instances/web',
  'instance-snapshots': '/hosts/h-a/instances/web?tab=snapshots',
  'instance-files': '/hosts/h-a/instances/web?tab=files',
  'instance-log': '/hosts/h-a/instances/web?tab=log',
  'instance-config': '/hosts/h-a/instances/web?tab=config',
  'instance-yaml': '/hosts/h-a/instances/web/yaml',
  'instance-offline': '/hosts/h-b/instances/backup',
  'hosts': '/hosts',
  'host': '/hosts/h-a',
  'host-offline': '/hosts/h-b',
  'host-shell': '/hosts/h-a?tab=shell',
  'host-updates': '/hosts/h-a?tab=updates',
  'storage': '/storage',
  'storage-isos': '/storage?tab=isos',
  'storage-buckets': '/storage?tab=buckets',
  'networks': '/networks',
  'profiles': '/profiles',
  'profile': '/hosts/h-a/profiles/media-server-with-a-rather-long-name',
  'profile-yaml': '/hosts/h-a/profiles/spare/yaml',
  'profile-offline': '/hosts/h-b/profiles/default',
  'images': '/images',
  'projects': '/projects',
  'dashboard': '/dashboard',
  'updates': '/updates',
  'create': '/create',
  'settings': '/settings',
  'keys': '/settings/keys',
  'key': '/settings/keys/1',
  'snippets': '/settings/snippets',
  'snippet': '/settings/snippets/1',
  // Last: leaving an open shell asks first.
  'instance-terminal': '/hosts/h-a/instances/web?tab=terminal',
};

/// A hub, signed in, with [sampleReplies].
FakeHub sampleHub() {
  final offline = FakeReply.error(409, 'host_offline', 'the host is offline');
  final hub = signedInHub()
    ..reply('GET', '/api/v1/hosts/h-b/instances/backup', offline)
    ..reply('GET', '/api/v1/hosts/h-b/local-images', offline)
    ..reply('GET', '/api/v1/hosts/h-b/profiles', offline)
    ..reply('GET', '/api/v1/hosts/h-b/profiles/default', offline);
  // As the wire has them: only what JSON can say.
  final replies = jsonDecode(jsonEncode(sampleReplies())) as Map;
  for (final MapEntry(:key, :value) in replies.entries) {
    hub.reply('GET', key as String, FakeReply(200, value));
  }
  return hub;
}
