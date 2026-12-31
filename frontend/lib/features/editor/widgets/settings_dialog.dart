import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/form_fields.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../cloud_init/data/user_data.dart';
import '../../create/data/create_form.dart';
import '../../create/providers/create_provider.dart' show hostOptionsProvider;
import '../../create/widgets/rows.dart';
import '../../instances/providers/instance_detail_provider.dart';
import '../../storage/widgets/job_dialog.dart';
import '../data/edit_form.dart';
import '../data/editor_target.dart';
import '../providers/editor_provider.dart';
import 'reach_question.dart';

/// The parts of the settings that have a form of their own.
enum SettingsSection {
  general('General'),

  /// Of a profile: an instance's limits have a form of their own.
  resources('Resources'),
  boot('Boot'),
  security('Security'),
  snapshots('Snapshots'),
  environment('Environment'),
  cloudInit('Cloud-init');

  const SettingsSection(this.label);

  final String label;
}

/// What the fields of the config are called, on the forms and where a change is
/// told. A variable is called by its name.
const _labels = {
  'limits.memory': 'Memory limit',
  'limits.cpu': 'CPU limit',
  'boot.autostart': 'Autostart',
  'boot.autostart.priority': 'Start order',
  'boot.autostart.delay': 'Delay after it (s)',
  'security.nesting': 'Nesting',
  'security.privileged': 'Privileged',
  'security.protection.delete': 'Delete protection',
  'security.secureboot': 'Secure Boot',
  'snapshots.schedule': 'Schedule',
  'snapshots.schedule.stopped': 'Snapshot when stopped',
  'snapshots.expiry': 'Expiry',
  'snapshots.pattern': 'Name pattern',
  userDataKey: 'User data',
  networkConfigKey: 'Network config',
};

/// Under a form that was read again after a refusal: [replaced] names what
/// someone else changed too, which Save would replace.
class ReadAgainNote extends StatelessWidget {
  const ReadAgainNote({
    super.key,
    required this.readAgain,
    required this.replaced,
  });

  final bool readAgain;
  final List<String> replaced;

  @override
  Widget build(BuildContext context) {
    if (!readAgain && replaced.isEmpty) return const SizedBox.shrink();
    final error = TextStyle(color: Theme.of(context).colorScheme.error);
    return Semantics(
      liveRegion: true,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: Space.xs,
        children: [
          if (readAgain)
            const Text(
              'It was read again: the form shows it as it is now, with your '
              'changes.',
            ),
          if (replaced.isNotEmpty)
            Text(
              'Someone else changed these too. Save replaces them with what '
              'the form has.',
              style: error,
            ),
          for (final line in replaced) Text(line, style: error),
        ],
      ),
    );
  }
}

/// The config that applies to the target, profiles included, as far as it is
/// known: of an instance, from its page.
Map<String, String> effectiveConfig(WidgetRef ref, EditorTarget target) {
  if (target is! InstanceTarget) return const {};
  final detail = ref.watch(instanceDetailProvider(target.instance)).detail;
  return entryMap(detail?.config ?? const []);
}

/// One row of the environment. A value that was there is hidden until shown.
class _Variable extends EnvRow {
  _Variable({super.name, super.value, this.shown = true, this.original});

  bool shown;

  /// The name it came with, null for a new row.
  final String? original;

  /// Its config key. A name that was there is taken as it is, spaces and all.
  String get key => '$environment${name == original ? name : name.trim()}';
}

final _variableName = RegExp(r'^[A-Za-z_][A-Za-z0-9_.-]*$');
final _controlButTab = RegExp(r'[\x00-\x08\x0a-\x1f\x7f-\x9f]');

/// The form of one [section]. It sends only what was changed, for the version
/// it started from. Refused, it reads again and keeps what was changed.
class SettingsDialog extends ConsumerStatefulWidget {
  const SettingsDialog({
    super.key,
    required this.target,
    required this.section,
  });

  final EditorTarget target;
  final SettingsSection section;

  @override
  ConsumerState<SettingsDialog> createState() => _SettingsDialogState();
}

class _SettingsDialogState extends ConsumerState<SettingsDialog> {
  /// What the form started from, and is sent for.
  late Editable _base;
  late SettingsDraft _draft;
  final _variables = <_Variable>[];

  /// The fields are made anew when what they start from is.
  int _generation = 0;
  bool _tried = false;

  /// It was read again after a refusal.
  bool _readAgain = false;

  /// Of who the person was shown that the save changes; it goes with it.
  String? _usedByDigest;

  /// Fields that were changed here and, meanwhile, by someone else.
  final _alsoChanged = <String>{};

  SettingsSection get _section => widget.section;

  @override
  void initState() {
    super.initState();
    // The button that opens this is there only once it is read.
    _start(ref.read(editorProvider(widget.target)).requireValue);
  }

  void _start(Editable now, [SettingsDraft? draft]) {
    _base = now;
    _draft = draft ?? SettingsDraft.of(now);
    final shown = {
      for (final row in _variables)
        if (row.shown) row.key,
    };
    _variables
      ..clear()
      ..addAll([
        for (final MapEntry(:key, :value) in _draft.config.entries)
          if (key.startsWith(environment))
            _Variable(
              name: key.substring(environment.length),
              original: key.substring(environment.length),
              value: value,
              shown: shown.contains(key),
            ),
      ]);
  }

  /// What the fields say now.
  SettingsDraft get _edited {
    if (_section != SettingsSection.environment) return _draft;
    return SettingsDraft.of(_base)
      ..config.removeWhere((key, _) => key.startsWith(environment))
      ..config.addAll({
        for (final row in _variables)
          if (!row.isBlank) row.key: row.value,
      });
  }

  /// What the hub would refuse, by field.
  Map<String, String> _errors() {
    final was = SettingsDraft.of(_base).config;
    final errors = <String, String>{};
    String? changed(String key) {
      final value = _draft.config[key] ?? '';
      return value.isEmpty || value == was[key] ? null : value;
    }

    switch (_section) {
      // Incus says what it takes for a limit.
      case SettingsSection.general ||
          SettingsSection.resources ||
          SettingsSection.security:
        break;
      case SettingsSection.boot:
        final priority = changed('boot.autostart.priority');
        if (priority != null && !RegExp(r'^-?[0-9]+$').hasMatch(priority)) {
          errors['boot.autostart.priority'] = 'A whole number.';
        }
        final delay = changed('boot.autostart.delay');
        if (delay != null && !RegExp(r'^[0-9]+$').hasMatch(delay)) {
          errors['boot.autostart.delay'] = 'Seconds, as a whole number.';
        }
      case SettingsSection.environment:
        final names = <String>{};
        for (final (i, row) in _variables.indexed) {
          if (row.isBlank) continue;
          // One that is there may have a name that couldn't be given here.
          if (!was.containsKey(row.key) &&
              !_variableName.hasMatch(row.name.trim())) {
            errors['env.$i.key'] = 'Not a variable name.';
          } else if (!names.add(row.key)) {
            errors['env.$i.key'] = 'Given twice.';
          }
          if (row.value.isEmpty) {
            errors['env.$i.value'] = 'Incus keeps no empty value.';
          } else if (row.value != was[row.key] &&
              _controlButTab.hasMatch(row.value)) {
            errors['env.$i.value'] = "Line breaks and the like aren't allowed.";
          }
        }
      case SettingsSection.snapshots:
        for (final key in const [
          'snapshots.schedule',
          'snapshots.expiry',
          'snapshots.pattern',
        ]) {
          if (changed(key) case final value?
              when _controlButTab.hasMatch(value)) {
            errors[key] = "Line breaks and the like aren't allowed.";
          }
        }
      case SettingsSection.cloudInit:
        final userData = changed(userDataKey);
        if (userData != null) {
          if (userDataError(userData) case final why?) {
            errors[userDataKey] = why;
          }
        }
    }
    return errors;
  }

  bool get _untouched =>
      settingsDiff(_base, _edited).changesNothing && _errors().isEmpty;

  /// A newer read: taken over whole while nothing was typed. Else it waits for
  /// the hub to refuse the old version.
  void _onRead(Editable? now) {
    if (now == null || now.version == _base.version || !_untouched) return;
    setState(() {
      _start(now);
      _generation++;
    });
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
      final (:draft, :alsoChanged) = rebase(_base, now, _edited);
      _alsoChanged.addAll(alsoChanged);
      _start(now, draft);
      _generation++;
      _readAgain = true;
    });
  }

  /// What someone else changed that Save would replace, as it is now: a
  /// secret by its name only.
  List<String> _replaced() {
    final diff = settingsDiff(_base, _edited);
    final mine = {
      if (diff.description != null) 'description',
      if (diff.profiles != null) 'profiles',
      ...?diff.set2?.keys,
      ...?diff.unset,
    };
    final now = SettingsDraft.of(_base);
    String line(String field) {
      if (field == 'description') {
        final text = now.description;
        return 'Description: now ${text.isEmpty ? 'empty' : text}';
      }
      if (field == 'profiles') {
        final list = now.profiles.join(', ');
        return 'Profiles: now ${list.isEmpty ? 'none' : list}';
      }
      final name = field.startsWith(environment)
          ? field.substring(environment.length)
          : _labels[field]!;
      if (isSecretKey(field)) return '$name: changed meanwhile';
      final value = now.config[field];
      return '$name: now ${switch (value) {
        null => 'Not set',
        _ when field.startsWith('security.') || field == 'boot.autostart' || field == 'snapshots.schedule.stopped' => switchText(value),
        _ => value,
      }}';
    }

    return [
      for (final field in _alsoChanged)
        if (mine.contains(field)) line(field),
    ];
  }

  @override
  Widget build(BuildContext context) {
    final target = widget.target;
    final actions = ref.read(editorActionsProvider);
    ref.listen(editorProvider(target), (_, read) => _onRead(read.value));
    final errors = _errors();
    return JobDialog(
      title: 'Edit ${_section.label.toLowerCase()}',
      action: 'Save',
      hostId: target.hostId,
      codeReason: target.codeReason,
      ask: () async {
        final affected = await mayWrite(context, target);
        _usedByDigest = affected?.usedByDigest;
        return affected != null;
      },
      ready: !settingsDiff(_base, _edited).changesNothing || errors.isNotEmpty,
      start: () {
        setState(() => _tried = true);
        final body = settingsDiff(_base, _edited);
        if (_errors().isNotEmpty || body.changesNothing) return null;
        setState(() => _readAgain = false);
        return (_) async => ActionResponse(
          jobId: await target.settings(body, usedByDigest: _usedByDigest),
        );
      },
      onDone: () => actions.changed(target),
      onFailed: () => _readAfresh(actions),
      children: (enabled) => [
        KeyedSubtree(
          key: ValueKey(_generation),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: Space.md,
            children: switch (_section) {
              SettingsSection.general => _general(enabled),
              SettingsSection.resources => _resources(enabled),
              SettingsSection.boot => _boot(errors, enabled),
              SettingsSection.security => _security(enabled),
              SettingsSection.snapshots => _snapshots(errors, enabled),
              SettingsSection.environment => [_environment(errors, enabled)],
              SettingsSection.cloudInit => _cloudInit(errors, enabled),
            },
          ),
        ),
        ReadAgainNote(readAgain: _readAgain, replaced: _replaced()),
      ],
    );
  }

  List<Widget> _general(bool enabled) => [
    TextFormField(
      key: const ValueKey('set:description'),
      initialValue: _draft.description,
      enabled: enabled,
      decoration: fieldDecoration('Description', null),
      minLines: 1,
      maxLines: 4,
      onChanged: (text) => setState(() => _draft.description = text),
    ),
    if (_base.kind != 'profile') ..._profiles(enabled),
  ];

  /// The profiles, in the order they apply.
  List<Widget> _profiles(bool enabled) {
    final target = widget.target;
    final options = ref.watch(
      hostOptionsProvider((hostId: target.hostId, project: target.project)),
    );
    final picked = _draft.profiles;
    final others = [
      for (final name in options.value?.profiles ?? const <String>[])
        if (!picked.contains(name)) name,
    ];
    void move(int from, int to) => setState(() {
      picked.insert(to, picked.removeAt(from));
    });
    return [
      Text('Profiles', style: Theme.of(context).textTheme.titleSmall),
      const Text('A later one wins over an earlier one.'),
      for (final (i, name) in picked.indexed)
        Row(
          children: [
            Expanded(
              child: Text(
                name,
                style: codeStyle,
                overflow: TextOverflow.ellipsis,
              ),
            ),
            IconButton(
              key: ValueKey('profile-up:$name'),
              tooltip: 'Move $name up',
              icon: const Icon(Icons.arrow_upward),
              onPressed: enabled && i > 0 ? () => move(i, i - 1) : null,
            ),
            IconButton(
              key: ValueKey('profile-down:$name'),
              tooltip: 'Move $name down',
              icon: const Icon(Icons.arrow_downward),
              onPressed: enabled && i < picked.length - 1
                  ? () => move(i, i + 1)
                  : null,
            ),
            IconButton(
              key: ValueKey('profile-remove:$name'),
              tooltip: 'Remove $name',
              icon: const Icon(Icons.close),
              onPressed: enabled
                  ? () => setState(() => picked.removeAt(i))
                  : null,
            ),
          ],
        ),
      if (options.hasError)
        Text(
          "Couldn't load the profiles.",
          style: TextStyle(color: Theme.of(context).colorScheme.error),
        ),
      if (others.isNotEmpty)
        DropdownButtonFormField<String>(
          // Empty again after each pick.
          key: ValueKey('add-profile:${picked.join(',')}'),
          isExpanded: true,
          decoration: fieldDecoration('Add a profile', null),
          items: [
            for (final name in others)
              DropdownMenuItem(value: name, child: Text(name)),
          ],
          onChanged: enabled
              ? (name) => setState(() => picked.add(name!))
              : null,
        ),
    ];
  }

  /// A switch that can also be left to the profiles. A value that is neither
  /// on nor off has an item of its own.
  Widget _choice(String key, bool enabled) {
    final value = _draft.config[key] ?? '';
    final was = SettingsDraft.of(_base).config[key];
    // What applies while it isn't set, if that can be told.
    final given = was != null ? null : effectiveConfig(ref, widget.target)[key];
    String item(String value) => '${boolOf(value) ?? value}';
    final others = {
      if (key == 'boot.autostart') lastState,
      for (final other in [was, value])
        if (other != null && other.isNotEmpty && boolOf(other) == null) other,
    };
    return DropdownButtonFormField<String>(
      key: ValueKey('set:$key'),
      initialValue: value.isEmpty ? '' : item(value),
      isExpanded: true,
      decoration: fieldDecoration(_labels[key]!, null),
      items: [
        DropdownMenuItem(
          value: '',
          child: Text(
            given == null
                ? 'Not set'
                : 'Not set: ${switchText(given).toLowerCase()}, from a profile',
            overflow: TextOverflow.ellipsis,
          ),
        ),
        const DropdownMenuItem(value: 'true', child: Text('On')),
        const DropdownMenuItem(value: 'false', child: Text('Off')),
        for (final other in others)
          DropdownMenuItem(value: other, child: Text(switchText(other))),
      ],
      onChanged: enabled
          ? (picked) => setState(() {
              // Back to what it was is no change, however that was written.
              _draft.config[key] = was != null && picked == item(was)
                  ? was
                  : picked!;
            })
          : null,
    );
  }

  Widget _number(String key, Map<String, String> errors, bool enabled) =>
      TextFormField(
        key: ValueKey('set:$key'),
        initialValue: _draft.config[key],
        enabled: enabled,
        keyboardType: const TextInputType.numberWithOptions(signed: true),
        inputFormatters: [FilteringTextInputFormatter.allow(RegExp('[0-9-]'))],
        decoration: fieldDecoration(_labels[key]!, errors[key]),
        onChanged: (text) => setState(() => _draft.config[key] = text),
      );

  /// As Incus writes them, as a profile can have more than a number.
  List<Widget> _resources(bool enabled) => [
    for (final (key, help) in const [
      ('limits.memory', 'Such as 512MiB or 2GiB. Empty is no limit.'),
      ('limits.cpu', 'Such as 2, or the cores 0-3. Empty is no limit.'),
    ])
      TextFormField(
        key: ValueKey('set:$key'),
        initialValue: _draft.config[key],
        enabled: enabled,
        autocorrect: false,
        enableSuggestions: false,
        inputFormatters: [FilteringTextInputFormatter.deny(RegExp(r'\s'))],
        decoration: fieldDecoration(
          _labels[key]!,
          null,
        ).copyWith(helperText: help, helperMaxLines: 3),
        onChanged: (text) => setState(() => _draft.config[key] = text),
      ),
  ];

  List<Widget> _boot(Map<String, String> errors, bool enabled) => [
    _choice('boot.autostart', enabled),
    _number('boot.autostart.priority', errors, enabled),
    const Text('A higher number starts earlier.'),
    _number('boot.autostart.delay', errors, enabled),
  ];

  List<Widget> _security(bool enabled) => [
    if (_base.kind != 'vm') ...[
      _choice('security.nesting', enabled),
      _choice('security.privileged', enabled),
    ],
    _choice('security.protection.delete', enabled),
    if (_base.kind == 'vm' || _base.kind == 'profile')
      _choice('security.secureboot', enabled),
  ];

  List<Widget> _snapshots(Map<String, String> errors, bool enabled) {
    const presets = ['@hourly', '@daily', '@weekly', '@monthly'];
    return [
      TextFormField(
        key: const ValueKey('set:snapshots.schedule'),
        initialValue: _draft.config['snapshots.schedule'],
        enabled: enabled,
        autocorrect: false,
        enableSuggestions: false,
        decoration:
            fieldDecoration(
              _labels['snapshots.schedule']!,
              errors['snapshots.schedule'],
            ).copyWith(
              helperText: 'Cron expression (e.g. 0 3 * * *) or @hourly, @daily, @weekly, @monthly, @startup, @never.',
              helperMaxLines: 3,
            ),
        onChanged: (text) =>
            setState(() => _draft.config['snapshots.schedule'] = text.trim()),
      ),
      Wrap(
        spacing: Space.xs,
        runSpacing: Space.xs,
        children: [
          for (final preset in presets)
            ActionChip(
              key: ValueKey('schedule-preset:$preset'),
              label: Text(preset),
              onPressed: enabled
                  ? () => setState(() {
                      _draft.config['snapshots.schedule'] = preset;
                      _generation++;
                    })
                  : null,
            ),
        ],
      ),
      _choice('snapshots.schedule.stopped', enabled),
      TextFormField(
        key: const ValueKey('set:snapshots.expiry'),
        initialValue: _draft.config['snapshots.expiry'],
        enabled: enabled,
        autocorrect: false,
        enableSuggestions: false,
        decoration:
            fieldDecoration(
              _labels['snapshots.expiry']!,
              errors['snapshots.expiry'],
            ).copyWith(
              helperText: 'Default retention, e.g. 7d, 2w, 1M, 1y. Empty keeps snapshots until deleted.',
              helperMaxLines: 3,
            ),
        onChanged: (text) =>
            setState(() => _draft.config['snapshots.expiry'] = text.trim()),
      ),
      TextFormField(
        key: const ValueKey('set:snapshots.pattern'),
        initialValue: _draft.config['snapshots.pattern'],
        enabled: enabled,
        autocorrect: false,
        enableSuggestions: false,
        decoration:
            fieldDecoration(
              _labels['snapshots.pattern']!,
              errors['snapshots.pattern'],
            ).copyWith(
              helperText: 'Automatic name pattern (default: snap%d).',
              helperMaxLines: 3,
            ),
        onChanged: (text) =>
            setState(() => _draft.config['snapshots.pattern'] = text.trim()),
      ),
    ];
  }

  Widget _environment(Map<String, String> errors, bool enabled) {
    // Errors of a row come once Save was pressed: a new one is half typed.
    String? error(String field) => _tried ? errors[field] : null;
    return IgnorePointer(
      ignoring: !enabled,
      child: RowList<_Variable>(
        title: 'Variables',
        what: 'variable',
        name: 'env',
        rows: _variables,
        newRow: _Variable.new,
        onChanged: () => setState(() {}),
        builder: (i, row, remove) => Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: Space.sm,
          children: [
            Expanded(
              child: TextFormField(
                key: ValueKey('env.$i.key'),
                initialValue: row.name,
                enabled: enabled,
                decoration: fieldDecoration('Variable', error('env.$i.key')),
                autocorrect: false,
                enableSuggestions: false,
                onChanged: (text) => setState(() => row.name = text),
              ),
            ),
            Expanded(
              child: row.shown
                  ? TextFormField(
                      key: ValueKey('env.$i.value'),
                      initialValue: row.value,
                      enabled: enabled,
                      decoration: fieldDecoration(
                        'Value',
                        error('env.$i.value'),
                      ),
                      // A single-line field would drop line breaks unseen.
                      minLines: 1,
                      maxLines: null,
                      inputFormatters: const [NoEnter()],
                      // Often a secret: keep it out of the keyboard's
                      // dictionary.
                      autocorrect: false,
                      enableSuggestions: false,
                      onChanged: (text) => setState(() => row.value = text),
                    )
                  : InputDecorator(
                      decoration: fieldDecoration('Value', null).copyWith(
                        suffixIcon: IconButton(
                          key: ValueKey('env.$i.show'),
                          tooltip: 'Show the value',
                          icon: const Icon(Icons.visibility),
                          onPressed: enabled
                              ? () => setState(() => row.shown = true)
                              : null,
                        ),
                      ),
                      child: const Text('••••••'),
                    ),
            ),
            remove,
          ],
        ),
      ),
    );
  }

  List<Widget> _cloudInit(Map<String, String> errors, bool enabled) {
    Widget text(String key) => TextFormField(
      key: ValueKey('set:$key'),
      initialValue: _draft.config[key],
      enabled: enabled,
      minLines: 4,
      maxLines: 12,
      style: codeStyle.copyWith(
        fontSize: isDense(context) ? FontSizes.bodyDense : FontSizes.input,
      ),
      autocorrect: false,
      enableSuggestions: false,
      smartDashesType: SmartDashesType.disabled,
      smartQuotesType: SmartQuotesType.disabled,
      decoration: fieldDecoration(_labels[key]!, errors[key]),
      onChanged: (value) => setState(() => _draft.config[key] = value),
    );
    return [
      const Text(
        'Cloud-init acts on the first start: a change here does little to an '
        'instance that has started before.',
      ),
      text(userDataKey),
      text(networkConfigKey),
    ];
  }
}
