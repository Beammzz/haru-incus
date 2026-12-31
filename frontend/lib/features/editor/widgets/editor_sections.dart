import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/app_messenger.dart';
import '../../../core/confirm.dart';
import '../../../core/reauth.dart';
import '../../../core/section.dart';
import '../../../core/tokens.dart';
import '../../hosts/data/host_view.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../instances/providers/instance_detail_provider.dart';
import '../../instances/widgets/detail/detail_placeholder.dart';
import '../../instances/widgets/detail/volumes_card.dart' show detachAsking;
import '../../projects/widgets/limits_dialog.dart';
import '../../storage/providers/storage_provider.dart';
import '../data/edit_form.dart';
import '../data/editor_target.dart';
import '../providers/editor_provider.dart';
import 'device_dialog.dart';
import 'reach_question.dart';
import 'settings_dialog.dart';

enum _ConfigSection {
  general('General', 'general'),
  devices('Devices', 'devices'),
  devicesDisk('Disk', 'devices-disk'),
  devicesNetwork('Network', 'devices-network'),
  devicesGpu('GPU', 'devices-gpu'),
  devicesProxy('Proxy', 'devices-proxy'),
  devicesOther('Other', 'devices-other'),
  resources('Resources', 'resources'),
  security('Security', 'security'),
  boot('Boot', 'boot'),
  snapshots('Snapshots', 'snapshots'),
  environment('Environment', 'environment'),
  cloudInit('Cloud-init', 'cloud-init'),
  otherSettings('Other settings', 'other-settings');

  const _ConfigSection(this.label, this.id);

  final String label;
  final String id;

  bool get isDevice => switch (this) {
    devices ||
    devicesDisk ||
    devicesNetwork ||
    devicesGpu ||
    devicesProxy ||
    devicesOther => true,
    _ => false,
  };

  Set<DeviceKind>? get deviceKinds => switch (this) {
    devicesDisk => const {
      DeviceKind.rootDisk,
      DeviceKind.volume,
      DeviceKind.folder,
    },
    devicesNetwork => const {DeviceKind.nic},
    devicesGpu => const {DeviceKind.gpu},
    devicesProxy => const {DeviceKind.portForward},
    devicesOther => const {DeviceKind.other, DeviceKind.removed},
    _ => null,
  };
}

/// What [target] is set to, section by section, each with the way to change
/// it. Nothing can be changed while the host is offline.
class EditorSections extends ConsumerStatefulWidget {
  const EditorSections({super.key, required this.target});

  final EditorTarget target;

  @override
  ConsumerState<EditorSections> createState() => _EditorSectionsState();
}

class _EditorSectionsState extends ConsumerState<EditorSections> {
  static const _navWidth = 216.0;
  static const _accentBarWidth = 3.0;

  var _section = _ConfigSection.general;
  var _devicesExpanded = true;

  @override
  Widget build(BuildContext context) {
    final target = widget.target;
    final read = ref.watch(editorProvider(target));
    final online =
        ref.watch(hostsByIdProvider)[target.hostId]?.isOnline != false;
    final now = read.value;
    final detail = target is InstanceTarget
        ? ref.watch(instanceDetailProvider(target.instance)).detail
        : null;
    void retry() => ref.invalidate(editorProvider(target));
    if (now == null) {
      final error = read.error;
      final why = !online
          ? 'the host is not online.'
          : error == null
          ? null
          : errorMessage(error);
      // What the instance's page has read can still be shown.
      if (detail != null && why != null) {
        return _ReadOnly(
          detail: detail,
          why: why,
          onRetry: online ? retry : null,
        );
      }
      return DetailPlaceholder(
        what: 'Settings',
        online: online,
        error: error,
        onRetry: retry,
      );
    }
    // The hub refuses to change what an update keeps.
    final isVersion =
        detail?.summary.previousOf != null || detail?.summary.newFor != null;
    final enabled = online && !isVersion;

    final own = entryMap(now.config);
    final effective = effectiveConfig(ref, target);
    Widget fact(String label, String key, {bool yesNo = false}) {
      final value = own[key] ?? effective[key];
      final text = value == null
          ? 'Not set'
          : yesNo
          ? switchText(value)
          : value;
      final given = value != null && !own.containsKey(key);
      return Fact(label, given ? '$text (from a profile)' : text);
    }

    void edit(SettingsSection section) => showDialog<void>(
      context: context,
      builder: (_) => SettingsDialog(target: target, section: section),
    );
    Widget editButton(SettingsSection section, String key) => OutlinedButton(
      key: ValueKey('edit-$key'),
      onPressed: enabled ? () => edit(section) : null,
      child: const Text('Edit'),
    );

    final variables = {
      ...effective,
      ...own,
    }.keys.where((k) => k.startsWith(environment)).toList()..sort();
    final others =
        {...effective, ...own}.keys
            .where(
              (k) =>
                  !hasForm(k) &&
                  !const {'limits.memory', 'limits.cpu'}.contains(k) &&
                  !k.startsWith('volatile.') &&
                  !k.startsWith('image.') &&
                  !k.startsWith('user.incusui.'),
            )
            .toList()
          ..sort();

    final selected = _section == _ConfigSection.otherSettings && others.isEmpty
        ? _ConfigSection.general
        : _section;

    Widget setting(String key, String label) {
      final value = own[key] ?? effective[key]!;
      final name = own.containsKey(key) ? label : '$label (from a profile)';
      return isSecretKey(key)
          ? _Secret(key: ValueKey(key), id: key, name: name, value: value)
          : _Row(name, Text(value));
    }

    final devices = deviceEntries(now);
    final root = devices
        .where((e) => e.kind == DeviceKind.rootDisk)
        .firstOrNull;

    Widget sectionBody() => switch (selected) {
      _ConfigSection.general => Section(
        title: 'General',
        action: editButton(SettingsSection.general, 'general'),
        children: [
          Fact(
            'Description',
            now.description.isEmpty ? 'None' : now.description,
          ),
          if (now.kind != 'profile')
            Fact(
              'Profiles',
              now.profiles.isEmpty ? 'None' : now.profiles.join(', '),
              mono: true,
            ),
        ],
      ),
      _ConfigSection.resources => Section(
        title: 'Resources',
        // An instance's limits have their own form, below.
        action: target is InstanceTarget
            ? null
            : editButton(SettingsSection.resources, 'resources'),
        children: [
          fact('Memory limit', 'limits.memory'),
          fact('CPU limit', 'limits.cpu'),
          Fact(
            'Root disk',
            root == null
                ? 'None'
                : '${root.props['size'] ?? 'No size limit'}'
                      '${root.own ? '' : ' (from profile ${root.profile})'}',
          ),
          if (target is! InstanceTarget)
            const Text('The root disk is changed in YAML.')
          else
            Wrap(
              spacing: Space.sm,
              runSpacing: Space.sm,
              children: [
                OutlinedButton(
                  key: const ValueKey('instance-limits'),
                  onPressed: enabled
                      ? () => _changeLimits(context, ref, target)
                      : null,
                  child: const Text('Change limits'),
                ),
                OutlinedButton(
                  key: const ValueKey('edit-root'),
                  onPressed: enabled && root != null
                      ? () => showDialog<void>(
                          context: context,
                          builder: (_) => DeviceDialog(
                            target: target,
                            kind: DeviceKind.rootDisk,
                            name: root.name,
                            overrides: !root.own,
                          ),
                        )
                      : null,
                  child: const Text('Change disk size'),
                ),
              ],
            ),
        ],
      ),
      _ConfigSection.boot => Section(
        title: 'Boot',
        action: editButton(SettingsSection.boot, 'boot'),
        children: [
          fact('Autostart', 'boot.autostart', yesNo: true),
          fact('Start order', 'boot.autostart.priority'),
          fact('Delay after it (s)', 'boot.autostart.delay'),
        ],
      ),
      _ConfigSection.snapshots => Section(
        title: 'Snapshots',
        action: editButton(SettingsSection.snapshots, 'snapshots'),
        children: [
          fact('Schedule', 'snapshots.schedule'),
          fact(
            'Snapshot when stopped',
            'snapshots.schedule.stopped',
            yesNo: true,
          ),
          fact('Expiry', 'snapshots.expiry'),
          fact('Name pattern', 'snapshots.pattern'),
        ],
      ),
      _ConfigSection.security => Section(
        title: 'Security',
        action: editButton(SettingsSection.security, 'security'),
        children: [
          if (now.kind != 'vm') ...[
            fact('Nesting', 'security.nesting', yesNo: true),
            fact('Privileged', 'security.privileged', yesNo: true),
          ],
          fact('Delete protection', 'security.protection.delete', yesNo: true),
          if (now.kind == 'vm' || now.kind == 'profile')
            fact('Secure Boot', 'security.secureboot', yesNo: true),
        ],
      ),
      _ConfigSection.environment => Section(
        title: 'Environment',
        action: editButton(SettingsSection.environment, 'environment'),
        rows: true,
        children: [
          if (variables.isEmpty) const _Note('No variables.'),
          for (final key in variables)
            setting(key, key.substring(environment.length)),
        ],
      ),
      _ConfigSection.cloudInit => Section(
        title: 'Cloud-init',
        action: editButton(SettingsSection.cloudInit, 'cloud-init'),
        rows: true,
        children: [
          for (final (key, label) in const [
            (userDataKey, 'User data'),
            (networkConfigKey, 'Network config'),
          ])
            own.containsKey(key) || effective.containsKey(key)
                ? setting(key, label)
                : _Row(label, const Text('Not set')),
        ],
      ),
      _ConfigSection.devices ||
      _ConfigSection.devicesDisk ||
      _ConfigSection.devicesNetwork ||
      _ConfigSection.devicesGpu ||
      _ConfigSection.devicesProxy ||
      _ConfigSection.devicesOther => _Devices(
        target: target,
        now: now,
        online: online,
        enabled: enabled,
        title: selected == _ConfigSection.devices
            ? 'Devices'
            : 'Devices — ${selected.label}',
        filter: selected.deviceKinds,
      ),
      _ConfigSection.otherSettings => Section(
        title: 'Other settings',
        rows: true,
        children: [
          const _Note('These have no form: change them in YAML.'),
          for (final key in others) setting(key, key),
        ],
      ),
    };

    final yamlButton = OutlinedButton.icon(
      key: const ValueKey('edit-yaml'),
      onPressed: enabled ? () => context.go(target.yamlPath) : null,
      icon: const Icon(Icons.code),
      label: const Text('Edit as YAML'),
    );

    final banners = <Widget>[
      if (read.hasError && !read.isLoading && online)
        Row(
          spacing: Space.sm,
          children: [
            Expanded(
              child: Text(
                "Couldn't read the settings again: "
                '${errorMessage(read.error!)}',
                style: TextStyle(color: Theme.of(context).colorScheme.error),
              ),
            ),
            TextButton(
              key: const ValueKey('read-settings'),
              onPressed: () => ref.invalidate(editorProvider(target)),
              child: const Text('Try again'),
            ),
          ],
        ),
      if (isVersion)
        const Text(
          'This is a version that an update keeps. It can’t be changed.',
        ),
    ];

    int deviceCount(_ConfigSection s) {
      final kinds = s.deviceKinds;
      if (kinds == null) return devices.length;
      return devices.where((e) => kinds.contains(e.kind)).length;
    }

    return LayoutBuilder(
      builder: (context, constraints) {
        final wide = constraints.maxWidth >= Widths.page;
        if (wide) {
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: Space.lg,
            children: [
              ...banners,
              Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: Space.xl,
                children: [
                  ConstrainedBox(
                    constraints: const BoxConstraints.tightFor(
                      width: _navWidth,
                    ),
                    child: _sidebar(
                      context,
                      selected: selected,
                      hasOthers: others.isNotEmpty,
                      deviceCount: deviceCount,
                      yamlButton: yamlButton,
                    ),
                  ),
                  Expanded(child: sectionBody()),
                ],
              ),
            ],
          );
        }
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: Space.lg,
          children: [
            ...banners,
            _chips(
              selected: selected,
              hasOthers: others.isNotEmpty,
              deviceCount: deviceCount,
            ),
            sectionBody(),
            Align(alignment: Alignment.centerLeft, child: yamlButton),
          ],
        );
      },
    );
  }

  Widget _sidebar(
    BuildContext context, {
    required _ConfigSection selected,
    required bool hasOthers,
    required int Function(_ConfigSection) deviceCount,
    required Widget yamlButton,
  }) {
    final scheme = Theme.of(context).colorScheme;
    Widget item(
      _ConfigSection section, {
      bool indent = false,
      int? count,
      Widget? leading,
    }) {
      final active = selected == section;
      return Material(
        color: active ? scheme.surfaceContainerHighest : Colors.transparent,
        borderRadius: BorderRadius.circular(Corner.sm),
        child: InkWell(
          key: ValueKey('section-${section.id}'),
          borderRadius: BorderRadius.circular(Corner.sm),
          onTap: () => setState(() => _section = section),
          child: Container(
            decoration: active
                ? BoxDecoration(
                    border: Border(
                      left: BorderSide(
                        color: scheme.primary,
                        width: _accentBarWidth,
                      ),
                    ),
                  )
                : null,
            padding: EdgeInsets.fromLTRB(
              indent ? Space.xl : Space.md,
              Space.sm,
              Space.md,
              Space.sm,
            ),
            child: Row(
              spacing: Space.sm,
              children: [
                ?leading,
                Expanded(
                  child: Text(
                    section.label,
                    style: active
                        ? TextStyle(
                            fontWeight: Weights.heading,
                            color: scheme.onSurface,
                          )
                        : TextStyle(color: scheme.onSurfaceVariant),
                  ),
                ),
                if (count != null && count > 0)
                  Text(
                    '$count',
                    style: Theme.of(context).textTheme.bodySmall
                        ?.copyWith(color: scheme.onSurfaceVariant),
                  ),
              ],
            ),
          ),
        ),
      );
    }

    const deviceSubs = [
      _ConfigSection.devicesDisk,
      _ConfigSection.devicesNetwork,
      _ConfigSection.devicesGpu,
      _ConfigSection.devicesProxy,
      _ConfigSection.devicesOther,
    ];

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Space.xs,
      children: [
        item(_ConfigSection.general),
        Row(
          children: [
            IconButton(
              key: const ValueKey('toggle-devices-nav'),
              visualDensity: VisualDensity.compact,
              iconSize: Sizes.iconSmall,
              tooltip: _devicesExpanded ? 'Collapse devices' : 'Expand devices',
              onPressed: () =>
                  setState(() => _devicesExpanded = !_devicesExpanded),
              icon: Icon(
                _devicesExpanded ? Icons.expand_more : Icons.chevron_right,
              ),
            ),
            Expanded(
              child: item(
                _ConfigSection.devices,
                count: deviceCount(_ConfigSection.devices),
              ),
            ),
          ],
        ),
        if (_devicesExpanded)
          for (final sub in deviceSubs)
            item(sub, indent: true, count: deviceCount(sub)),
        item(_ConfigSection.resources),
        item(_ConfigSection.security),
        item(_ConfigSection.boot),
        item(_ConfigSection.snapshots),
        item(_ConfigSection.environment),
        item(_ConfigSection.cloudInit),
        if (hasOthers) item(_ConfigSection.otherSettings),
        const Divider(),
        yamlButton,
      ],
    );
  }

  Widget _chips({
    required _ConfigSection selected,
    required bool hasOthers,
    required int Function(_ConfigSection) deviceCount,
  }) {
    final top = [
      _ConfigSection.general,
      _ConfigSection.devices,
      _ConfigSection.resources,
      _ConfigSection.security,
      _ConfigSection.boot,
      _ConfigSection.snapshots,
      _ConfigSection.environment,
      _ConfigSection.cloudInit,
      if (hasOthers) _ConfigSection.otherSettings,
    ];
    const deviceFilters = [
      (_ConfigSection.devices, 'All'),
      (_ConfigSection.devicesDisk, 'Disk'),
      (_ConfigSection.devicesNetwork, 'Network'),
      (_ConfigSection.devicesGpu, 'GPU'),
      (_ConfigSection.devicesProxy, 'Proxy'),
      (_ConfigSection.devicesOther, 'Other'),
    ];
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Space.sm,
      children: [
        SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          child: Row(
            spacing: Space.sm,
            children: [
              for (final section in top)
                ChoiceChip(
                  key: ValueKey('section-${section.id}'),
                  label: Text(section.label),
                  selected: section == _ConfigSection.devices
                      ? selected.isDevice
                      : selected == section,
                  onSelected: (_) => setState(() => _section = section),
                ),
            ],
          ),
        ),
        if (selected.isDevice)
          SingleChildScrollView(
            scrollDirection: Axis.horizontal,
            child: Row(
              spacing: Space.sm,
              children: [
                for (final (section, label) in deviceFilters)
                  ChoiceChip(
                    key: ValueKey('device-filter-${section.id}'),
                    label: Text(
                      deviceCount(section) > 0 &&
                              section != _ConfigSection.devices
                          ? '$label (${deviceCount(section)})'
                          : label,
                    ),
                    selected: selected == section,
                    onSelected: (_) => setState(() => _section = section),
                  ),
              ],
            ),
          ),
      ],
    );
  }

  void _changeLimits(
    BuildContext context,
    WidgetRef ref,
    InstanceTarget target,
  ) {
    final instance = target.instance;
    final actions = ref.read(editorActionsProvider);
    showDialog<void>(
      context: context,
      builder: (_) => LimitsDialog(
        (hostId: instance.hostId, project: instance.project),
        instance: instance.name,
        onDone: () => actions.changed(target),
        onFailed: () => actions.changed(target),
      ),
    );
  }
}

/// The config and devices, profiles included, while what can be edited isn't
/// known.
class _ReadOnly extends StatelessWidget {
  const _ReadOnly({
    required this.detail,
    required this.why,
    required this.onRetry,
  });

  final InstanceDetail detail;

  /// Why editing is off.
  final String why;

  /// Null while a read can't work.
  final VoidCallback? onRetry;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    spacing: Space.lg,
    children: [
      Row(
        spacing: Space.sm,
        children: [
          Expanded(child: Text('Editing is off: $why')),
          if (onRetry != null)
            TextButton(
              key: const ValueKey('read-settings'),
              onPressed: onRetry,
              child: const Text('Try again'),
            ),
        ],
      ),
      Section(
        title: 'Config',
        rows: true,
        children: [
          if (detail.config.isEmpty) const _Note('Nothing set.'),
          for (final ConfigEntry(:key, :value) in detail.config)
            isSecretKey(key)
                ? _Secret(key: ValueKey(key), id: key, name: key, value: value)
                : _Row(key, Text(value)),
        ],
      ),
      for (final device in detail.devices)
        Section(
          title: 'Device ${device.name}',
          rows: true,
          children: [
            for (final prop in device.props) _Row(prop.key, Text(prop.value)),
          ],
        ),
    ],
  );
}

/// A line of text in a section of rows.
class _Note extends StatelessWidget {
  const _Note(this.text);

  final String text;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.symmetric(
      horizontal: Space.lg,
      vertical: Space.sm,
    ),
    child: Text(
      text,
      style: TextStyle(color: Theme.of(context).colorScheme.onSurfaceVariant),
    ),
  );
}

/// A name and its value, as Incus writes them.
class _Row extends StatelessWidget {
  const _Row(this.name, this.value);

  final String name;
  final Widget value;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.symmetric(
      horizontal: Space.lg,
      vertical: Space.sm,
    ),
    child: DefaultTextStyle.merge(
      style: codeStyle,
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: Space.md,
        children: [
          Expanded(
            flex: 2,
            child: Text(
              name,
              style: TextStyle(
                color: Theme.of(context).colorScheme.onSurfaceVariant,
              ),
            ),
          ),
          Expanded(flex: 3, child: value),
        ],
      ),
    ),
  );
}

/// A value that is hidden until it is tapped.
class _Secret extends StatefulWidget {
  const _Secret({
    super.key,
    required this.id,
    required this.name,
    required this.value,
  });

  /// The config key.
  final String id;
  final String name;
  final String value;

  @override
  State<_Secret> createState() => _SecretState();
}

class _SecretState extends State<_Secret> {
  bool _shown = false;

  @override
  Widget build(BuildContext context) => _Row(
    widget.name,
    InkWell(
      key: ValueKey('reveal:${widget.id}'),
      onTap: () => setState(() => _shown = !_shown),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: Space.sm,
        children: [
          Flexible(child: Text(_shown ? widget.value : '••••••')),
          Icon(
            _shown ? Icons.visibility_off : Icons.visibility,
            size: Sizes.iconSmall,
            semanticLabel: _shown ? 'Hide' : 'Show',
          ),
        ],
      ),
    ),
  );
}

/// Every device that applies, with what can be done to each.
class _Devices extends ConsumerStatefulWidget {
  const _Devices({
    required this.target,
    required this.now,
    required this.online,
    required this.enabled,
    this.title = 'Devices',
    this.filter,
  });

  final EditorTarget target;
  final Editable now;

  /// Whether the host is.
  final bool online;

  /// Whether anything can be changed.
  final bool enabled;

  final String title;
  final Set<DeviceKind>? filter;

  @override
  ConsumerState<_Devices> createState() => _DevicesState();
}

class _DevicesState extends ConsumerState<_Devices> {
  /// The device that is being removed. One at a time: each changes the version.
  String? _busy;

  bool get _enabled => widget.enabled && _busy == null;

  @override
  Widget build(BuildContext context) {
    final all = deviceEntries(widget.now);
    final filter = widget.filter;
    final entries = filter == null
        ? all
        : all.where((e) => filter.contains(e.kind)).toList();
    final target = widget.target;
    // Only for the volumes' kinds; an offline host isn't asked.
    final storage =
        widget.online && entries.any((e) => e.kind == DeviceKind.volume)
        ? ref.watch(storageProvider(target.hostId)).value
        : null;
    return Section(
      title: widget.title,
      action: PopupMenuButton<VoidCallback>(
        key: const ValueKey('add-device'),
        tooltip: 'Add a device',
        icon: const Icon(Icons.add),
        enabled: _enabled,
        // Over the sidebar too: a press there closes it.
        useRootNavigator: true,
        onSelected: (run) => run(),
        itemBuilder: (_) => [
          if (target is InstanceTarget)
            PopupMenuItem(
              key: const ValueKey('add-volume'),
              value: () => _show(AttachVolumeDialog(target: target)),
              child: const Text('Volume'),
            ),
          for (final (key, label, kind) in const [
            ('add-folder', 'Folder of the host', DeviceKind.folder),
            ('add-nic', 'Network card', DeviceKind.nic),
            ('add-port', 'Port forward', DeviceKind.portForward),
            ('add-gpu', 'GPU', DeviceKind.gpu),
          ])
            PopupMenuItem(
              key: ValueKey(key),
              value: () => _show(DeviceDialog(target: target, kind: kind)),
              child: Text(label),
            ),
        ],
      ),
      rows: true,
      children: [
        if (_busy != null) const LinearProgressIndicator(),
        if (entries.isEmpty) const _Note('No devices.'),
        for (final entry in entries) _row(entry, storage),
      ],
    );
  }

  void _show(Widget dialog) =>
      showDialog<void>(context: context, builder: (_) => dialog);

  Widget _row(DeviceEntry entry, HostStorage? storage) {
    final DeviceEntry(:name, :own, :profile, :kind) = entry;
    final target = widget.target;
    final iso = _isIso(entry, storage);
    final muted = TextStyle(
      color: Theme.of(context).colorScheme.onSurfaceVariant,
    );
    final origin = switch ((own, profile)) {
      (true, null) => null,
      (false, _) => 'from profile $profile',
      (true, _) =>
        kind == DeviceKind.removed
            ? 'profile $profile has it'
            : 'in place of the one of profile $profile',
    };

    Widget button(String action, String label, VoidCallback run) => TextButton(
      key: ValueKey('$action:$name'),
      onPressed: _enabled ? run : null,
      child: Text(label),
    );
    void form({bool overrides = false}) => _show(
      DeviceDialog(
        target: target,
        kind: kind,
        name: name,
        overrides: overrides,
      ),
    );

    // The hub's forms don't write these to a profile.
    final yamlOnly =
        target is! InstanceTarget &&
        (kind == DeviceKind.volume || kind == DeviceKind.rootDisk);
    final buttons = <Widget>[
      if (own && kind.hasForm && kind != DeviceKind.rootDisk)
        button('edit', 'Edit', form),
      if (own && kind == DeviceKind.volume && target is InstanceTarget)
        button('detach', iso ? 'Eject' : 'Detach', () {
          _detach(target, entry, iso: iso);
        })
      else if (own && kind == DeviceKind.removed && profile != null)
        button('restore', 'Restore', () => _remove(entry, restores: true))
      // Without its own root disk, an instance needs one of a profile.
      else if (own && (kind != DeviceKind.rootDisk || profile != null))
        button('remove', 'Remove', () => _remove(entry)),
      // A `none` of a profile takes nothing this instance could.
      if (!own &&
          kind != DeviceKind.rootDisk &&
          kind != DeviceKind.removed) ...[
        if (kind.hasForm)
          button('override', 'Override', () => form(overrides: true)),
        button('drop', 'Remove from this instance', () => _takeAway(entry)),
      ],
    ];
    if (yamlOnly) buttons.clear();

    return Padding(
      key: ValueKey('device-row:$name'),
      padding: const EdgeInsets.symmetric(
        horizontal: Space.lg,
        vertical: Space.sm,
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(name, style: codeStyle),
          Text(
            kind == DeviceKind.removed && target is! InstanceTarget
                ? 'Takes away one of an earlier profile'
                : _summary(entry, iso: iso),
          ),
          if (origin != null) Text(origin, style: muted),
          if (yamlOnly) Text('Changed in YAML.', style: muted),
          if (buttons.isNotEmpty)
            Wrap(alignment: WrapAlignment.end, children: buttons),
        ],
      ),
    );
  }

  static bool _isIso(DeviceEntry entry, HostStorage? storage) =>
      entry.kind == DeviceKind.volume &&
      storage?.volumes
              .where(
                (v) =>
                    v.pool == entry.props['pool'] &&
                    v.name == entry.props['source'],
              )
              .firstOrNull
              ?.kind ==
          StoredKind.iso;

  static String _summary(DeviceEntry entry, {required bool iso}) {
    final props = entry.props;
    String text(String key) => props[key] ?? '';
    switch (entry.kind) {
      case DeviceKind.rootDisk:
        return [
          'Root disk',
          if (text('size').isNotEmpty) text('size'),
          if (text('pool').isNotEmpty) 'pool ${text('pool')}',
        ].join(' · ');
      case DeviceKind.volume:
        final at = text('path').isEmpty ? '' : ' at ${text('path')}';
        return '${iso ? 'ISO' : 'Volume'} ${text('source')} '
            '(pool ${text('pool')})$at';
      case DeviceKind.folder:
        return 'Folder ${text('source')} at ${text('path')}'
            '${isOn(props['readonly']) ? ', read only' : ''}';
      case DeviceKind.nic:
        final network = text('network').isEmpty
            ? text('parent')
            : text('network');
        return [
          'Network card on $network',
          if (text('ipv4.address').isNotEmpty) text('ipv4.address'),
        ].join(' · ');
      case DeviceKind.portForward:
        final form = deviceFields(DeviceKind.portForward, props);
        return 'Port forward ${form['protocol']} '
            '${form['address']}:${form['listen']} to ${form['connect']}';
      case DeviceKind.gpu:
        if (picksByOther(props)) return 'GPU, picked by vendor, product or ID';
        return text('pci').isEmpty ? 'All GPUs' : 'GPU ${text('pci')}';
      case DeviceKind.removed:
        return 'Taken away from this instance';
      case DeviceKind.other:
        return [
          text('type'),
          for (final MapEntry(:key, :value) in props.entries)
            if (key != 'type') '$key=$value',
        ].join(' · ');
    }
  }

  /// The device as it is read now, unless it isn't what was [shown].
  Editable? _still(DeviceEntry shown) {
    if (!mounted) return null;
    final now = ref.read(editorProvider(widget.target)).value;
    if (now == null) return null;
    final same = deviceEntries(now).any(
      (e) =>
          e.name == shown.name &&
          e.own == shown.own &&
          e.profile == shown.profile &&
          e.props.length == shown.props.length &&
          e.props.entries.every((p) => shown.props[p.key] == p.value),
    );
    return same ? now : null;
  }

  Future<void> _remove(DeviceEntry entry, {bool restores = false}) => _write(
    entry,
    title: restores ? 'Restore ${entry.name}?' : 'Remove ${entry.name}?',
    text: restores
        ? 'The instance gets ${entry.name} of profile ${entry.profile} again.'
        : entry.profile != null
        ? 'The one of profile ${entry.profile} applies again.'
        : widget.target is InstanceTarget
        ? 'The instance no longer has this device.'
        : 'The profile no longer has this device.',
    action: restores ? 'Restore' : 'Remove',
    send: (version, usedByDigest) => widget.target.removeDevice(
      entry.name,
      version,
      usedByDigest: usedByDigest,
    ),
  );

  Future<void> _takeAway(DeviceEntry entry) => _write(
    entry,
    title: 'Remove ${entry.name} from this instance?',
    text:
        'Profile ${entry.profile} keeps it, and it can be restored here later.',
    action: 'Remove',
    send: (version, usedByDigest) => widget.target.setDevice(
      entry.name,
      DeviceUpdate(
        version: version,
        device: deviceSpec(DeviceKind.removed, const {}),
      ),
      usedByDigest: usedByDigest,
    ),
  );

  /// Asks, then sends for the version that is read by then.
  Future<void> _write(
    DeviceEntry entry, {
    required String title,
    required String text,
    required String action,
    required Future<String> Function(String version, String? usedByDigest) send,
  }) async {
    final messenger = ScaffoldMessenger.of(context);
    final say = failureSayer(context);
    final actions = ref.read(editorActionsProvider);
    final target = widget.target;
    void failed(Object error) => say(
      savedAnyway(error) || maybeSaved(error)
          ? errorMessage(error)
          : "Couldn't ${action.toLowerCase()} ${entry.name}: "
                '${errorMessage(error)}',
    );
    // Held while the instances that it changes are read.
    setState(() => _busy = entry.name);
    final Affected affected;
    try {
      affected = await target.affected();
    } on Object catch (error) {
      failed(error);
      if (mounted) setState(() => _busy = null);
      return;
    }
    if (!mounted) return;
    setState(() => _busy = null);
    // Another page was opened meanwhile: the question isn't asked over it.
    if (ModalRoute.of(context)?.isCurrent == false) return;
    final sure = await confirm(
      context,
      title: title,
      text: affected.instances.isEmpty
          ? text
          : '$text\n\n${reachText(affected.instances)}',
      action: action,
    );
    if (!sure || !mounted) return;
    final now = _still(entry);
    if (now == null) {
      messenger.showSnackBar(
        SnackBar(
          content: Text(
            '${entry.name} changed meanwhile, so nothing was done.',
          ),
        ),
      );
      return;
    }
    setState(() => _busy = entry.name);
    try {
      await withFreshCode(
        context,
        ref,
        () =>
            actions.run(target, () => send(now.version, affected.usedByDigest)),
        reason: target.codeReason,
      );
    } on Object catch (error) {
      failed(error);
    }
    if (mounted) setState(() => _busy = null);
  }

  Future<void> _detach(
    InstanceTarget target,
    DeviceEntry entry, {
    required bool iso,
  }) async {
    final actions = ref.read(editorActionsProvider);
    final running = widget.now.running;
    await detachAsking(
      context,
      ref,
      instance: target.instance,
      device: entry.name,
      source: entry.props['source']!,
      iso: iso,
      running: running,
      unchanged: () => _still(entry) != null,
      onStart: () => setState(() => _busy = entry.name),
      onEnd: () {
        actions.changed(target);
        if (mounted) setState(() => _busy = null);
      },
    );
  }
}
