import 'package:collection/collection.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/form_fields.dart';
import '../../../core/tokens.dart';
import '../../create/data/create_form.dart' show mountPathError;
import '../../instances/data/instance_view.dart';
import '../../projects/providers/projects_provider.dart';
import '../../storage/data/storage_view.dart';
import '../../storage/providers/storage_provider.dart';
import '../../storage/widgets/job_dialog.dart';
import '../data/edit_form.dart';
import '../data/editor_target.dart';
import '../providers/editor_provider.dart';
import 'reach_question.dart';
import 'settings_dialog.dart' show ReadAgainNote;

/// What a new device of the kind is called in the menu and the titles, and
/// what its name starts with.
const deviceLabels = {
  DeviceKind.folder: ('folder of the host', 'folder'),
  DeviceKind.nic: ('network card', 'eth'),
  DeviceKind.portForward: ('port forward', 'port'),
  DeviceKind.gpu: ('GPU', 'gpu'),
};

/// What the fields are called, on the form and where a change is told.
const _labels = {
  'size': 'Size (GiB)',
  'source': 'Folder of the host',
  'path': 'Path in the instance',
  'readonly': 'Read only',
  'network': 'Network',
  'ipv4': 'Fixed IPv4 address',
  'mac': 'MAC address',
  'protocol': 'Protocol',
  'address': 'Host address',
  'listen': 'Host port',
  'connect': 'Port inside',
  'pci': 'GPU',
};

/// The form of one device. [name] is null for a new one; [override] copies the
/// one of a profile to the instance.
class DeviceDialog extends ConsumerStatefulWidget {
  const DeviceDialog({
    super.key,
    required this.target,
    required this.kind,
    this.name,
    this.overrides = false,
  });

  final EditorTarget target;
  final DeviceKind kind;
  final String? name;
  final bool overrides;

  @override
  ConsumerState<DeviceDialog> createState() => _DeviceDialogState();
}

class _DeviceDialogState extends ConsumerState<DeviceDialog> {
  /// What the form started from, and is sent for.
  late Editable _base;
  late Map<String, String> _fields;

  /// The fields that were typed in, whose errors show.
  final _touched = <String>{};

  /// Fields that were changed here and, meanwhile, by someone else.
  final _alsoChanged = <String>{};

  /// Of a new device.
  String _newName = '';

  int _generation = 0;
  bool _tried = false;
  bool _readAgain = false;

  /// Of who the person was shown that the save changes; it goes with it.
  String? _usedByDigest;

  DeviceKind get _kind => widget.kind;
  bool get _adds => widget.name == null;

  @override
  void initState() {
    super.initState();
    // The button that opens this is there only once it is read.
    _base = ref.read(editorProvider(widget.target)).requireValue;
    if (_adds) {
      _newName = freeName(deviceLabels[_kind]!.$2, _taken(_base));
    }
    _fields = deviceFields(_kind, _entry(_base)?.props ?? const {});
  }

  /// The device that is edited, while it is there.
  DeviceEntry? _entry(Editable now) =>
      deviceEntries(now)
          .where((e) => e.name == widget.name && e.kind == _kind)
          .firstOrNull;

  static Set<String> _taken(Editable now) => {
    for (final entry in deviceEntries(now)) entry.name,
  };

  Map<String, String> _props(Editable now) => _entry(now)?.props ?? const {};

  /// Whether a field says something else than what the form started from.
  bool get _edited => !const MapEquality<String, String>().equals(
    _fields,
    deviceFields(_kind, _props(_base)),
  );

  /// [now] in place of what the form started from, keeping what was changed.
  void _start(Editable now) {
    final (:fields, :alsoChanged) = rebaseDevice(
      _kind,
      _props(_base),
      _props(now),
      _fields,
    );
    _base = now;
    _fields = fields;
    _alsoChanged.addAll(alsoChanged);
    _generation++;
  }

  /// What someone else changed that Save would replace, as it is now.
  List<String> _replaced() {
    final props = _props(_base);
    final now = deviceFields(_kind, props);
    String value(String field) => switch ((field, now[field])) {
      ('pci', null) => 'picked by vendor, product or ID',
      ('pci', '') => 'All GPUs',
      ('readonly', final on) => on == 'true' ? 'On' : 'Off',
      ('protocol', final protocol) => protocol!.toUpperCase(),
      (_, final text) => text == null || text.isEmpty ? 'not set' : text,
    };
    return [
      for (final field in _alsoChanged)
        if (_fields[field] != now[field])
          '${_labels[field]}: now ${value(field)}',
    ];
  }

  Future<void> _readAfresh(EditorActions actions) async {
    if (!mounted) return;
    actions.changed(widget.target);
    final Editable now;
    try {
      now = await ref.read(editorProvider(widget.target).future);
    } on Object {
      return; // the dialog says why it failed already
    }
    if (!mounted || now.version == _base.version) return;
    setState(() {
      _start(now);
      _readAgain = true;
    });
  }

  void _set(Map<String, String> values) => setState(() {
    _fields.addAll(values);
    _touched.addAll(values.keys);
  });

  Map<String, String> _errors() {
    final errors = deviceErrors(_kind, _fields);
    if (_kind == DeviceKind.nic && _fields['managed'] != 'true') {
      errors.remove('ipv4'); // not sent
    }
    if (_kind == DeviceKind.rootDisk && _base.kind == 'vm') {
      final had = gibOf(_entry(_base)?.props['size']);
      final size = int.tryParse(_fields['size']!.trim());
      if (had != null && size != null && size < had) {
        errors['size'] = "A VM's disk only grows: at least $had.";
      }
    }
    if (_adds) {
      if (deviceNameError(_newName.trim(), _taken(_base)) case final why?) {
        errors['name'] = why;
      }
    }
    return errors;
  }

  /// Whether Save would change anything.
  bool get _changes {
    // A copy of the root disk would stop following the profile's.
    if (_adds) return true;
    if (widget.overrides && _kind != DeviceKind.rootDisk) {
      // Of GPUs picked in another way, what the copy gets has to be picked.
      return _kind != DeviceKind.gpu || _fields.containsKey('pci');
    }
    return _entry(_base) != null && _edited;
  }

  @override
  Widget build(BuildContext context) {
    final target = widget.target;
    final actions = ref.read(editorActionsProvider);
    // Taken over while nothing is changed; else the hub refuses the old one.
    ref.listen(editorProvider(target), (_, read) {
      final now = read.value;
      if (now == null || now.version == _base.version || _edited) return;
      setState(() => _start(now));
    });
    final gone = !_adds && _entry(_base) == null;
    final errors = _errors();
    final label = deviceLabels[_kind]?.$1;
    final verb = _adds
        ? 'Add'
        : widget.overrides && _kind != DeviceKind.rootDisk
        ? 'Override'
        : 'Save';
    return JobDialog(
      title: _kind == DeviceKind.rootDisk
          ? 'Change disk size'
          : _adds
          ? 'Add $label'
          : '${widget.overrides ? 'Override' : 'Edit'} ${widget.name}',
      action: verb,
      hostId: target.hostId,
      codeReason: target.codeReason,
      ask: () async {
        final affected = await mayWrite(context, target);
        _usedByDigest = affected?.usedByDigest;
        return affected != null;
      },
      ready: !gone && _changes,
      start: () {
        setState(() => _tried = true);
        if (_errors().isNotEmpty) return null;
        setState(() => _readAgain = false);
        final name = widget.name ?? _newName.trim();
        final body = DeviceUpdate(
          version: _base.version,
          device: deviceSpec(_kind, _fields),
        );
        return (_) async => ActionResponse(
          jobId: await target.setDevice(
            name,
            body,
            usedByDigest: _usedByDigest,
          ),
        );
      },
      onDone: () => actions.changed(target),
      onFailed: () => _readAfresh(actions),
      // A new one that is saved would find its own name taken.
      savedAnyway: _adds ? savedAnyway : null,
      children: (enabled) => [
        if (gone)
          Text('${widget.name} is no longer there.')
        else
          KeyedSubtree(
            key: ValueKey(_generation),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: Space.md,
              children: _form(errors, enabled),
            ),
          ),
        if (!gone) ReadAgainNote(readAgain: _readAgain, replaced: _replaced()),
      ],
    );
  }

  List<Widget> _form(Map<String, String> errors, bool enabled) {
    // What is half typed in a new one isn't wrong yet.
    String? error(String field) =>
        _tried || _touched.contains(field) ? errors[field] : null;
    Widget text(
      String field, {
      bool number = false,
      bool optional = false,
      String? helper,
    }) => TextFormField(
      key: ValueKey('device:$field'),
      initialValue: _fields[field],
      enabled: enabled,
      autocorrect: false,
      enableSuggestions: false,
      keyboardType: number ? TextInputType.number : null,
      inputFormatters: number ? [FilteringTextInputFormatter.digitsOnly] : null,
      decoration: fieldDecoration(
        optional ? '${_labels[field]} (optional)' : _labels[field]!,
        error(field),
      ).copyWith(helperText: helper, helperMaxLines: 3),
      onChanged: (value) => _set({field: value}),
    );
    return [
      if (_adds)
        TextFormField(
          key: const ValueKey('device-name'),
          initialValue: _newName,
          enabled: enabled,
          autocorrect: false,
          enableSuggestions: false,
          decoration: fieldDecoration('Name', error('name')),
          onChanged: (value) => setState(() {
            _newName = value;
            _touched.add('name');
          }),
        ),
      ...switch (_kind) {
        DeviceKind.rootDisk => [text('size', number: true, helper: _sizeNow())],
        DeviceKind.folder => [
          text('source'),
          text('path'),
          SwitchListTile(
            key: const ValueKey('device:readonly'),
            contentPadding: EdgeInsets.zero,
            title: Text(_labels['readonly']!),
            value: _fields['readonly'] == 'true',
            onChanged: enabled ? (on) => _set({'readonly': '$on'}) : null,
          ),
        ],
        DeviceKind.nic => _nic(text, error, enabled),
        DeviceKind.portForward => [
          DropdownButtonFormField<String>(
            key: const ValueKey('device:protocol'),
            initialValue: _fields['protocol'],
            isExpanded: true,
            decoration: fieldDecoration(_labels['protocol']!, null),
            items: const [
              DropdownMenuItem(value: 'tcp', child: Text('TCP')),
              DropdownMenuItem(value: 'udp', child: Text('UDP')),
            ],
            onChanged: enabled ? (v) => _set({'protocol': v!}) : null,
          ),
          text('address', helper: '0.0.0.0 is every IPv4 address of the host.'),
          text('listen', number: true),
          text('connect', number: true),
        ],
        DeviceKind.gpu => _gpu(enabled),
        DeviceKind.volume || DeviceKind.removed || DeviceKind.other => [],
      },
    ];
  }

  /// A size that isn't in GiB can't be put in the field.
  String? _sizeNow() {
    final size = _entry(_base)?.props['size'];
    return size == null || gibOf(size) != null ? null : 'Now $size.';
  }

  List<Widget> _nic(
    Widget Function(String, {bool number, bool optional, String? helper}) text,
    String? Function(String) error,
    bool enabled,
  ) {
    final target = widget.target;
    final read = ref.watch(
      cardNetworksProvider((hostId: target.hostId, project: target.project)),
    );
    final networks = [
      for (final n in read.value ?? const <Network>[])
        if (n.managed || n.kind == 'bridge') n,
    ];
    final current = _fields['network']!;
    final picked = networks.where((n) => n.name == current).firstOrNull;
    // Only a managed bridge gives one; one that is there stays in sight.
    final fixed =
        _fields['managed'] == 'true' &&
        (picked?.kind == 'bridge' || _fields['ipv4']!.isNotEmpty);
    return [
      DropdownButtonFormField<String>(
        key: const ValueKey('device:network'),
        initialValue: current.isEmpty ? null : current,
        isExpanded: true,
        decoration: fieldDecoration(_labels['network']!, error('network')),
        items: [
          for (final n in networks)
            DropdownMenuItem(
              value: n.name,
              child: Text(n.managed ? n.name : '${n.name} (host bridge)'),
            ),
          if (current.isNotEmpty && picked == null)
            DropdownMenuItem(value: current, child: Text(current)),
        ],
        onChanged: enabled
            ? (name) => _set({
                'network': name!,
                'managed':
                    '${networks.where((n) => n.name == name).firstOrNull?.managed ?? _fields['managed'] == 'true'}',
              })
            : null,
      ),
      if (read.hasError)
        Text(
          "Couldn't load the networks.",
          style: TextStyle(color: Theme.of(context).colorScheme.error),
        ),
      if (fixed) text('ipv4', optional: true),
      text('mac', optional: true),
    ];
  }

  List<Widget> _gpu(bool enabled) {
    // Null while nothing is picked.
    final current = _fields['pci'];
    final props = _entry(_base)?.props ?? const <String, String>{};
    return [
      DropdownButtonFormField<String>(
        key: const ValueKey('device:pci'),
        initialValue: current,
        isExpanded: true,
        decoration: fieldDecoration(_labels['pci']!, null),
        hint: const Text('Pick one'),
        items: [
          const DropdownMenuItem(value: '', child: Text('All GPUs')),
          for (final gpu in _base.gpus)
            DropdownMenuItem(
              value: gpu.pci,
              child: Text(
                '${gpu.name} (${gpu.pci})',
                overflow: TextOverflow.ellipsis,
              ),
            ),
          if (current != null &&
              current.isNotEmpty &&
              !_base.gpus.any((g) => g.pci == current))
            DropdownMenuItem(value: current, child: Text(current)),
        ],
        onChanged: enabled ? (pci) => _set({'pci': pci!}) : null,
      ),
      if (picksByOther(props))
        const Text(
          'It picks cards by vendor, product or ID now. Saving replaces that '
          'with what is picked here.',
        ),
    ];
  }
}

/// Attaches a volume of the host to the instance of [target].
class AttachVolumeDialog extends ConsumerStatefulWidget {
  const AttachVolumeDialog({super.key, required this.target});

  final InstanceTarget target;

  @override
  ConsumerState<AttachVolumeDialog> createState() => _AttachVolumeDialogState();
}

class _AttachVolumeDialogState extends ConsumerState<AttachVolumeDialog> {
  String? _volume;
  String _path = '';
  bool _tried = false;

  @override
  Widget build(BuildContext context) {
    final target = widget.target;
    final instance = target.instance;
    final actions = ref.read(editorActionsProvider);
    final vm = ref.read(editorProvider(target)).value?.kind == 'vm';
    final storage = ref.watch(storageProvider(instance.hostId));
    // A separate project has only its own volumes, the others also those of
    // `default`. Asked only for an instance in another project.
    final separate = instance.project == defaultProject
        ? false
        : ref
              .watch(projectsProvider(instance.hostId))
              .value
              ?.where((p) => p.name == instance.project)
              .firstOrNull
              ?.separate;
    final volumes = [
      for (final v in storage.value?.volumes ?? const <Volume>[])
        if (v.inProject == instance.project ||
            v.inProject == defaultProject && separate == false)
          // A block volume is a disk of one VM; ISOs are added under Storage.
          if (v.kind == StoredKind.filesystem ||
              v.kind == StoredKind.block &&
                  vm &&
                  v.usedIn.isEmpty &&
                  v.profiles.isEmpty)
            v,
    ];
    final picked = volumes.where((v) => v.key == _volume).firstOrNull;
    final mounted = picked == null || picked.kind == StoredKind.filesystem;
    return JobDialog(
      title: 'Attach a volume',
      action: 'Attach',
      hostId: instance.hostId,
      start: () {
        setState(() => _tried = true);
        if (picked == null || mounted && mountPathError(_path) != null) {
          return null;
        }
        final body = AttachVolume(
          pool: picked.pool,
          volume: picked.name,
          path: mounted ? _path.trim() : null,
        );
        return (storage) => storage.attachVolume(
          host: instance.hostId,
          project: instance.queryProject,
          name: instance.name,
          body: body,
        );
      },
      onDone: () => actions.changed(target),
      onFailed: () => actions.changed(target),
      children: (enabled) => [
        if (storage.value == null)
          storage.hasError
              ? Text(
                  "Couldn't load the volumes.",
                  style: TextStyle(color: Theme.of(context).colorScheme.error),
                )
              : const LinearProgressIndicator()
        else if (volumes.isEmpty)
          const Text('No volume can be attached. Create one under Storage.')
        else
          DropdownButtonFormField<String>(
            key: const ValueKey('attach-volume'),
            initialValue: picked?.key,
            isExpanded: true,
            decoration: fieldDecoration(
              'Volume',
              _tried && picked == null ? 'Pick a volume.' : null,
            ),
            items: [
              for (final v in volumes)
                DropdownMenuItem(
                  value: v.key,
                  child: Text(
                    '${v.pool}/${v.name}',
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
            ],
            onChanged: enabled ? (key) => setState(() => _volume = key) : null,
          ),
        if (mounted)
          TextFormField(
            key: const ValueKey('mount-path'),
            initialValue: _path,
            enabled: enabled,
            autocorrect: false,
            enableSuggestions: false,
            decoration: fieldDecoration(
              'Path in the instance',
              _tried ? mountPathError(_path) : null,
            ),
            onChanged: (text) => setState(() => _path = text),
          ),
      ],
    );
  }
}
