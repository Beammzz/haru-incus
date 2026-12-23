import 'package:material_ui/material_ui.dart';

import '../../../core/form_fields.dart';
import '../data/cloud_config.dart';
import 'rewrite_text.dart';

enum _Kind { text, list }

/// A setting that has a field.
class _Setting {
  const _Setting.text(this.name, this.path, this.label, {this.hint})
    : kind = _Kind.text,
      rowLabel = null;

  const _Setting.list(this.name, this.path, this.label, {this.rowLabel})
    : kind = _Kind.list,
      hint = null;

  /// Starts the keys of its widgets.
  final String name;
  final List<String> path;
  final _Kind kind;
  final String label;

  /// What an empty text means.
  final String? hint;

  /// What one row of a list is.
  final String? rowLabel;
}

const _settings = [
  _Setting.text(
    'ci-user',
    ['user', 'name'],
    'User name',
    hint: "Empty: the image's own user",
  ),
  _Setting.list(
    'ci-keys',
    ['ssh_authorized_keys'],
    'SSH keys',
    rowLabel: 'SSH key',
  ),
  _Setting.list('ci-packages', ['packages'], 'Packages', rowLabel: 'Package'),
];

const _otherForm = 'Set in another way in the YAML.';

/// A change of a text. With [again], [config] is the text from before the field
/// was emptied, so what the field had is still in it.
typedef ConfigChange = CloudConfig Function(
  CloudConfig config, {
  required bool again,
});

/// Makes [change], which is what was typed in [field]: a setting, or the row of
/// a list. [empties] is set when nothing is left in it. Returns false if it was
/// refused: the fields then show again what the text has.
typedef ConfigWriter = bool Function(
  Object field,
  ConfigChange change, {
  required bool empties,
});

/// The settings of [config] that have a field. They follow it, but what is
/// typed in a field stays as it is while the text has the same value.
class ConfigFields extends StatelessWidget {
  const ConfigFields({
    super.key,
    required this.config,
    required this.locked,
    required this.onWrite,
  });

  final CloudConfig config;
  final bool locked;
  final ConfigWriter onWrite;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final withField = {for (final setting in _settings) setting.path.first};
    final others = config.keys.where((key) => !withField.contains(key));
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 16,
      children: [
        for (final setting in _settings)
          switch (setting.kind) {
            _Kind.text => _TextSetting(
              setting,
              config: config,
              locked: locked,
              onWrite: onWrite,
            ),
            _Kind.list => _ListSetting(
              setting,
              config: config,
              locked: locked,
              onWrite: onWrite,
            ),
          },
        if (others.isNotEmpty)
          Text(
            '${others.length} more '
            '${others.length == 1 ? 'setting is' : 'settings are'} '
            'in the YAML: ${others.join(', ')}',
            style: theme.textTheme.bodySmall?.copyWith(
              color: theme.colorScheme.onSurfaceVariant,
            ),
          ),
      ],
    );
  }
}

/// Whether every step to [path] is a map or isn't there, so that a value can be
/// put there.
bool _isReachable(CloudConfig config, List<String> path) {
  for (var length = 1; length < path.length; length++) {
    final step = config.read(path.sublist(0, length));
    if (step != null && step is! Map) return false;
  }
  return true;
}

/// A setting that is one text.
class _TextSetting extends StatelessWidget {
  const _TextSetting(
    this.setting, {
    required this.config,
    required this.locked,
    required this.onWrite,
  });

  final _Setting setting;
  final CloudConfig config;
  final bool locked;
  final ConfigWriter onWrite;

  @override
  Widget build(BuildContext context) {
    final path = setting.path;
    final value = config.read(path);
    final isKnown =
        _isReachable(config, path) && (value == null || value is String);
    return _FollowingField(
      name: setting.name,
      label: setting.label,
      value: value is String ? value : '',
      helper: isKnown ? setting.hint : _otherForm,
      enabled: isKnown && !locked,
      onChanged: (text) {
        final value = text.trim();
        onWrite(
          setting,
          (config, {required again}) => config.write(path, value),
          empties: value.isEmpty,
        );
      },
    );
  }
}

/// A row of a [_ListSetting].
class _Row {
  _Row() : isInText = false;

  _Row.of(this.item) : isInText = true;

  final field = GlobalKey<_FollowingFieldState>();

  /// As the text has it: a string, or null for a `-` with nothing behind it.
  Object? item;

  /// Whether the text has an item for it. A row that is blank here has none.
  bool isInText;

  String get text => item as String? ?? '';
}

/// A setting that is a list of texts.
class _ListSetting extends StatefulWidget {
  const _ListSetting(
    this.setting, {
    required this.config,
    required this.locked,
    required this.onWrite,
  });

  final _Setting setting;
  final CloudConfig config;
  final bool locked;
  final ConfigWriter onWrite;

  @override
  State<_ListSetting> createState() => _ListSettingState();
}

class _ListSettingState extends State<_ListSetting> {
  final _rows = <_Row>[];

  /// While it isn't set, the rows are only hidden: `- 7zip` is a number while
  /// it is typed.
  bool _isKnown = true;

  /// The row that Add made last. It takes the focus when it is first shown.
  _Row? _added;

  @override
  void initState() {
    super.initState();
    _follow();
  }

  @override
  void didUpdateWidget(_ListSetting old) {
    super.didUpdateWidget(old);
    _follow();
  }

  /// Show what the text has. Blank rows that aren't in it stay.
  void _follow() {
    final value = widget.config.read(widget.setting.path) ?? const <Object?>[];
    _isKnown = value is List && value.every((i) => i == null || i is String);
    if (!_isKnown) {
      _added = null;
      return;
    }
    final items = value as List;
    final inText = _rows.where((row) => row.isInText).toList();
    for (final (i, item) in items.indexed) {
      i < inText.length ? inText[i].item = item : _rows.add(_Row.of(item));
    }
    inText.skip(items.length).forEach(_rows.remove);
  }

  /// Writes what is typed in [row], and only that. If it is refused, the row
  /// is as before.
  bool _write(_Row row, String text) {
    // Its place in the text, which has no blank rows.
    final index = _rows
        .takeWhile((other) => other != row)
        .where((other) => other.isInText)
        .length;
    final value = text.trim();
    final isWritten = widget.onWrite(
      row,
      (config, {required again}) => config.writeItem(
        widget.setting.path,
        index,
        value,
        insert: !row.isInText && !again,
      ),
      empties: value.isEmpty,
    );
    if (!isWritten) return false;
    row
      ..item = value
      ..isInText = value.isNotEmpty;
    return true;
  }

  void _type(_Row row, String text) => setState(() {
    // Several lines were pasted: each is a row of its own.
    final lines = [
      for (final line in text.split('\n'))
        if (line.trim().isNotEmpty) line,
    ];
    if (!_write(row, lines.firstOrNull ?? '')) return;
    var at = _rows.indexOf(row);
    for (final line in lines.skip(1)) {
      final added = _Row();
      _rows.insert(++at, added);
      if (!_write(added, line)) {
        _rows.remove(added);
        return;
      }
    }
  });

  void _remove(_Row row) => setState(() {
    if (!_write(row, '')) return;
    row.field.currentState?.leave();
    _rows.remove(row);
  });

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final _ListSetting(:setting, :locked) = widget;
    final _Setting(:name, :rowLabel) = setting;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(setting.label, style: theme.textTheme.titleSmall),
        const SizedBox(height: 8),
        if (_isKnown) ...[
          for (final (i, row) in _rows.indexed)
            Padding(
              key: ObjectKey(row),
              padding: const EdgeInsets.only(bottom: 8),
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Expanded(
                    child: _FollowingField(
                      key: row.field,
                      name: '$name.$i',
                      label: rowLabel!,
                      value: row.text,
                      maxLines: 4,
                      enabled: !locked,
                      takesFocus: row == _added,
                      onChanged: (text) => _type(row, text),
                    ),
                  ),
                  // A click on it leaves the focus in the text field.
                  TextFieldTapRegion(
                    child: IconButton(
                      key: ValueKey('$name.$i.remove'),
                      tooltip: 'Remove $rowLabel',
                      icon: const Icon(Icons.close),
                      onPressed: locked ? null : () => _remove(row),
                    ),
                  ),
                ],
              ),
            ),
          Align(
            alignment: Alignment.centerLeft,
            child: TextButton.icon(
              key: ValueKey('$name-add'),
              icon: const Icon(Icons.add),
              label: const Text('Add'),
              onPressed: locked
                  ? null
                  : () => setState(() => _rows.add(_added = _Row())),
            ),
          ),
        ] else
          Text(
            _otherForm,
            style: theme.textTheme.bodySmall?.copyWith(
              color: theme.colorScheme.onSurfaceVariant,
            ),
          ),
      ],
    );
  }
}

/// A text field that shows [value]. It leaves alone what is typed in it while
/// that is the same but for the spaces around it.
class _FollowingField extends StatefulWidget {
  const _FollowingField({
    super.key,
    required this.name,
    required this.label,
    required this.value,
    required this.enabled,
    required this.onChanged,
    this.helper,
    this.maxLines = 1,
    this.takesFocus = false,
  });

  /// The key of the text field. It may change: a row moves up when one above it
  /// is removed.
  final String name;
  final String label;
  final String value;
  final bool enabled;
  final ValueChanged<String> onChanged;
  final String? helper;
  final int maxLines;

  /// Whether it has the focus from the start.
  final bool takesFocus;

  @override
  State<_FollowingField> createState() => _FollowingFieldState();
}

class _FollowingFieldState extends State<_FollowingField> {
  late final _controller = TextEditingController(text: widget.value);
  final _focus = FocusNode();

  /// With it, the text field stays the same one when its name changes.
  final _fieldKey = GlobalKey();

  @override
  void initState() {
    super.initState();
    if (widget.takesFocus) _focus.requestFocus();
  }

  /// Gives the focus up. Left to itself, it goes back to where it was before
  /// when the field is removed, maybe far up in the page.
  void leave() {
    if (_focus.hasFocus) _focus.unfocus();
  }

  @override
  void didUpdateWidget(_FollowingField old) {
    super.didUpdateWidget(old);
    final (typed, value) = (_controller.text, widget.value);
    final hasStrayBreak = typed.contains('\n') && !value.contains('\n');
    if (typed.trim() != value.trim() || hasStrayBreak) {
      _controller.rewrite(value);
    }
  }

  @override
  void dispose() {
    _controller.dispose();
    _focus.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => KeyedSubtree(
    key: ValueKey(widget.name),
    child: TextField(
      key: _fieldKey,
      controller: _controller,
      focusNode: _focus,
      enabled: widget.enabled,
      decoration: fieldDecoration(widget.label, null).copyWith(
        helperText: widget.helper,
        helperMaxLines: 2,
        // It can say why the field is off, so it isn't greyed out with it.
        helperStyle: TextStyle(
          color: Theme.of(context).colorScheme.onSurfaceVariant,
        ),
      ),
      minLines: 1,
      maxLines: widget.maxLines,
      inputFormatters: [if (widget.maxLines > 1) const NoEnter()],
      autocorrect: false,
      enableSuggestions: false,
      onChanged: widget.onChanged,
    ),
  );
}
