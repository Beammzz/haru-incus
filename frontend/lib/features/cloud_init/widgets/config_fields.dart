import 'package:material_ui/material_ui.dart';

import '../../../core/confirm.dart';
import '../../../core/tokens.dart';
import '../data/cloud_config.dart';
import '../data/settings.dart';
import 'add_setting.dart';
import 'package_marks.dart';
import 'setting_field.dart';

/// A setting that has a field.
class _Setting {
  const _Setting.text(this.name, this.path, this.label, {this.help})
    : kind = SettingKind.text,
      rowLabel = null,
      choices = const [],
      isLong = false;

  const _Setting.list(this.name, this.path, this.label, {this.rowLabel})
    : kind = SettingKind.list,
      help = null,
      choices = const [],
      isLong = false;

  /// One from the list.
  _Setting.of(Setting setting)
    : name = 'ci-${setting.key}',
      path = [setting.key],
      kind = setting.kind,
      label = setting.label,
      help = setting.help,
      rowLabel = switch (setting.kind) {
        SettingKind.commands => 'Command',
        SettingKind.files => 'File',
        _ => 'Entry',
      },
      choices = setting.choices,
      isLong = setting.isLong;

  /// Starts the keys of its widgets.
  final String name;
  final List<String> path;
  final SettingKind kind;
  final String label;

  /// What it does, or what an empty text means.
  final String? help;

  /// What one row of a list is.
  final String? rowLabel;
  final List<String> choices;
  final bool isLong;
}

/// These always show.
const _settings = [
  _Setting.text(
    'ci-user',
    ['user', 'name'],
    'User name',
    help: "Empty: the image's own user",
  ),
  _Setting.list(
    'ci-keys',
    ['ssh_authorized_keys'],
    'SSH keys',
    rowLabel: 'SSH key',
  ),
  _Setting.list('ci-packages', ['packages'], 'Packages', rowLabel: 'Package'),
];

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

/// The settings of [config] that have a field, and a button to add more. They
/// follow it, but what is typed in a field stays as it is while the text has the
/// same value.
class ConfigFields extends StatefulWidget {
  const ConfigFields({
    super.key,
    required this.config,
    required this.locked,
    required this.os,
    required this.marks,
    required this.onWrite,
    required this.onInsert,
  });

  final CloudConfig config;
  final bool locked;

  /// Of the image, if there is one.
  final String? os;

  /// Of the packages, if there is an image.
  final PackageMarks? marks;
  final ConfigWriter onWrite;

  /// Puts an example into the text.
  final ValueChanged<String> onInsert;

  @override
  State<ConfigFields> createState() => _ConfigFieldsState();
}

class _ConfigFieldsState extends State<ConfigFields> {
  /// The settings that aren't in the text and have a field: added and still
  /// empty, or emptied.
  final _empty = <String>{};

  /// The one that was just added.
  String? _added;

  /// Where each field from the list is.
  final _places = <String, GlobalKey>{};

  @override
  void didUpdateWidget(ConfigFields old) {
    super.didUpdateWidget(old);
    _empty.removeAll(widget.config.keys);
  }

  Future<void> _add() async {
    final setting = await showDialog<Setting>(
      context: context,
      builder: (_) => AddSettingDialog(
        os: widget.os,
        used: {...widget.config.keys, ..._empty},
      ),
    );
    if (setting == null || !mounted) return;
    if (setting.example case final example?) return widget.onInsert(example);
    final key = setting.key;
    final value = switch (setting.kind) {
      SettingKind.onOff => true,
      SettingKind.choice => Setting.valueOf(setting.choices.first),
      _ => null,
    };
    if (value != null && !_write(key, value)) return;
    setState(() {
      _empty.add(key);
      _added = key;
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      // Shown again later, it doesn't take the focus from the YAML.
      _added = null;
      _places[key]?.currentContext?.findRenderObject()?.showOnScreen();
    });
  }

  Future<void> _remove(Setting setting) async {
    final Setting(:key, :label) = setting;
    final count = _count(widget.config.read([key]));
    if (count > 1 &&
        !await confirm(
          context,
          title: 'Remove $count values?',
          text: 'This takes $key ($label) out of the YAML.',
          action: 'Remove',
        )) {
      return;
    }
    if (!mounted || !_write(key, null)) return;
    leaveFocus(_places[key]?.currentContext);
    setState(() => _empty.remove(key));
  }

  /// How many texts, numbers and such are in [value].
  static int _count(Object? value) => switch (value) {
    Map() => _count([...value.values]),
    List() => value.fold(0, (count, item) => count + _count(item)),
    null => 0,
    _ => 1,
  };

  /// Writes all of the setting [key]. Null takes it away.
  bool _write(String key, Object? value) => widget.onWrite(
    'ci-$key',
    (config, {required again}) => config.write([key], value),
    empties: value == null,
  );

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final ConfigFields(:config, :locked) = widget;
    final keys = {...config.keys};
    final withField = {
      for (final setting in _settings) setting.path.first,
      for (final setting in settings)
        if (setting.kind != SettingKind.example) setting.key,
    };
    final others = keys.difference(withField);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Space.lg,
      children: [
        for (final setting in _settings) _field(setting),
        ?_sshServer(),
        for (final setting in settings)
          if (setting.kind != SettingKind.example &&
              (keys.contains(setting.key) || _empty.contains(setting.key)))
            KeyedSubtree(
              key: _places.putIfAbsent(setting.key, GlobalKey.new),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  _field(
                    _Setting.of(setting),
                    isAdded: setting.key == _added,
                    remove: RemoveButton(
                      name: 'ci-${setting.key}-remove',
                      what: setting.label,
                      onPressed: locked ? null : () => _remove(setting),
                    ),
                  ),
                  if (setting.limit(widget.os) case final limit?)
                    Text(limit, style: theme.textTheme.bodySmall),
                ],
              ),
            ),
        Align(
          alignment: Alignment.centerLeft,
          child: OutlinedButton.icon(
            key: const ValueKey('ci-add-setting'),
            icon: const Icon(Icons.add),
            label: const Text('Add setting'),
            onPressed: locked ? null : _add,
          ),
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

  /// The images have no SSH server, which a key is of no use without.
  Widget? _sshServer() {
    final ConfigFields(:config, :locked, :os) = widget;
    final keys = config.read(['ssh_authorized_keys']);
    final names = config.packageNames;
    if (os == null ||
        keys is! List ||
        !keys.any((key) => key is String && key.isNotEmpty) ||
        names.contains('openssh-server') ||
        names.contains('openssh')) {
      return null;
    }
    final server = const {'Alpine', 'Archlinux', 'Opensuse'}.contains(os)
        ? 'openssh'
        : 'openssh-server';
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        const Text('The image has no SSH server.'),
        TextButton.icon(
          key: const ValueKey('ci-ssh-server'),
          icon: const Icon(Icons.add),
          label: Text('Add $server'),
          onPressed: locked
              ? null
              : () =>
                    widget.onWrite('ci-ssh-server', (config, {required again}) {
                      final rows = config.read(['packages']);
                      final end = rows is List ? rows.length : 0;
                      return config.writeItem(['packages'], end, server);
                    }, empties: false),
        ),
      ],
    );
  }

  Widget _field(_Setting setting, {bool isAdded = false, Widget? remove}) {
    final ConfigFields(:config, :locked) = widget;
    final _Setting(:name, :path, :label, :help) = setting;
    final value = config.read(path);
    bool onWrite(Object field, ConfigChange change, {required bool empties}) {
      if (!widget.onWrite(field, change, empties: empties)) return false;
      // If something is left, it is taken out again with the new text.
      if (empties) _empty.add(path.first);
      return true;
    }

    bool write(Object value) => onWrite(
      name,
      (config, {required again}) => config.write(path, value),
      empties: false,
    );
    final field = switch (setting.kind) {
      SettingKind.text => _TextSetting(
        setting,
        config: config,
        locked: locked,
        isAdded: isAdded,
        onWrite: onWrite,
      ),
      SettingKind.onOff => OnOffField(
        name: name,
        label: label,
        help: help,
        value: value,
        locked: locked,
        onChanged: write,
      ),
      SettingKind.choice => ChoiceField(
        name: name,
        label: label,
        help: help,
        choices: setting.choices,
        value: value,
        locked: locked,
        onChanged: write,
      ),
      _ => _ListSetting(
        setting,
        config: config,
        locked: locked,
        isAdded: isAdded,
        remove: remove,
        marks: name == 'ci-packages' ? widget.marks : null,
        onWrite: onWrite,
      ),
    };
    if (remove == null || field is _ListSetting) return field;
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Expanded(child: field),
        remove,
      ],
    );
  }
}

/// What is typed in a field, without the spaces around it. In several lines they
/// stay, and with [isLong] a line break at the end too: more can follow.
String _typed(String text, {bool isLong = false}) {
  final value = text.trim();
  final hasLines =
      value.contains('\n') || isLong && value.isNotEmpty && text.contains('\n');
  return hasLines ? text : value;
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
    required this.isAdded,
    required this.onWrite,
  });

  final _Setting setting;
  final CloudConfig config;
  final bool locked;

  /// Whether it was just added.
  final bool isAdded;
  final ConfigWriter onWrite;

  @override
  Widget build(BuildContext context) {
    final _Setting(:path, :isLong) = setting;
    final value = config.read(path);
    final isKnown =
        _isReachable(config, path) &&
        (value == null ||
            // A field of one line would lose the line breaks.
            value is String && (isLong || !value.trim().contains('\n')));
    return FollowingField(
      name: setting.name,
      label: setting.label,
      value: value is String ? value : '',
      helper: isKnown ? setting.help : otherForm,
      enabled: isKnown && !locked,
      maxLines: isLong ? null : 1,
      takesEnter: isLong,
      takesFocus: isAdded,
      onChanged: (text) {
        final value = _typed(text, isLong: isLong);
        onWrite(
          setting.name,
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

  final field = GlobalKey();

  /// As the text has it: null is a `-` with nothing behind it.
  Object? item;

  /// Whether the text has an item for it. A row that is blank here has none.
  bool isInText;

  /// Whether it can be typed in: not a command that is a list.
  bool get isText => item is String?;

  /// The package that it names, in the list of them.
  String get package => CloudConfig.packageName(text);

  String get text => switch (item) {
    null => '',
    final List<Object?> words => words.join(' '),
    final item => '$item',
  };
}

/// A setting that is a list: of texts, commands or files.
class _ListSetting extends StatefulWidget {
  const _ListSetting(
    this.setting, {
    required this.config,
    required this.locked,
    required this.isAdded,
    required this.remove,
    required this.marks,
    required this.onWrite,
  });

  final _Setting setting;
  final CloudConfig config;
  final bool locked;

  /// Whether it was just added.
  final bool isAdded;

  /// The x for all of it.
  final Widget? remove;

  /// For the list of packages.
  final PackageMarks? marks;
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
    if (widget.isAdded) _rows.add(_added = _Row());
  }

  @override
  void didUpdateWidget(_ListSetting old) {
    super.didUpdateWidget(old);
    _follow();
  }

  /// Show what the text has. Blank rows that aren't in it stay.
  void _follow() {
    final path = widget.setting.path;
    final value = widget.config.read(path) ?? const <Object?>[];
    // The other kinds lock only the row.
    _isKnown = widget.setting.kind == SettingKind.list
        ? widget.config.isTextList(path)
        : value is List;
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

  /// Writes what [change] makes of the item of [row], and only that; null and
  /// '' for none. [field] is where it was typed. If it is refused, the row is as
  /// before.
  bool _write(
    _Row row,
    Object field,
    Object? Function(Object? item) change, {
    required bool empties,
  }) {
    // Its place in the text, which has no blank rows.
    final index = _rows
        .takeWhile((other) => other != row)
        .where((other) => other.isInText)
        .length;
    Object? item;
    final isWritten = widget.onWrite(field, (config, {required again}) {
      final path = widget.setting.path;
      final isThere = row.isInText || again;
      item = change(isThere ? (config.read(path)! as List)[index] : null);
      return config.writeItem(path, index, item, insert: !isThere);
    }, empties: empties);
    if (!isWritten) return false;
    row
      ..item = item
      ..isInText = item != null && item != '';
    return true;
  }

  bool _writeText(_Row row, String text) {
    final value = _typed(text, isLong: row.text.contains('\n'));
    return _write(row, row, (_) => value, empties: value.isEmpty);
  }

  void _typeInFile(_Row row, String key, String text) => setState(() {
    final value = key == 'content' ? text : text.trim();
    _write(row, (row, key), (item) {
      final file = {...?item as Map<Object?, Object?>?};
      value.isEmpty ? file.remove(key) : file[key] = value;
      return file.isEmpty ? null : file;
    }, empties: value.isEmpty);
  });

  void _type(_Row row, String text) => setState(() {
    // A command can have several lines.
    if (widget.setting.kind == SettingKind.commands) {
      _writeText(row, text);
      return;
    }
    // Several lines were pasted: each is a row of its own.
    final lines = [
      for (final line in text.split('\n'))
        if (line.trim().isNotEmpty) line,
    ];
    if (!_writeText(row, lines.firstOrNull ?? '')) return;
    var at = _rows.indexOf(row);
    for (final line in lines.skip(1)) {
      final added = _Row();
      _rows.insert(++at, added);
      if (!_writeText(added, line)) {
        _rows.remove(added);
        return;
      }
    }
  });

  void _remove(_Row row) => setState(() {
    if (!_write(row, row, (_) => null, empties: true)) return;
    leaveFocus(row.field.currentContext);
    _rows.remove(row);
  });

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final _ListSetting(:setting, :locked) = widget;
    final _Setting(:name, :rowLabel) = setting;
    final small = theme.textTheme.bodySmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            Expanded(
              child: Text(setting.label, style: theme.textTheme.titleSmall),
            ),
            ?widget.remove,
          ],
        ),
        if (setting.help case final help?) ...[
          Text(help, style: small),
          const SizedBox(height: Space.xs),
        ],
        const SizedBox(height: Space.sm),
        if (_isKnown) ...[
          for (final (i, row) in _rows.indexed)
            Padding(
              key: ObjectKey(row),
              // A file is several fields. A mark stays clear of the next label.
              padding: EdgeInsets.only(
                bottom: setting.kind == SettingKind.files
                    ? Space.xl
                    : packageMark(widget.marks, row.package) != null
                    ? Space.lg
                    : Space.sm,
              ),
              child: FocusTraversalGroup(
                policy: OrderedTraversalPolicy(),
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Expanded(
                      child: FocusTraversalOrder(
                        order: const NumericFocusOrder(0),
                        child: setting.kind == SettingKind.files
                            ? FileFields(
                                key: row.field,
                                name: '$name.$i',
                                number: i + 1,
                                file: row.item,
                                locked: locked,
                                takesFocus: row == _added,
                                onChanged: (key, text) =>
                                    _typeInFile(row, key, text),
                              )
                            : Column(
                                crossAxisAlignment: CrossAxisAlignment.stretch,
                                children: [
                                  FollowingField(
                                    key: row.field,
                                    name: '$name.$i',
                                    label: rowLabel!,
                                    spoken: '$rowLabel ${i + 1}',
                                    value: row.text,
                                    helper: row.isText ? null : otherForm,
                                    maxLines: 4,
                                    takesEnter: row.text.contains('\n'),
                                    enabled: row.isText && !locked,
                                    takesFocus: row == _added,
                                    onChanged: (text) => _type(row, text),
                                  ),
                                  ?packageMark(widget.marks, row.package),
                                ],
                              ),
                      ),
                    ),
                    FocusTraversalOrder(
                      order: const NumericFocusOrder(1),
                      child: RemoveButton(
                        name: '$name.$i.remove',
                        what: '$rowLabel ${i + 1}',
                        onPressed: locked ? null : () => _remove(row),
                      ),
                    ),
                  ],
                ),
              ),
            ),
          CantCheck(widget.marks, _rows.map((row) => row.package)),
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
          Text(otherForm, style: small),
      ],
    );
  }
}
