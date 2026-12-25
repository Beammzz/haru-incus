import 'dart:convert';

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
    '$base/tasks': {
      'tasks': [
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
  'instance-offline': '/hosts/h-b/instances/backup',
  'hosts': '/hosts',
  'host': '/hosts/h-a',
  'host-offline': '/hosts/h-b',
  'host-shell': '/hosts/h-a?tab=shell',
  'host-updates': '/hosts/h-a?tab=updates',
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
  final hub = signedInHub()
    ..reply(
      'GET',
      '/api/v1/hosts/h-b/instances/backup',
      FakeReply.error(409, 'host_offline', 'the host is offline'),
    );
  // As the wire has them: only what JSON can say.
  final replies = jsonDecode(jsonEncode(sampleReplies())) as Map;
  for (final MapEntry(:key, :value) in replies.entries) {
    hub.reply('GET', key as String, FakeReply(200, value));
  }
  return hub;
}
