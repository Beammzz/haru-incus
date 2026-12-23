import 'dart:ui' show Size;

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/app.dart';
import 'package:incusui/core/api.dart';
import 'package:incusui/core/events.dart';
import 'package:incusui/core/session.dart';
import 'package:incusui/core/unload.dart';
import 'package:incusui/features/terminal/providers/screen_awake.dart';

import 'fake_events.dart';
import 'fake_hub.dart';
import 'fake_shells.dart';

// The test font is wider than real ones; at this size the whole table fits.
const wide = Size(1600, 900);
const narrow = Size(400, 800);

/// The web build's origin in tests.
const webOrigin = 'https://hub.test';

/// Unix seconds, five minutes ago.
int fiveMinutesAgo() => DateTime.now().millisecondsSinceEpoch ~/ 1000 - 5 * 60;

Map<String, Object?> host(
  String id,
  String name, {
  Map<String, Object?> status = const {'state': 'online'},
  int? lastSeen,
  String? agentVersion = '0.2.0',
  int? protocolVersion = 3,
  bool isHubHost = false,
  bool updateEnabled = false,
}) => {
  'id': id,
  'name': name,
  'status': status,
  'last_seen': lastSeen,
  'arch': 'aarch64',
  'os': 'NixOS',
  'incus_version': '6.20',
  'agent_version': agentVersion,
  'protocol_version': protocolVersion,
  'is_hub_host': isHubHost,
  'update_enabled': updateEnabled,
};

Map<String, Object?> instance(
  String hostId,
  String hostName,
  String name, {
  String status = 'Running',
  String kind = 'container',
  List<String> ipv4 = const [],
  String? image,
  String? previousOf,
  String? newFor,
  bool stale = false,
}) => {
  'host_id': hostId,
  'host_name': hostName,
  'name': name,
  'kind': kind,
  'status': status,
  'ipv4': ipv4,
  'image': image,
  'previous_of': previousOf,
  'new_for': newFor,
  'stale': stale,
};

/// One for the whole test run: a start time that moves between two samples
/// reads as a restart.
final _startedAt = fiveMinutesAgo();

/// `GET .../instances/{name}` for a running instance; [cpuNs] at [sampledAtMs].
Map<String, Object?> instanceDetail(
  Map<String, Object?> summary, {
  bool ephemeral = false,
  int cpuNs = 1000000000,
  int sampledAtMs = 1000000,
  String? ociImage,
  List<Map<String, Object?>> config = const [],
  List<Map<String, Object?>> devices = const [],
}) => {
  'summary': summary,
  'description': '',
  'architecture': 'aarch64',
  'ephemeral': ephemeral,
  'profiles': ['default'],
  'created_at': 1797742800,
  'last_used_at': null,
  'addresses': [
    {'nic': 'eth0', 'family': 'inet', 'address': '192.0.2.10'},
  ],
  'disks': [
    {'name': 'root', 'used': 536870912, 'total': 1073741824},
  ],
  'oci_image': ociImage,
  'running': summary['status'] == 'Running'
      ? {
          'started_at': _startedAt,
          'processes': 20,
          'cpu_ns': cpuNs,
          'cpu_allocated': 1000000000,
          'memory_used': 268435456,
          'memory_total': null,
          'sampled_at_ms': sampledAtMs,
        }
      : null,
  'config': config,
  'devices': devices,
};

/// A row of `GET .../images`, with the aliases the hub gives it.
Map<String, Object?> linuxImage(
  String os,
  String release, {
  String? version,
  String variant = 'default',
  bool container = true,
  bool vm = true,
  bool cloud = true,
}) {
  final name = '${os.toLowerCase()}/$release';
  return {
    'alias': '$name/$variant',
    'os': os,
    'release': release,
    'version': ?version,
    'variant': variant,
    'search': [
      '$name/$variant',
      if (version != null) '${os.toLowerCase()}/$version/$variant',
    ],
    'container': container,
    'vm': vm,
    'cloud_alias': ?(cloud ? '$name/cloud' : null),
  };
}

/// `alpha` online, `beta` offline since five minutes ago.
List<Map<String, Object?>> defaultHosts() {
  final seen = fiveMinutesAgo();
  return [
    host('h-a', 'alpha'),
    host(
      'h-b',
      'beta',
      status: {'state': 'offline', 'last_seen': seen},
      lastSeen: seen,
    ),
  ];
}

/// Two hosts (`alpha` online, `beta` offline) and three instances. `alpha` has
/// four images: two for both types, one for containers and one for VMs.
FakeHub signedInHub() {
  final hub = FakeHub()
    ..reply(
      'GET',
      '/api/v1/auth/me',
      const FakeReply(200, {
        'user': {'id': 1, 'username': 'owner'},
        'fresh': false,
      }),
    )
    ..reply('GET', '/api/v1/hosts', FakeReply(200, defaultHosts()))
    ..reply(
      'GET',
      '/api/v1/registries',
      const FakeReply(200, [
        {'name': 'docker.io'},
        {'name': 'ghcr.io'},
      ]),
    )
    ..reply(
      'GET',
      '/api/v1/hosts/h-a/options',
      const FakeReply(200, {
        'pools': ['default'],
        'volumes': [
          {
            'pool': 'default',
            'name': 'data',
            'used_by': ['web1'],
          },
        ],
        'vms': true,
        'profiles': ['default'],
        'networks': ['incusbr0'],
      }),
    )
    ..reply(
      'GET',
      '/api/v1/hosts/h-a/images',
      FakeReply(200, [
        linuxImage('Alpine', '3.22'),
        linuxImage('Alpine', '3.22', variant: 'tinycloud', vm: false),
        linuxImage('Debian', 'trixie', version: '13'),
        linuxImage(
          'Ubuntu',
          'noble',
          version: '24.04',
          variant: 'desktop',
          container: false,
        ),
      ]),
    )
    ..reply(
      'GET',
      '/api/v1/instances',
      FakeReply(200, [
        instance(
          'h-a',
          'alpha',
          'web1',
          ipv4: ['192.0.2.10'],
          image: 'Debian bookworm amd64',
        ),
        instance(
          'h-a',
          'alpha',
          'db1',
          status: 'Stopped',
          kind: 'vm',
          image: 'Ubuntu noble',
        ),
        instance(
          'h-b',
          'beta',
          'cache1',
          kind: 'oci',
          image: 'docker.io/library/redis (OCI)',
          stale: true,
        ),
      ]),
    );
  return hub;
}

/// Not signed in yet: `GET /auth/me` is `401`.
FakeHub signedOutHub() => signedInHub()
  ..reply(
    'GET',
    '/api/v1/auth/me',
    FakeReply.error(401, 'unauthorized', 'not signed in'),
  );

/// Start the app against [hub], [events] and [shells] at [size]. What the
/// device is told about its screen goes to [screen], and whether the browser is
/// to ask before its page goes to [unload].
Future<void> pumpApp(
  WidgetTester tester, {
  required FakeHub hub,
  FakeEvents? events,
  FakeShells? shells,
  Size size = wide,
  AuthMode mode = AuthMode.cookie,
  SessionStore? store,
  List<bool>? screen,
  List<bool>? unload,
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1.0;
  addTearDown(tester.view.reset);
  final socket = events ?? FakeEvents();
  final shell = shells ?? FakeShells();
  await tester.pumpWidget(
    ProviderScope(
      retry: (_, _) => null,
      overrides: [
        authModeProvider.overrideWithValue(mode),
        webOriginProvider.overrideWithValue(webOrigin),
        sessionStoreProvider.overrideWithValue(store ?? MemorySessionStore()),
        dioProvider.overrideWith(
          (ref) => createDio(ref)..interceptors.add(hub),
        ),
        keepScreenOnProvider.overrideWithValue((on) async => screen?.add(on)),
        askBeforeUnloadProvider.overrideWithValue((on) => unload?.add(on)),
        hubSocketConnectorProvider.overrideWithValue(
          (uri, {bearer}) => uri.path.endsWith('/shell')
              ? shell.connect(uri, bearer: bearer)
              : socket.connect(uri, bearer: bearer),
        ),
      ],
      child: const IncusUiApp(),
    ),
  );
  await tester.pumpAndSettle();
}

/// Let a fake hub event travel through the socket, the bus and a rebuild.
Future<void> deliver(WidgetTester tester) =>
    tester.pump(const Duration(milliseconds: 10));
