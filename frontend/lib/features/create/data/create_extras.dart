import 'package:flutter/foundation.dart' show UniqueKey;

import '../../../api/incus_ui_api.dart';
import 'compute_limits.dart';
import 'create_form.dart';

/// What kind of extra device can be added while creating an instance.
enum ExtraDeviceKind { volume, hostPath, nic, portForward, gpu }

/// One extra device to attach on creation.
class ExtraDeviceRow {
  ExtraDeviceRow({
    this.name = '',
    this.kind = ExtraDeviceKind.volume,
    this.pool,
    this.source = '',
    this.path = '',
    this.readonly = false,
    this.network = '',
    this.managed = true,
    this.ipv4 = '',
    this.mac = '',
    this.protocol = PortProtocol.tcp,
    this.listenAddress = '0.0.0.0',
    this.listenPort = '',
    this.connectPort = '',
    this.pci,
  });

  final id = UniqueKey();
  String name;
  ExtraDeviceKind kind;

  // Volume & HostPath
  String? pool;
  String source;
  String path;
  bool readonly;

  // NIC
  String network;
  bool managed;
  String ipv4;
  String mac;

  // PortForward
  PortProtocol protocol;
  String listenAddress;
  String listenPort;
  String connectPort;

  // GPU (null = all GPUs)
  String? pci;

  /// Human-readable one-line summary of this device.
  String summary() => switch (kind) {
    ExtraDeviceKind.volume =>
      '${pool == null ? source : '$pool/$source'} → $path'
          '${readonly ? ' (ro)' : ''}',
    ExtraDeviceKind.hostPath => '$source → $path${readonly ? ' (ro)' : ''}',
    ExtraDeviceKind.nic =>
      '$network${managed ? '' : ' (bridge)'}'
          '${ipv4.trim().isEmpty ? '' : ' · ${ipv4.trim()}'}',
    ExtraDeviceKind.portForward =>
      '${protocol.name.toUpperCase()} '
          '${listenAddress.trim()}:${listenPort.trim()} → ${connectPort.trim()}',
    ExtraDeviceKind.gpu => pci == null ? 'All GPUs' : 'GPU $pci',
  };

  /// Whether this device opens access to the host (requires a fresh TOTP).
  bool get opensHost =>
      kind == ExtraDeviceKind.hostPath || kind == ExtraDeviceKind.gpu;

  CreateDevice toApi() => CreateDevice(
    name: name.trim(),
    device: switch (kind) {
      ExtraDeviceKind.volume => CreateDeviceSpecVolume(
        kind: CreateDeviceSpecVolumeKind.volume,
        pool: pool!,
        source: source.trim(),
        path: path.trim(),
        readonly: readonly,
      ),
      ExtraDeviceKind.hostPath => CreateDeviceSpecHostPath(
        kind: CreateDeviceSpecHostPathKind.hostPath,
        source: source.trim(),
        path: path.trim(),
        readonly: readonly,
      ),
      ExtraDeviceKind.nic => CreateDeviceSpecNic(
        kind: CreateDeviceSpecNicKind.nic,
        network: network.trim(),
        managed: managed,
        ipv4: managed && ipv4.trim().isNotEmpty ? ipv4.trim() : null,
        mac: mac.trim().isEmpty ? null : mac.trim(),
      ),
      ExtraDeviceKind.portForward => CreateDeviceSpecPortForward(
        kind: CreateDeviceSpecPortForwardKind.portForward,
        protocol: protocol,
        listenAddress: listenAddress.trim(),
        listenPort: int.parse(listenPort.trim()),
        connectPort: int.parse(connectPort.trim()),
      ),
      ExtraDeviceKind.gpu => CreateDeviceSpecGpu(
        kind: CreateDeviceSpecGpuKind.gpu,
        pci: pci?.trim().isEmpty == true ? null : pci?.trim(),
      ),
    },
  );
}

/// One raw Incus config key-value pair.
class RawConfigRow extends FormRow {
  RawConfigRow({this.key = '', this.value = ''});

  String key;
  String value;

  @override
  bool get isBlank => key.trim().isEmpty && value.isEmpty;
}

final _deviceName = RegExp(r'^[A-Za-z0-9][A-Za-z0-9._-]{0,62}$');
final _control = RegExp(r'[\x00-\x1f\x7f-\x9f]');
final _controlButTab = RegExp(r'[\x00-\x08\x0a-\x1f\x7f-\x9f]');
final _controlButMultiline = RegExp(r'[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]');
final _ipv4Pattern = RegExp(
  r'^(25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)(\.(25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)){3}$',
);
final _macPattern = RegExp(r'^([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}$');
final _pciPattern = RegExp(r'^[0-9A-Fa-f:.]+$');

const _hiddenPrefixes = ['volatile.', 'image.', 'user.incusui.'];
const _multilinePrefixes = [
  'raw.',
  'cloud-init.',
  'user.',
  'security.syscalls.',
  'systemd.credential.',
  'systemd.credential-binary.',
  'smbios11.',
  'initial.secureboot.',
  'initial.nvram.',
];

bool _opensHostKey(String key, String value) {
  if (key == 'security.privileged') {
    return const {'true', '1', 'yes', 'on'}.contains(value.toLowerCase());
  }
  return key == 'linux.kernel_modules' ||
      key == 'security.idmap.base' ||
      key.startsWith('raw.') ||
      key.startsWith('security.syscalls.intercept.') ||
      key.startsWith('security.bpffs.delegate_');
}

bool _validIp(String text) {
  final t = text.trim();
  if (_ipv4Pattern.hasMatch(t)) return true;
  // Simple IPv6 check (e.g. `::`, `::1`, `fe80::1`).
  return Uri.tryParse('http://[$t]') != null && t.contains(':');
}

int? _validPort(String text) {
  final p = int.tryParse(text.trim());
  return p != null && p >= 1 && p <= 65535 ? p : null;
}

bool _absolute(String path) =>
    path.startsWith('/') && !path.split('/').contains('..');

/// Shared optional settings for any new instance: description, ordered
/// profiles, extra devices, boot & security settings, and raw config.
class CreateExtras {
  String description = '';

  /// Ordered list of profiles. Always keeps at least one when the host has any.
  final List<String> profiles = ['default'];

  /// Extra devices attached on creation.
  final List<ExtraDeviceRow> extraDevices = [];

  // Structured boot & security settings (null = leave to profile / default).
  /// `null`, `'true'`, `'false'`, or `'last-state'`.
  String? autostart;
  String autostartPriority = '';
  String autostartDelay = '';
  bool? nesting;
  bool? privileged;
  bool? deleteProtection;
  bool? secureBoot;

  /// Raw Incus config key-value pairs.
  final List<RawConfigRow> rawConfig = [];

  bool get hasInput =>
      description.trim().isNotEmpty ||
      profiles.length != 1 ||
      profiles.first != 'default' ||
      extraDevices.isNotEmpty ||
      autostart != null ||
      autostartPriority.trim().isNotEmpty ||
      autostartDelay.trim().isNotEmpty ||
      nesting != null ||
      privileged != null ||
      deleteProtection != null ||
      secureBoot != null ||
      rawConfig.any((r) => !r.isBlank);

  /// Whether any structured setting or raw config entry is set.
  bool get hasAdvanced =>
      autostart != null ||
      autostartPriority.trim().isNotEmpty ||
      autostartDelay.trim().isNotEmpty ||
      nesting != null ||
      privileged != null ||
      deleteProtection != null ||
      secureBoot != null ||
      rawConfig.any((r) => !r.isBlank);

  /// Keep only profiles and host-bound device targets that exist on the new
  /// host.
  void useHost(HostOptions options) {
    if (options.profiles.isNotEmpty) {
      final available = options.profiles.toSet();
      profiles.retainWhere(available.contains);
      if (profiles.isEmpty) {
        profiles.add(
          options.profiles.contains('default')
              ? 'default'
              : options.profiles.first,
        );
      }
    }
    final volumes = {for (final v in options.volumes) '${v.pool}/${v.name}'};
    final networks = options.networks.toSet();
    final gpus = {for (final g in options.gpus ?? const <Gpu>[]) g.pci};
    for (final dev in extraDevices) {
      switch (dev.kind) {
        case ExtraDeviceKind.volume:
          if (!volumes.contains('${dev.pool ?? ''}/${dev.source}')) {
            dev
              ..pool = null
              ..source = '';
          }
        case ExtraDeviceKind.nic:
          if (dev.managed && !networks.contains(dev.network)) {
            dev.network = '';
          }
        case ExtraDeviceKind.gpu:
          final known = gpus.isNotEmpty || options.builtInGpus != null;
          if (dev.pci != null && known && !gpus.contains(dev.pci)) {
            dev.pci = null;
          }
        case ExtraDeviceKind.hostPath || ExtraDeviceKind.portForward:
          break;
      }
    }
  }

  /// Whether anything in these extras opens access to the host (so the hub
  /// will ask for a fresh TOTP code).
  bool needsHostAccess({required bool isVm, required bool fromIso}) {
    if (!isVm && privileged == true) return true;
    if (extraDevices.any((d) => d.opensHost)) return true;
    for (final row in rawConfig) {
      if (row.isBlank) continue;
      if (_opensHostKey(row.key.trim(), row.value)) return true;
    }
    return false;
  }

  /// Structured Boot & Security entries combined with raw config rows.
  List<ConfigEntry>? toConfigEntries({
    required bool isVm,
    required bool fromIso,
  }) {
    final out = <ConfigEntry>[];
    if (autostart case final v?) {
      out.add(ConfigEntry(key: 'boot.autostart', value: v));
    }
    if (autostartPriority.trim().isNotEmpty) {
      out.add(
        ConfigEntry(
          key: 'boot.autostart.priority',
          value: autostartPriority.trim(),
        ),
      );
    }
    if (autostartDelay.trim().isNotEmpty) {
      out.add(
        ConfigEntry(key: 'boot.autostart.delay', value: autostartDelay.trim()),
      );
    }
    if (!isVm && nesting != null) {
      out.add(ConfigEntry(key: 'security.nesting', value: '$nesting'));
    }
    if (!isVm && privileged != null) {
      out.add(ConfigEntry(key: 'security.privileged', value: '$privileged'));
    }
    if (deleteProtection != null) {
      out.add(
        ConfigEntry(
          key: 'security.protection.delete',
          value: '$deleteProtection',
        ),
      );
    }
    if (isVm && !fromIso && secureBoot != null) {
      out.add(ConfigEntry(key: 'security.secureboot', value: '$secureBoot'));
    }
    for (final row in rawConfig) {
      if (row.isBlank) continue;
      out.add(ConfigEntry(key: row.key.trim(), value: row.value));
    }
    return out.isEmpty ? null : out;
  }

  List<CreateDevice>? toExtraDevices() =>
      extraDevices.isEmpty ? null : [for (final d in extraDevices) d.toApi()];

  /// What the hub would refuse, keyed by field.
  Map<String, String> errors({required bool isVm, required bool fromIso}) {
    final out = <String, String>{};
    void refuse(String field, String why) => out.putIfAbsent(field, () => why);

    if (_controlButMultiline.hasMatch(description)) {
      refuse('description', 'Has control characters.');
    }
    if (profiles.isEmpty) {
      refuse('profiles', 'Pick at least one profile.');
    }
    if (autostartPriority.trim().isNotEmpty &&
        wholeNumber(autostartPriority, 0, 100000) == null) {
      refuse('autostart.priority', 'A whole number from 0 to 100000.');
    }
    if (autostartDelay.trim().isNotEmpty &&
        wholeNumber(autostartDelay, 0, 86400) == null) {
      refuse('autostart.delay', 'A whole number from 0 to 86400.');
    }

    // Track keys already emitted by structured settings so duplicates are
    // caught before sending.
    final usedKeys = <String>{
      if (autostart != null) 'boot.autostart',
      if (autostartPriority.trim().isNotEmpty) 'boot.autostart.priority',
      if (autostartDelay.trim().isNotEmpty) 'boot.autostart.delay',
      if (!isVm && nesting != null) 'security.nesting',
      if (!isVm && privileged != null) 'security.privileged',
      if (deleteProtection != null) 'security.protection.delete',
      if (isVm && !fromIso && secureBoot != null) 'security.secureboot',
    };
    for (final (i, row) in rawConfig.indexed) {
      if (row.isBlank) continue;
      final key = row.key.trim();
      if (key.isEmpty || _control.hasMatch(key)) {
        refuse('config.$i.key', 'Not a config key name.');
      } else if (_hiddenPrefixes.any(key.startsWith)) {
        refuse('config.$i.key', "Can't be set here.");
      } else if (!usedKeys.add(key)) {
        refuse('config.$i.key', 'Given twice.');
      }
      final more = _multilinePrefixes.any(key.startsWith);
      final bad = more
          ? _controlButMultiline.hasMatch(row.value)
          : _controlButTab.hasMatch(row.value);
      if (bad) {
        refuse(
          'config.$i.value',
          !more && row.value.contains(RegExp(r'[\r\n]'))
              ? "Line breaks aren't allowed for this key."
              : 'Has control characters.',
        );
      }
    }

    final devNames = <String>{};
    for (final (i, dev) in extraDevices.indexed) {
      final name = dev.name.trim();
      if (!_deviceName.hasMatch(name)) {
        refuse('extra_devices.$i.name', 'Not a device name.');
      } else if (!devNames.add(name)) {
        refuse('extra_devices.$i.name', 'Given twice.');
      }
      switch (dev.kind) {
        case ExtraDeviceKind.volume:
          if (dev.pool == null || dev.source.trim().isEmpty) {
            refuse('extra_devices.$i.source', 'Pick a volume.');
          }
          if (mountPathError(dev.path) case final why?) {
            refuse('extra_devices.$i.path', why);
          }
        case ExtraDeviceKind.hostPath:
          if (_control.hasMatch(dev.source) || !_absolute(dev.source.trim())) {
            refuse(
              'extra_devices.$i.source',
              "Not an absolute path without '..'.",
            );
          }
          if (mountPathError(dev.path) case final why?) {
            refuse('extra_devices.$i.path', why);
          }
        case ExtraDeviceKind.nic:
          if (dev.network.trim().isEmpty || _control.hasMatch(dev.network)) {
            refuse('extra_devices.$i.network', 'Pick or enter a network.');
          }
          if (dev.managed &&
              dev.ipv4.trim().isNotEmpty &&
              !_ipv4Pattern.hasMatch(dev.ipv4.trim())) {
            refuse('extra_devices.$i.ipv4', 'Not an IPv4 address.');
          }
          if (dev.mac.trim().isNotEmpty &&
              !_macPattern.hasMatch(dev.mac.trim())) {
            refuse('extra_devices.$i.mac', 'Not a MAC address.');
          }
        case ExtraDeviceKind.portForward:
          if (!_validIp(dev.listenAddress)) {
            refuse('extra_devices.$i.listen_address', 'Not an IP address.');
          }
          if (_validPort(dev.listenPort) == null) {
            refuse('extra_devices.$i.listen_port', 'A port from 1 to 65535.');
          }
          if (_validPort(dev.connectPort) == null) {
            refuse('extra_devices.$i.connect_port', 'A port from 1 to 65535.');
          }
        case ExtraDeviceKind.gpu:
          if (dev.pci case final pci?
              when pci.trim().isNotEmpty && !_pciPattern.hasMatch(pci.trim())) {
            refuse('extra_devices.$i.pci', 'Not a PCI address.');
          }
      }
    }
    return out;
  }

  /// Short summary of configured Boot & Security and Raw config items.
  List<String> advancedHighlights({required bool isVm, required bool fromIso}) {
    final items = <String>[];
    if (autostart != null) {
      items.add(switch (autostart) {
        'true' => 'Autostart on',
        'false' => 'Autostart off',
        'last-state' => 'Autostart last state',
        _ => 'Autostart: $autostart',
      });
    }
    if (!isVm && nesting == true) items.add('Nesting');
    if (!isVm && privileged == true) items.add('Privileged');
    if (deleteProtection == true) items.add('Delete protection');
    if (isVm && !fromIso && secureBoot == false) items.add('Secure Boot off');
    final rawCount = rawConfig.where((r) => !r.isBlank).length;
    if (rawCount > 0) {
      items.add('$rawCount raw ${rawCount == 1 ? 'key' : 'keys'}');
    }
    return items;
  }
}

/// Validates a single [ExtraDeviceRow] in isolation (used by the Add/Edit
/// device dialog).
Map<String, String> validateSingleDevice(
  ExtraDeviceRow row, {
  required Set<String> takenNames,
}) {
  final extras = CreateExtras()..extraDevices.add(row);
  final raw = extras.errors(isVm: false, fromIso: false);
  final out = <String, String>{};
  for (final MapEntry(:key, :value) in raw.entries) {
    final stripped = key.replaceFirst('extra_devices.0.', '');
    out[stripped] = value;
  }
  final name = row.name.trim();
  if (!out.containsKey('name') && takenNames.contains(name)) {
    out['name'] = 'A device with this name already exists.';
  }
  return out;
}
