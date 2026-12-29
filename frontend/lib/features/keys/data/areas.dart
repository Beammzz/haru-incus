import '../../../api/incus_ui_api.dart';

/// Identifiers for the ten API key permission areas, in spec order.
enum AreaId {
  hosts,
  instances,
  settings,
  logs,
  systemLogs,
  snippets,
  updates,
  delete,
  shell,
  hostShell,
}

/// Metadata and mapping for one permission area of an API key.
class KeyArea {
  const KeyArea({
    required this.id,
    required this.title,
    this.note,
    required this.levels,
    this.risky = false,
    this.warning,
  });

  final AreaId id;
  final String title;
  final String? note;

  /// Allowed levels for this area. Toggle areas use `[Level.none, Level.write]`.
  final List<Level> levels;

  /// Whether turning on the highest level (`Level.write`) is marked `(!)` and
  /// opens [warning] first.
  final bool risky;

  /// Short warning shown before turning on a risky level.
  final String? warning;

  /// True for off/on areas (`delete`, `shell`, `host_shell`).
  bool get isToggle => levels.length == 2 && levels.last == Level.write;

  /// True when selecting [level] enables a risky `(!)` permission.
  bool isRiskyLevel(Level level) => risky && level == Level.write;

  /// Label for one of [levels].
  String labelFor(Level level) {
    if (isToggle) {
      return level == Level.write ? 'On' : 'Off';
    }
    return switch (level) {
      Level.none => 'None',
      Level.read => 'Read',
      Level.write => 'Write',
    };
  }

  /// Current level of this area from [permissions] and [hostShellOn].
  Level read(Permissions permissions, {required bool hostShellOn}) =>
      switch (id) {
        AreaId.hosts => _fromReadLevel(permissions.hosts),
        AreaId.instances => permissions.instances,
        AreaId.settings => _fromReadLevel(permissions.settings),
        AreaId.logs => _fromReadLevel(permissions.logs),
        AreaId.systemLogs => _fromReadLevel(permissions.systemLogs),
        AreaId.snippets => permissions.snippets,
        AreaId.updates => permissions.updates,
        AreaId.delete => permissions.delete ? Level.write : Level.none,
        AreaId.shell => permissions.shell ? Level.write : Level.none,
        AreaId.hostShell => hostShellOn ? Level.write : Level.none,
      };

  /// Returns a copy of [permissions] with this area set to [level].
  /// For [AreaId.hostShell], returns [permissions] unchanged (caller updates
  /// its `hostShell` flag separately).
  Permissions apply(Permissions permissions, Level level) => Permissions(
    hosts: id == AreaId.hosts ? _toReadLevel(level) : permissions.hosts,
    instances: id == AreaId.instances ? level : permissions.instances,
    settings: id == AreaId.settings
        ? _toReadLevel(level)
        : permissions.settings,
    logs: id == AreaId.logs ? _toReadLevel(level) : permissions.logs,
    systemLogs: id == AreaId.systemLogs
        ? _toReadLevel(level)
        : permissions.systemLogs,
    snippets: id == AreaId.snippets ? level : permissions.snippets,
    updates: id == AreaId.updates ? level : permissions.updates,
    delete: id == AreaId.delete ? level == Level.write : permissions.delete,
    shell: id == AreaId.shell ? level == Level.write : permissions.shell,
  );

  /// Builds a minimal [UpdateKey] changing only this area, so `PATCH` sends
  /// nothing else of the key.
  UpdateKey patch(Level level) => switch (id) {
    AreaId.hosts => UpdateKey(
      permissions: PermissionsUpdate(hosts: _toReadLevel(level)),
    ),
    AreaId.instances => UpdateKey(
      permissions: PermissionsUpdate(instances: level),
    ),
    AreaId.settings => UpdateKey(
      permissions: PermissionsUpdate(settings: _toReadLevel(level)),
    ),
    AreaId.logs => UpdateKey(
      permissions: PermissionsUpdate(logs: _toReadLevel(level)),
    ),
    AreaId.systemLogs => UpdateKey(
      permissions: PermissionsUpdate(systemLogs: _toReadLevel(level)),
    ),
    AreaId.snippets => UpdateKey(
      permissions: PermissionsUpdate(snippets: level),
    ),
    AreaId.updates => UpdateKey(permissions: PermissionsUpdate(updates: level)),
    AreaId.delete => UpdateKey(
      permissions: PermissionsUpdate(delete: level == Level.write),
    ),
    AreaId.shell => UpdateKey(
      permissions: PermissionsUpdate(shell: level == Level.write),
    ),
    AreaId.hostShell => UpdateKey(hostShell: level == Level.write),
  };
}

Level _fromReadLevel(ReadLevel level) => switch (level) {
  ReadLevel.none => Level.none,
  ReadLevel.read => Level.read,
};

ReadLevel _toReadLevel(Level level) =>
    level == Level.none ? ReadLevel.none : ReadLevel.read;

const _readOnly = [Level.none, Level.read];
const _readWrite = [Level.none, Level.read, Level.write];
const _toggle = [Level.none, Level.write];

/// Every permission area in the spec's exact order and titles.
const areas = <KeyArea>[
  KeyArea(id: AreaId.hosts, title: 'Hosts and status', levels: _readOnly),
  KeyArea(
    id: AreaId.instances,
    title: 'Containers and VMs',
    levels: _readWrite,
  ),
  KeyArea(
    id: AreaId.settings,
    title: 'Container settings',
    note: 'Config and devices can hold passwords or addresses.',
    levels: _readOnly,
  ),
  KeyArea(
    id: AreaId.logs,
    title: 'Container logs',
    note: 'Logs can hold passwords or addresses.',
    levels: _readOnly,
  ),
  KeyArea(
    id: AreaId.systemLogs,
    title: 'System logs',
    note: 'Logs can hold passwords or addresses.',
    levels: _readOnly,
  ),
  KeyArea(
    id: AreaId.snippets,
    title: 'Cloud-init snippets',
    note: 'A changed text runs in the next container made from it.',
    levels: _readWrite,
  ),
  KeyArea(
    id: AreaId.updates,
    title: 'Host updates and power',
    levels: _readWrite,
    risky: true,
    warning: 'Can update, roll back, reboot and shut down the selected hosts.',
  ),
  KeyArea(
    id: AreaId.delete,
    title: 'Delete and restore',
    levels: _toggle,
    risky: true,
    warning: 'Can delete containers, VMs and snapshots, and restore snapshots.',
  ),
  KeyArea(
    id: AreaId.shell,
    title: 'Container shell and files',
    levels: _toggle,
    risky: true,
    warning: 'Can read and change everything in the containers.',
  ),
  KeyArea(
    id: AreaId.hostShell,
    title: 'Host shell and files',
    levels: _toggle,
    risky: true,
    warning: "Full control of the host. The other switches can't limit it.",
  ),
];
