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
import '../../instances/data/instance_view.dart';
import '../../instances/providers/instance_detail_provider.dart';
import '../../storage/widgets/job_dialog.dart';
import '../data/edit_form.dart';
import '../data/editor_target.dart';
import '../providers/editor_provider.dart';

/// The parts of the settings that have a form of their own.
enum SettingsSection {
  general('General'),
  boot('Boot'),
  security('Security'),
  environment('Environment'),
  cloudInit('Cloud-init');

  const SettingsSection(this.label);

  final String label;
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
  _Variable({super.name, super.value, this.shown = true});

  bool shown;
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
        if (row.shown) row.name.trim(),
    };
    _variables
      ..clear()
      ..addAll([
        for (final MapEntry(:key, :value) in _draft.config.entries)
          if (key.startsWith(environment))
            _Variable(
              name: key.substring(environment.length),
              value: value,
              shown: shown.contains(key.substring(environment.length)),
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
          if (!row.isBlank) '$environment${row.name.trim()}': row.value,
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
      case SettingsSection.general || SettingsSection.security:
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
          final name = row.name.trim();
          if (!_variableName.hasMatch(name)) {
            errors['env.$i.key'] = 'Not a variable name.';
          } else if (!names.add(name)) {
            errors['env.$i.key'] = 'Given twice.';
          }
          if (row.value.isEmpty) {
            errors['env.$i.value'] = 'Incus keeps no empty value.';
          } else if (row.value != was['$environment$name'] &&
              _controlButTab.hasMatch(row.value)) {
            errors['env.$i.value'] = "Line breaks and the like aren't allowed.";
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
      _start(now, rebase(_base, now, _edited));
      _generation++;
      _readAgain = true;
    });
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
      codeReason: 'This gives the instance more access to the host.',
      ready: !settingsDiff(_base, _edited).changesNothing || errors.isNotEmpty,
      start: () {
        setState(() => _tried = true);
        final body = settingsDiff(_base, _edited);
        if (_errors().isNotEmpty || body.changesNothing) return null;
        setState(() => _readAgain = false);
        return (_) async => ActionResponse(jobId: await target.settings(body));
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
              SettingsSection.boot => _boot(errors, enabled),
              SettingsSection.security => _security(enabled),
              SettingsSection.environment => [_environment(errors, enabled)],
              SettingsSection.cloudInit => _cloudInit(errors, enabled),
            },
          ),
        ),
        if (_readAgain)
          const Text(
            'It was read again: the form shows it as it is now, with your '
            'changes.',
          ),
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
    final project = target is InstanceTarget
        ? target.instance.project
        : defaultProject;
    final options = ref.watch(
      hostOptionsProvider((hostId: target.hostId, project: project)),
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

  /// A switch that can also be left to the profiles.
  Widget _choice(String key, String label, bool enabled) {
    final value = _draft.config[key] ?? '';
    // What applies while it isn't set, if that can be told.
    final own = SettingsDraft.of(_base).config.containsKey(key);
    final given = own ? null : effectiveConfig(ref, widget.target)[key];
    return DropdownButtonFormField<String>(
      key: ValueKey('set:$key'),
      initialValue: value.isEmpty ? '' : '${isOn(value)}',
      isExpanded: true,
      decoration: fieldDecoration(label, null),
      items: [
        DropdownMenuItem(
          value: '',
          child: Text(
            given == null
                ? 'Not set'
                : 'Not set: ${isOn(given) ? 'on' : 'off'}, from a profile',
            overflow: TextOverflow.ellipsis,
          ),
        ),
        const DropdownMenuItem(value: 'true', child: Text('On')),
        const DropdownMenuItem(value: 'false', child: Text('Off')),
      ],
      onChanged: enabled
          ? (picked) => setState(() => _draft.config[key] = picked!)
          : null,
    );
  }

  Widget _number(
    String key,
    String label,
    Map<String, String> errors,
    bool enabled,
  ) => TextFormField(
    key: ValueKey('set:$key'),
    initialValue: _draft.config[key],
    enabled: enabled,
    keyboardType: const TextInputType.numberWithOptions(signed: true),
    inputFormatters: [FilteringTextInputFormatter.allow(RegExp('[0-9-]'))],
    decoration: fieldDecoration(label, errors[key]),
    onChanged: (text) => setState(() => _draft.config[key] = text),
  );

  List<Widget> _boot(Map<String, String> errors, bool enabled) => [
    _choice('boot.autostart', 'Autostart', enabled),
    _number('boot.autostart.priority', 'Start order', errors, enabled),
    const Text('A higher number starts earlier.'),
    _number('boot.autostart.delay', 'Delay after it (s)', errors, enabled),
  ];

  List<Widget> _security(bool enabled) => [
    if (_base.kind != 'vm') ...[
      _choice('security.nesting', 'Nesting', enabled),
      _choice('security.privileged', 'Privileged', enabled),
    ],
    _choice('security.protection.delete', 'Delete protection', enabled),
    if (_base.kind == 'vm' || _base.kind == 'profile')
      _choice('security.secureboot', 'Secure Boot', enabled),
  ];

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
                          onPressed: () => setState(() => row.shown = true),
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
    Widget text(String key, String label) => TextFormField(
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
      decoration: fieldDecoration(label, errors[key]),
      onChanged: (value) => setState(() => _draft.config[key] = value),
    );
    return [
      const Text(
        'Cloud-init acts on the first start: a change here does little to an '
        'instance that has started before.',
      ),
      text(userDataKey, 'User data'),
      text(networkConfigKey, 'Network config'),
    ];
  }
}
