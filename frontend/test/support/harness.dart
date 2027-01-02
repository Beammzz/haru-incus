import 'dart:ui' show Size;

import 'package:flutter/rendering.dart' show Offset, RenderBox;
import 'package:flutter/widgets.dart' show Text, ValueKey;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/app.dart';
import 'package:incusui/core/api.dart';
import 'package:incusui/core/device_store.dart';
import 'package:incusui/core/events.dart';
import 'package:incusui/core/session.dart';
import 'package:incusui/features/shell_layout/data/destinations.dart';
import 'package:incusui/core/unload.dart';
import 'package:incusui/features/files/data/device_files.dart';
import 'package:incusui/features/terminal/providers/screen_awake.dart';

import 'fake_device.dart';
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
  Map<String, Object?>? info,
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
  'host_info': info,
};

/// What an agent pushes about its host, with so much of it used.
Map<String, Object?> hostInfo({double? cpu, int memory = 50, int disk = 40}) =>
    {
      'cpu_used': ?cpu,
      'hostname': 'host',
      'uptime_s': 3600,
      'load1': 0.4,
      'mem_total': 100 << 30,
      'mem_used': memory << 30,
      'disk_total': 100 << 30,
      'disk_used': disk << 30,
    };

Map<String, Object?> instance(
  String hostId,
  String hostName,
  String name, {
  String? project,
  String status = 'Running',
  String kind = 'container',
  List<String> ipv4 = const [],
  List<(String nic, String address, String role)>? networks,
  String? image,
  String? previousOf,
  String? newFor,
  bool stale = false,
}) => {
  'host_id': hostId,
  'host_name': hostName,
  'project': ?project,
  'name': name,
  'kind': kind,
  'status': status,
  'ipv4': networks == null ? ipv4 : [for (final n in networks) n.$2],
  if (networks != null)
    'networks': [
      for (final (nic, address, role) in networks)
        {'nic': nic, 'address': address, 'role': role},
    ],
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
    {'nic': 'eth0', 'family': 'inet', 'address': '192.0.2.10', 'role': 'main'},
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
  'settings_hidden': false,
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

/// A flake input in an update check or preview.
Map<String, Object?> flakeInput(
  String name, {
  String current = '1111111aaaa',
  String latest = '2222222bbbb',
}) => {
  'name': name,
  'current_rev': current,
  'current_date': 1797300000,
  'latest_rev': latest,
  'latest_date': 1797742800,
  'update_available': current != latest,
};

/// An update or rollback run, as in the overview and in `update.run`.
Map<String, Object?> updateRun(
  String id,
  String hostId, {
  String state = 'running',
  String kind = 'update',
  String? scope = 'incus_ui',
  String? message,
  String? rolloutId,
  int? startedAt,
}) => {
  'id': id,
  'host_id': hostId,
  'rollout_id': rolloutId,
  'kind': kind,
  'scope': scope,
  'state': state,
  'previous_system': null,
  'target_system': null,
  'message': message,
  'started_at': startedAt ?? fiveMinutesAgo(),
  'finished_at': state == 'running' || state == 'verifying'
      ? null
      : fiveMinutesAgo(),
};

/// A host in `GET /updates`: online, set up and checked. What can be updated
/// follows from [inputs].
Map<String, Object?> hostUpdate(
  String id,
  String name, {
  bool online = true,
  bool configured = true,
  bool agentTooOld = false,
  bool isHubHost = false,
  bool checking = false,
  bool checked = true,
  String? checkError,
  List<Map<String, Object?>> inputs = const [],
  bool rebootNeeded = false,
  bool allowReboot = true,
  String? rebootNote,
  Map<String, Object?>? activeRun,
  Map<String, Object?>? lastRun,
}) {
  final updates = [
    for (final i in inputs)
      if (i['update_available'] == true) i['name'],
  ];
  return {
    'host_id': id,
    'host_name': name,
    'online': online,
    'is_hub_host': isHubHost,
    'agent_too_old': agentTooOld,
    'configured': configured,
    'checking': checking,
    'check_error': checkError,
    'checked_at': checked ? fiveMinutesAgo() : null,
    'flake': '/etc/nixos',
    'target': name,
    'incus_ui_input': 'incus-ui',
    'current_system': null,
    'booted_kernel': null,
    'current_kernel': null,
    'reboot_needed': rebootNeeded,
    'allow_reboot': allowReboot,
    'reboot_note': rebootNote,
    'inputs': inputs,
    'incus_ui_update': updates.contains('incus-ui'),
    'any_update': updates.isNotEmpty,
    'active_run': activeRun,
    'last_run': lastRun ?? activeRun,
  };
}

/// A rollout, as in the overview and in `update.rollout`.
Map<String, Object?> rollout(
  List<String> hostIds, {
  String id = 'ro-1',
  String state = 'running',
  int index = 0,
  String? message,
}) => {
  'id': id,
  'scope': 'incus_ui',
  'state': state,
  'host_ids': hostIds,
  'current_index': index,
  'message': message,
  'started_at': fiveMinutesAgo(),
  'finished_at': state == 'running' ? null : fiveMinutesAgo(),
};

/// `GET /api/v1/updates`.
FakeReply updatesReply(
  List<Map<String, Object?>> hosts, {
  Map<String, Object?>? active,
  Map<String, Object?>? last,
}) => FakeReply(200, {
  'hosts': hosts,
  'active_rollout': active,
  'last_rollout': last ?? active,
});

/// One host in `GET /metrics/hosts`; what isn't given isn't known. [net] is
/// received, and nothing is sent.
Map<String, Object?> hostHistory(
  String id,
  int points, {
  List<double?>? cpu,
  List<double?>? cpuMax,
  List<double?>? memory,
  List<double?>? battery,
  List<double?>? net,
}) {
  final none = List<double?>.filled(points, null);
  return {
    'host_id': id,
    'cpu': cpu ?? none,
    'cpu_max': cpuMax ?? cpu ?? none,
    'memory': memory ?? none,
    'memory_max': memory ?? none,
    'battery': battery ?? none,
    'battery_max': battery ?? none,
    'net_rx': net ?? none,
    'net_tx': net == null ? none : [for (final v in net) v == null ? null : 0],
    'net_max': net ?? none,
  };
}

/// `GET /metrics/hosts`: its last point is now.
Map<String, Object?> metricsHistory(
  List<Map<String, Object?>> hosts, {
  int step = 900,
}) {
  final now = DateTime.now().millisecondsSinceEpoch ~/ 1000;
  final points = hosts.isEmpty ? 1 : (hosts.first['cpu'] as List).length;
  return {
    'from': (now ~/ step - points + 1) * step,
    'step': step,
    'hosts': hosts,
  };
}

Map<String, Object?> metricsSettings({
  int keepDays = 30,
  bool prometheus = false,
  bool hasToken = false,
  int? lastReadAt,
}) => {
  'keep_days': keepDays,
  'prometheus': prometheus,
  'has_token': hasToken,
  'last_read_at': lastReadAt,
};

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
    ..reply('GET', '/api/v1/updates', updatesReply(const []))
    ..reply('GET', '/api/v1/metrics/hosts', FakeReply(200, metricsHistory([])))
    ..reply('GET', '/api/v1/metrics/instances', const FakeReply(200, []))
    ..reply(
      'GET',
      '/api/v1/settings/metrics',
      FakeReply(200, metricsSettings()),
    )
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

/// The lists of the frame are folded.
DeviceStore foldedFrame() => MemoryDeviceStore({
  for (final part in ['hosts', 'pins', 'tasks']) 'open:$part': 'no',
});

/// Start the app against [hub], [events] and [shells] at [size]. What the
/// device is told about its screen goes to [screen], and whether the browser is
/// to ask before its page goes to [unload]. What this device chose is in
/// [choices]: without it the lists of the frame are folded, so that a test finds
/// each name once.
Future<void> pumpApp(
  WidgetTester tester, {
  required FakeHub hub,
  FakeEvents? events,
  FakeShells? shells,
  FakeDevice? device,
  Size size = wide,
  AuthMode mode = AuthMode.cookie,
  SessionStore? store,
  DeviceStore? choices,
  List<bool>? screen,
  List<bool>? unload,
  // Not when a spinner turns for as long as the hub doesn't answer.
  bool settle = true,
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
        deviceStoreProvider.overrideWithValue(choices ?? foldedFrame()),
        keepScreenOnProvider.overrideWithValue((on) async => screen?.add(on)),
        deviceFilesProvider.overrideWithValue(device ?? FakeDevice()),
        askBeforeUnloadProvider.overrideWithValue((on) => unload?.add(on)),
        askBeforeUploadLostProvider.overrideWithValue((on) => unload?.add(on)),
        hubSocketConnectorProvider.overrideWithValue(
          (uri, {bearer}) => uri.path.endsWith('/shell')
              ? shell.connect(uri, bearer: bearer)
              : socket.connect(uri, bearer: bearer),
        ),
      ],
      child: const IncusUiApp(),
    ),
  );
  if (settle) await tester.pumpAndSettle();
}

/// Let a fake hub event travel through the socket, the bus and a rebuild.
Future<void> deliver(WidgetTester tester) =>
    tester.pump(const Duration(milliseconds: 10));

/// A row of `GET /api/v1/hosts/{host}/generations`.
Map<String, Object?> hostGeneration(
  int number, {
  int createdAt = 1797742800,
  bool current = false,
  bool booted = false,
  String? nixosVersion = '26.05.20261201.abc1234',
}) => {
  'number': number,
  'system': '/nix/store/eeee-nixos-system-homelab-$number',
  'created_at': createdAt,
  'current': current,
  'booted': booted,
  'kernel': null,
  'nixos_version': nixosVersion,
};

/// `GET /api/v1/hosts/{host}/cleanup`.
Map<String, Object?> hostCleanup({
  List<int> removable = const [],
  bool automatic = true,
  Map<String, Object?>? last,
}) => {'keep': 5, 'automatic': automatic, 'removable': removable, 'last': last};

/// The last cleanup of [hostCleanup].
Map<String, Object?> cleanupRun({
  String state = 'succeeded',
  bool automatic = false,
  int startedAt = 1797742800,
  List<int> deleted = const [3, 1],
  String? freed = '4.2 GiB',
  String? error,
}) => {
  'state': state,
  'automatic': automatic,
  'started_at': startedAt,
  'finished_at': state == 'running' ? null : startedAt + 60,
  'deleted': deleted,
  'freed': freed,
  'error': error,
  'log': '==> Deleting what nothing uses from the Nix store',
};

/// A main page in the sidebar, by its label.
Finder sidebarPage(String label) =>
    find.byKey(ValueKey('nav-${label.toLowerCase()}'));

/// [text] in the row of the list that has the key [id]: its card, or its line
/// of the table.
Finder inRow(WidgetTester tester, String id, String text) {
  final row = tester.getRect(find.byKey(ValueKey(id)));
  return find.byElementPredicate((element) {
    final widget = element.widget;
    if (widget is! Text || widget.data != text) return false;
    final box = element.renderObject! as RenderBox;
    final y = box.localToGlobal(box.size.center(Offset.zero)).dy;
    return y >= row.top && y <= row.bottom;
  });
}

/// Which main page the sidebar marks as open, from the top.
int sidebarSelected(WidgetTester tester) {
  final marked = [
    for (final d in Destination.values)
      if (tester.widget(sidebarPage(d.label)) case final dynamic row
          when row.selected as bool)
        d.index,
  ];
  return marked.single;
}

Map<String, Object?> storagePool(
  String name, {
  String driver = 'btrfs',
  int? used = 10 * 1024 * 1024 * 1024,
  int? total = 100 * 1024 * 1024 * 1024,
}) => {
  'name': name,
  'driver': driver,
  'buckets': true,
  'used': used,
  'total': total,
};

Map<String, Object?> storedVolume(
  String name, {
  String pool = 'default',
  String kind = 'filesystem',
  int? size,
  List<String> instances = const [],
  List<String> profiles = const [],
}) => {
  'name': name,
  'pool': pool,
  'kind': kind,
  'size': size,
  'instances': instances,
  'profiles': profiles,
};

Map<String, Object?> storedBucket(
  String name, {
  String pool = 'default',
  int? size,
  int keys = 0,
  String? url,
}) => {'name': name, 'pool': pool, 'size': size, 'keys': keys, 'url': url};

/// `GET .../storage`, with S3 off.
Map<String, Object?> hostStorage({
  List<Map<String, Object?>> pools = const [],
  List<Map<String, Object?>> volumes = const [],
  List<Map<String, Object?>> buckets = const [],
}) => {
  'pools': pools,
  'volumes': volumes,
  'buckets': buckets,
  's3': {
    'mode': 'off',
    'address': null,
    'certificate': null,
    'network': null,
    'server_name': 'host',
  },
};

/// A row of `GET .../networks`.
/// A project as `GET …/projects` lists it; the budgets are (limit, given).
Map<String, Object?> hostProject(
  String name, {
  String description = '',
  bool separate = false,
  int instances = 0,
  int others = 0,
  (int?, int) memory = (null, 0),
  (int?, int) cpus = (null, 0),
  (int?, int) disk = (null, 0),
}) {
  Map<String, Object?> budget((int?, int) b) => {'limit': b.$1, 'given': b.$2};
  return {
    'name': name,
    'description': description,
    'separate': separate,
    'instances': instances,
    'others': others,
    'memory': budget(memory),
    'cpus': budget(cpus),
    'disk': budget(disk),
  };
}

Map<String, Object?> hostNetwork(
  String name, {
  String kind = 'bridge',
  bool managed = true,
  String? ipv4,
  String? ipv6,
  List<String> instances = const [],
  List<String> profiles = const [],
}) {
  Map<String, Object?> ip(String? address) => {
    'address': address,
    // A network that isn't managed says so too.
    'dhcp': true,
    'nat': address != null,
    'ranges': null,
  };
  return {
    'name': name,
    'kind': kind,
    'managed': managed,
    'description': '',
    'ipv4': ip(ipv4),
    'ipv6': ip(ipv6),
    'other': <String, Object?>{},
    'instances': instances,
    'profiles': profiles,
  };
}

/// `GET .../instances/{name}/editable`: the instance's own [config] and
/// [devices], and what its profiles give as [inherited], a device's properties
/// with the profile it comes from.
Map<String, Object?> editable({
  String version = 'v1',
  String kind = 'container',
  String description = '',
  List<String> profiles = const ['default'],
  Map<String, String> config = const {},
  Map<String, Map<String, String>> devices = const {},
  Map<String, (String profile, Map<String, String> props)> inherited = const {},
  List<(String pci, String name)> gpus = const [],
  List<(String driver, bool renders)>? builtInGpus,
}) {
  List<Map<String, Object?>> entries(Map<String, String> map) => [
    for (final MapEntry(:key, :value) in map.entries)
      {'key': key, 'value': value},
  ];
  return {
    'version': version,
    'kind': kind,
    'running': true,
    'description': description,
    'ephemeral': false,
    'profiles': profiles,
    'config': entries(config),
    'devices': [
      for (final MapEntry(:key, :value) in devices.entries)
        {'name': key, 'props': entries(value)},
    ],
    'inherited': [
      for (final MapEntry(:key, value: (profile, props)) in inherited.entries)
        {'name': key, 'profile': profile, 'props': entries(props)},
    ],
    'gpus': [
      for (final (pci, name) in gpus) {'pci': pci, 'name': name},
    ],
    if (builtInGpus != null)
      'built_in_gpus': [
        for (final (driver, renders) in builtInGpus)
          {'driver': driver, 'renders': renders},
      ],
  };
}
