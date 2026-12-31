/// What the editor's forms change, and what they send. Nothing here is Flutter.
/// The hub's rules: backend/crates/server/src/instances/edit/.
library;

import 'package:collection/collection.dart';

import '../../../api/incus_ui_api.dart';
import '../../create/data/compute_limits.dart' show wholeNumber;
import '../../create/data/create_form.dart' show mountPathError;

const userDataKey = 'cloud-init.user-data';
const networkConfigKey = 'cloud-init.network-config';
const environment = 'environment.';

/// The config keys that have a form, besides `environment.*`.
const _formKeys = {
  'boot.autostart',
  'boot.autostart.priority',
  'boot.autostart.delay',
  'security.nesting',
  'security.privileged',
  'security.protection.delete',
  'security.secureboot',
  'snapshots.schedule',
  'snapshots.schedule.stopped',
  'snapshots.expiry',
  'snapshots.pattern',
  userDataKey,
  networkConfigKey,
};

/// What a profile's forms have besides: an instance's limits have a form of
/// their own.
const limitKeys = {'limits.memory', 'limits.cpu'};

bool hasForm(String key) =>
    _formKeys.contains(key) ||
    key.startsWith(environment) && key.length > environment.length;

/// Keys whose values often hold passwords.
bool isSecretKey(String key) =>
    key.startsWith(environment) ||
    key.startsWith('cloud-init.') ||
    key.startsWith('systemd.credential') ||
    key.startsWith('smbios11.') ||
    key == 'user.user-data' ||
    key == 'user.vendor-data';

Map<String, String> entryMap(List<ConfigEntry> entries) => {
  for (final entry in entries) entry.key: entry.value,
};

/// The settings forms' fields, as typed. A key that is absent or empty isn't
/// set.
class SettingsDraft {
  SettingsDraft.of(Editable now)
    : description = now.description,
      profiles = [...now.profiles],
      config = {
        for (final entry in now.config)
          if (hasForm(entry.key) ||
              now.kind == 'profile' && limitKeys.contains(entry.key))
            entry.key: entry.value,
      };

  String description;
  List<String> profiles;
  final Map<String, String> config;
}

/// Only what [edited] changes of [now].
SettingsUpdate settingsDiff(Editable now, SettingsDraft edited) {
  final was = SettingsDraft.of(now);
  final set = {
    for (final MapEntry(:key, :value) in edited.config.entries)
      if (value.isNotEmpty && value != was.config[key]) key: value,
  };
  final unset = [
    for (final key in was.config.keys)
      if ((edited.config[key] ?? '').isEmpty) key,
  ];
  const same = ListEquality<String>();
  return SettingsUpdate(
    version: now.version,
    description: edited.description == was.description
        ? null
        : edited.description,
    profiles: same.equals(edited.profiles, was.profiles)
        ? null
        : [...edited.profiles],
    set2: set.isEmpty ? null : set,
    unset: unset.isEmpty ? null : unset,
  );
}

extension SettingsUpdateView on SettingsUpdate {
  bool get changesNothing =>
      description == null && profiles == null && set2 == null && unset == null;
}

/// What was changed in [edited], which started from [from], on top of [to].
/// `alsoChanged` are the fields that [to] has changed too, to something else,
/// so that saving replaces it: `description`, `profiles` or a config key.
({SettingsDraft draft, Set<String> alsoChanged}) rebase(
  Editable from,
  Editable to,
  SettingsDraft edited,
) {
  final change = settingsDiff(from, edited);
  final was = SettingsDraft.of(from);
  final draft = SettingsDraft.of(to);
  const same = ListEquality<String>();
  final alsoChanged = {
    if (change.description case final mine?
        when draft.description != was.description && draft.description != mine)
      'description',
    if (change.profiles case final mine?
        when !same.equals(draft.profiles, was.profiles) &&
            !same.equals(draft.profiles, mine))
      'profiles',
    for (final key in [...?change.set2?.keys, ...?change.unset])
      if (draft.config[key] != was.config[key] &&
          draft.config[key] != change.set2?[key])
        key,
  };
  draft.config.addAll(change.set2 ?? const {});
  change.unset?.forEach(draft.config.remove);
  draft.description = change.description ?? draft.description;
  draft.profiles = change.profiles ?? draft.profiles;
  return (draft: draft, alsoChanged: alsoChanged);
}

/// What a device is to the forms.
enum DeviceKind {
  rootDisk,
  volume,
  folder,
  nic,
  portForward,
  gpu,

  /// Takes away one of a profile.
  removed,

  /// No form: it can be removed, and changed in YAML.
  other;

  /// Whether a form can make and change one.
  bool get hasForm => switch (this) {
    rootDisk || folder || nic || portForward || gpu => true,
    volume || removed || other => false,
  };
}

// `tcp:0.0.0.0:80` or `udp:[::]:53`: one port, no range or list.
final _end = RegExp(r'^(tcp|udp):(\[[^\]]*\]|[^:\[\]]*):([0-9]+)$');

/// `proto:[host]:port` in its parts, the host without brackets.
({String protocol, String host, int port})? _endOf(String? text) {
  final match = _end.firstMatch(text ?? '');
  if (match == null) return null;
  final port = wholeNumber(match.group(3)!, 1, 65535);
  if (port == null) return null;
  return (
    protocol: match.group(1)!,
    host: match.group(2)!.replaceAll(RegExp(r'[\[\]]'), ''),
    port: port,
  );
}

bool _isIpv4(String text) {
  final parts = text.split('.');
  return parts.length == 4 &&
      parts.every(
        (part) =>
            RegExp(r'^(0|[1-9][0-9]{0,2})$').hasMatch(part) &&
            int.parse(part) < 256,
      );
}

bool _isIp(String text) {
  if (_isIpv4(text)) return true;
  if (!text.contains(':') || text.contains('%')) return false;
  try {
    Uri.parseIPv6Address(text);
    return true;
  } on FormatException {
    return false;
  }
}

/// A form keeps what it doesn't show, so only a device that it can hold whole
/// is one of its kind.
DeviceKind deviceKind(Map<String, String> props) {
  String text(String key) => props[key] ?? '';
  switch (text('type')) {
    case 'none':
      return DeviceKind.removed;
    case 'gpu':
      // The form picks whole cards: a part of one has settings of its own.
      return const {'', 'physical'}.contains(text('gputype'))
          ? DeviceKind.gpu
          : DeviceKind.other;
    case 'disk':
      if (text('path') == '/') return DeviceKind.rootDisk;
      // An ISO or a block device of the host has no path in the instance.
      if (text('source').startsWith('/') && text('path').isNotEmpty) {
        return DeviceKind.folder;
      }
      return text('pool').isNotEmpty && text('source').isNotEmpty
          ? DeviceKind.volume
          : DeviceKind.other;
    case 'nic':
      final address = text('ipv4.address');
      final managed = text('network').isNotEmpty && text('nictype').isEmpty;
      if (managed) {
        return address.isEmpty || _isIpv4(address)
            ? DeviceKind.nic
            : DeviceKind.other;
      }
      final bridged = text('nictype') == 'bridged' && text('parent').isNotEmpty;
      return bridged && address.isEmpty ? DeviceKind.nic : DeviceKind.other;
    case 'proxy':
      // One that listens inside the instance goes the other way.
      if (!const {'', 'host'}.contains(text('bind'))) return DeviceKind.other;
      final listen = _endOf(props['listen']);
      final connect = _endOf(props['connect']);
      return listen != null &&
              connect != null &&
              listen.protocol == connect.protocol &&
              _isIp(listen.host)
          ? DeviceKind.portForward
          : DeviceKind.other;
    default:
      return DeviceKind.other;
  }
}

/// The size in GiB, if [size] is written as such.
int? gibOf(String? size) {
  final match = RegExp(r'^([0-9]+)GiB$').firstMatch(size ?? '');
  return match == null ? null : int.parse(match.group(1)!);
}

/// What Incus takes [text] for, if for true or false at all.
bool? boolOf(String? text) => switch (text?.toLowerCase()) {
  'true' || '1' || 'yes' || 'on' => true,
  'false' || '0' || 'no' || 'off' => false,
  _ => null,
};

/// Whether Incus takes [text] for true.
bool isOn(String? text) => boolOf(text) ?? false;

/// `boot.autostart` that starts an instance which was running.
const lastState = 'last-state';

/// A switch as it is told: what is neither on nor off is shown as it is.
String switchText(String value) => switch (boolOf(value)) {
  true => 'On',
  false => 'Off',
  null => value == lastState ? 'Last state' : value,
};

/// Whether a GPU device picks cards in a way that the form doesn't have, and
/// drops.
bool picksByOther(Map<String, String> props) =>
    const ['id', 'vendorid', 'productid'].any(props.containsKey);

/// The fields of the form of [kind], started from a device's [props], or those
/// of a new one.
Map<String, String> deviceFields(
  DeviceKind kind, [
  Map<String, String> props = const {},
]) {
  String text(String key) => props[key] ?? '';
  return switch (kind) {
    DeviceKind.rootDisk => {'size': '${gibOf(props['size']) ?? ''}'},
    DeviceKind.folder => {
      'source': text('source'),
      'path': text('path'),
      'readonly': '${isOn(props['readonly'])}',
    },
    DeviceKind.nic => {
      'network': props['network'] ?? text('parent'),
      'managed': '${props.isEmpty || text('network').isNotEmpty}',
      'ipv4': text('ipv4.address'),
      'mac': text('hwaddr'),
    },
    DeviceKind.portForward => {
      'protocol': _endOf(props['listen'])?.protocol ?? 'tcp',
      'address': _endOf(props['listen'])?.host ?? '0.0.0.0',
      'listen': '${_endOf(props['listen'])?.port ?? ''}',
      'connect': '${_endOf(props['connect'])?.port ?? ''}',
    },
    // Nothing is picked while cards are picked in another way: saving "All
    // GPUs" unasked would give the instance more of them.
    DeviceKind.gpu =>
      picksByOther(props) && text('pci').isEmpty ? {} : {'pci': text('pci')},
    DeviceKind.volume || DeviceKind.removed || DeviceKind.other => {},
  };
}

/// The [fields] of a form that started from a device with [wasProps], now that
/// it has [nowProps]: what was changed stays, the rest is taken over.
/// `alsoChanged` are the fields that the device has changed too, to something
/// else.
({Map<String, String> fields, Set<String> alsoChanged}) rebaseDevice(
  DeviceKind kind,
  Map<String, String> wasProps,
  Map<String, String> nowProps,
  Map<String, String> fields,
) {
  final was = deviceFields(kind, wasProps);
  final now = deviceFields(kind, nowProps);
  final mine = {
    for (final MapEntry(:key, :value) in fields.entries)
      if (value != was[key]) key: value,
  };
  // Which network it is comes with what kind of one.
  if (mine.containsKey('network')) mine['managed'] = fields['managed']!;
  // A GPU can be picked in ways that have no field.
  List<String?> gpu(Map<String, String> props) => [
    for (final key in const ['pci', 'id', 'vendorid', 'productid']) props[key],
  ];
  bool moved(String key) => kind == DeviceKind.gpu
      ? !const ListEquality<String?>().equals(gpu(wasProps), gpu(nowProps))
      : now[key] != was[key];
  return (
    fields: {...now, ...mine},
    alsoChanged: {
      for (final MapEntry(:key, :value) in mine.entries)
        if (key != 'managed' && moved(key) && now[key] != value) key,
    },
  );
}

final _mac = RegExp(r'^[0-9A-Fa-f]{2}(:[0-9A-Fa-f]{2}){5}$');
final _control = RegExp(r'[\x00-\x1f\x7f-\x9f]');

/// What the hub would refuse of the [fields] of [kind], by field.
Map<String, String> deviceErrors(DeviceKind kind, Map<String, String> fields) {
  String text(String key) => (fields[key] ?? '').trim();
  const port = 'A port from 1 to 65535.';
  switch (kind) {
    case DeviceKind.rootDisk:
      return {
        if (wholeNumber(text('size'), 1, 65536) == null)
          'size': 'A whole number from 1 to 65536.',
      };
    case DeviceKind.folder:
      // As typed: trimming would drop a line break unseen.
      final source = fields['source'] ?? '';
      final path = text('source');
      return {
        if (_control.hasMatch(source) ||
            !path.startsWith('/') ||
            path.split('/').contains('..'))
          'source': "Not an absolute path without '..'.",
        'path': ?mountPathError(fields['path'] ?? ''),
      };
    case DeviceKind.nic:
      final ipv4 = text('ipv4');
      final mac = text('mac');
      return {
        if (text('network').isEmpty) 'network': 'Pick a network.',
        if (ipv4.isNotEmpty && !_isIpv4(ipv4)) 'ipv4': 'Not an IPv4 address.',
        if (mac.isNotEmpty && !_mac.hasMatch(mac))
          'mac': 'Not a MAC address, such as 00:16:3e:00:00:01.',
      };
    case DeviceKind.portForward:
      return {
        if (!_isIp(text('address'))) 'address': 'Not an IP address.',
        if (wholeNumber(text('listen'), 1, 65535) == null) 'listen': port,
        if (wholeNumber(text('connect'), 1, 65535) == null) 'connect': port,
      };
    case DeviceKind.gpu ||
        DeviceKind.volume ||
        DeviceKind.removed ||
        DeviceKind.other:
      return {};
  }
}

/// Only for [fields] without [deviceErrors], of a [kind] with a form, or
/// [DeviceKind.removed].
DeviceSpec deviceSpec(DeviceKind kind, Map<String, String> fields) {
  String text(String key) => (fields[key] ?? '').trim();
  String? optional(String key) => text(key).isEmpty ? null : text(key);
  int number(String key) => int.parse(text(key));
  return switch (kind) {
    DeviceKind.rootDisk => DeviceSpecRootDisk(
      kind: DeviceSpecRootDiskKind.rootDisk,
      sizeGib: number('size'),
    ),
    DeviceKind.folder => DeviceSpecHostPath(
      kind: DeviceSpecHostPathKind.hostPath,
      source: text('source'),
      path: text('path'),
      readonly: fields['readonly'] == 'true',
    ),
    DeviceKind.nic => DeviceSpecNic(
      kind: DeviceSpecNicKind.nic,
      network: text('network'),
      managed: fields['managed'] == 'true',
      // Only a managed network gives a fixed address.
      ipv4: fields['managed'] == 'true' ? optional('ipv4') : null,
      mac: optional('mac'),
    ),
    DeviceKind.portForward => DeviceSpecPortForward(
      kind: DeviceSpecPortForwardKind.portForward,
      protocol: PortProtocol.fromJson(text('protocol')),
      listenAddress: text('address'),
      listenPort: number('listen'),
      connectPort: number('connect'),
    ),
    DeviceKind.gpu => DeviceSpecGpu(
      kind: DeviceSpecGpuKind.gpu,
      pci: optional('pci'),
    ),
    DeviceKind.removed => const DeviceSpecRemoved(
      kind: DeviceSpecRemovedKind.removed,
    ),
    DeviceKind.volume ||
    DeviceKind.other => throw ArgumentError('no form for $kind'),
  };
}

/// A device that an instance has, by itself or by a profile.
class DeviceEntry {
  const DeviceEntry({
    required this.name,
    required this.props,
    required this.own,
    this.profile,
  });

  final String name;

  /// Of the one that applies.
  final Map<String, String> props;

  /// Whether it is the instance's own.
  final bool own;

  /// The profile that has one of this name, also where an own one takes its
  /// place.
  final String? profile;

  DeviceKind get kind => deviceKind(props);
}

/// The devices that apply and those taken away, by name.
List<DeviceEntry> deviceEntries(Editable now) {
  final entries = {
    for (final d in now.inherited)
      d.name: DeviceEntry(
        name: d.name,
        props: entryMap(d.props),
        own: false,
        profile: d.profile,
      ),
  };
  for (final d in now.devices) {
    entries[d.name] = DeviceEntry(
      name: d.name,
      props: entryMap(d.props),
      own: true,
      profile: entries[d.name]?.profile,
    );
  }
  return entries.values.sortedBy((e) => e.name);
}

final _deviceName = RegExp(r'^[A-Za-z0-9][A-Za-z0-9._-]{0,62}$');

/// Why [name] can't be a new device's. One in [taken] would be replaced.
String? deviceNameError(String name, Set<String> taken) {
  if (!_deviceName.hasMatch(name)) {
    return "1 to 63 letters, digits, '.', '_' or '-', starting with a letter "
        'or digit.';
  }
  return taken.contains(name) ? 'There is already a device $name.' : null;
}

/// `eth0`, or the first number after it that isn't [taken].
String freeName(String stem, Set<String> taken) {
  var number = 0;
  while (taken.contains('$stem$number')) {
    number++;
  }
  return '$stem$number';
}
