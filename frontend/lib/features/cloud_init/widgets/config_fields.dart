import 'dart:math';

import 'package:material_ui/material_ui.dart';

import '../../create/widgets/rows.dart' show NoEnter, fieldDecoration;
import '../data/cloud_config.dart';

/// The top-level keys that have a field.
const _withField = {'user', 'ssh_authorized_keys', 'packages'};

const _otherForm = 'Set in another way in the YAML.';

/// Puts one value into the text, or takes its key away if it is empty. Returns
/// false if that was refused: the fields then show again what the text has.
typedef ConfigWriter = bool Function(List<String> path, Object? value);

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
    final others = config.keys.where((key) => !_withField.contains(key));
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 16,
      children: [
        _TextSetting(
          name: 'ci-user',
          label: 'User name',
          path: const ['user', 'name'],
          hint: "Empty: the image's own user",
          config: config,
          locked: locked,
          onWrite: onWrite,
        ),
        _ListSetting(
          name: 'ci-keys',
          title: 'SSH keys',
          what: 'SSH key',
          path: const ['ssh_authorized_keys'],
          config: config,
          locked: locked,
          onWrite: onWrite,
        ),
        _ListSetting(
          name: 'ci-packages',
          title: 'Packages',
          what: 'Package',
          path: const ['packages'],
          config: config,
          locked: locked,
          onWrite: onWrite,
        ),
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
  const _TextSetting({
    required this.name,
    required this.label,
    required this.path,
    required this.hint,
    required this.config,
    required this.locked,
    required this.onWrite,
  });

  final String name;
  final String label;
  final List<String> path;
  final String hint;
  final CloudConfig config;
  final bool locked;
  final ConfigWriter onWrite;

  @override
  Widget build(BuildContext context) {
    final value = config.read(path);
    final isKnown =
        _isReachable(config, path) && (value == null || value is String);
    return _FollowingField(
      name: name,
      label: label,
      value: value is String ? value : '',
      helper: isKnown ? hint : _otherForm,
      enabled: isKnown && !locked,
      onChanged: (text) => onWrite(path, text.trim()),
    );
  }
}

/// A row of a [_ListSetting].
class _Row {
  _Row() : isInText = false;

  _Row.of(this.item) : isInText = true;

  final id = UniqueKey();

  /// As the text has it: a string, or null for a `-` with nothing behind it.
  Object? item;

  /// Whether the text has an item for it. A row that is blank here has none.
  bool isInText;

  String get text => item as String? ?? '';
}

/// A setting that is a list of texts.
class _ListSetting extends StatefulWidget {
  const _ListSetting({
    required this.name,
    required this.title,
    required this.what,
    required this.path,
    required this.config,
    required this.locked,
    required this.onWrite,
  });

  final String name;
  final String title;
  final String what;
  final List<String> path;
  final CloudConfig config;
  final bool locked;
  final ConfigWriter onWrite;

  @override
  State<_ListSetting> createState() => _ListSettingState();
}

class _ListSettingState extends State<_ListSetting> {
  final _rows = <_Row>[];
  bool _isKnown = true;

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
    final value = widget.config.read(widget.path) ?? const <Object?>[];
    _isKnown = value is List && value.every((i) => i == null || i is String);
    if (!_isKnown) return _rows.clear();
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
    final items = [
      for (final row in _rows)
        if (row.isInText) row.item,
    ];
    final index = _rows
        .takeWhile((other) => other != row)
        .where((other) => other.isInText)
        .length;
    final value = text.trim();
    if (row.isInText) items.removeAt(index);
    if (value.isNotEmpty) items.insert(index, value);
    if (!widget.onWrite(widget.path, items)) return false;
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
    if (_write(row, '')) _rows.remove(row);
  });

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final _ListSetting(:name, :what, :locked) = widget;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(widget.title, style: theme.textTheme.titleSmall),
        const SizedBox(height: 8),
        for (final (i, row) in _rows.indexed)
          Padding(
            key: row.id,
            padding: const EdgeInsets.only(bottom: 8),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Expanded(
                  child: _FollowingField(
                    name: '$name.$i',
                    label: what,
                    value: row.text,
                    maxLines: 4,
                    enabled: !locked,
                    onChanged: (text) => _type(row, text),
                  ),
                ),
                IconButton(
                  key: ValueKey('$name.$i.remove'),
                  tooltip: 'Remove $what',
                  icon: const Icon(Icons.close),
                  onPressed: locked ? null : () => _remove(row),
                ),
              ],
            ),
          ),
        if (_isKnown)
          Align(
            alignment: Alignment.centerLeft,
            child: TextButton.icon(
              key: ValueKey('$name-add'),
              icon: const Icon(Icons.add),
              label: const Text('Add'),
              onPressed: locked
                  ? null
                  : () => setState(() => _rows.add(_Row())),
            ),
          )
        else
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
    required this.name,
    required this.label,
    required this.value,
    required this.enabled,
    required this.onChanged,
    this.helper,
    this.maxLines = 1,
  });

  /// The key of the text field.
  final String name;
  final String label;
  final String value;
  final bool enabled;
  final ValueChanged<String> onChanged;
  final String? helper;
  final int maxLines;

  @override
  State<_FollowingField> createState() => _FollowingFieldState();
}

class _FollowingFieldState extends State<_FollowingField> {
  late final _controller = TextEditingController(text: widget.value);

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
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => TextField(
    key: ValueKey(widget.name),
    controller: _controller,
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
  );
}

extension RewriteText on TextEditingController {
  /// Replaces the text. The cursor stays at the letters where it was.
  void rewrite(String after) {
    final before = text;
    final shorter = min(before.length, after.length);
    var start = 0;
    while (start < shorter && before[start] == after[start]) {
      start++;
    }
    var end = 0;
    while (end < shorter - start &&
        before[before.length - 1 - end] == after[after.length - 1 - end]) {
      end++;
    }
    int moved(int offset) => offset <= start
        ? offset
        : offset >= before.length - end
        ? offset + after.length - before.length
        // In what was replaced.
        : after.length - end;
    value = TextEditingValue(
      text: after,
      selection: selection.copyWith(
        baseOffset: moved(selection.baseOffset),
        extentOffset: moved(selection.extentOffset),
      ),
    );
  }
}
