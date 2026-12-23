import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../data/cloud_config.dart';
import '../data/cloud_target.dart';
import '../data/settings.dart';
import '../providers/package_check_provider.dart';
import 'config_fields.dart';
import 'package_marks.dart';
import 'rewrite_text.dart';
import 'setting_field.dart';

/// From this width on, the fields and the YAML are side by side.
const _twoColumnsWidth = 720.0;

/// An edit that left nothing in [field]. [before] is what was there.
typedef _Emptied = ({Object field, CloudConfig before});

/// A cloud-init text as fields and as YAML. Both show the same text and follow
/// each other while one of them is typed in. [onChanged] gets every change.
class CloudInitEditor extends ConsumerStatefulWidget {
  const CloudInitEditor({
    super.key,
    required this.text,
    required this.onChanged,
    this.error,
    this.target,
  });

  final String text;
  final ValueChanged<String> onChanged;
  final String? error;
  final CloudTarget? target;

  @override
  ConsumerState<CloudInitEditor> createState() => _CloudInitEditorState();
}

class _CloudInitEditorState extends ConsumerState<CloudInitEditor>
    with SingleTickerProviderStateMixin {
  /// With a cursor from the start: undo skips a text that has none.
  late final _yaml = TextEditingController.fromValue(
    TextEditingValue(
      text: widget.text,
      selection: TextSelection.collapsed(offset: widget.text.length),
    ),
  );
  final _yamlFocus = FocusNode();
  late final TabController _tabs;

  /// Around all of the fields, and around the YAML.
  final _panes = [
    for (var i = 0; i < 2; i++)
      FocusNode(canRequestFocus: false, skipTraversal: true),
  ];

  // With them, what is typed and the cursor stay when the layout changes.
  final _fieldsKey = GlobalKey();
  final _yamlKey = GlobalKey();

  late CloudConfig _config = CloudConfig.parse(widget.text);

  /// The last one that could be read, which the fields show.
  late CloudConfig? _readable = _config.problem == null ? _config : null;

  /// Whether [_keepTypedFieldInPlace] waits for the next frame. Once is enough
  /// for all answers until then.
  bool _isKeeping = false;

  /// Why the last change of a field wasn't made.
  String? _refused;

  /// The last change of the text, if it was one. Typing in the field again
  /// starts from the text before it. Else its key would go to the end, without
  /// its comments.
  _Emptied? _emptied;

  @override
  void initState() {
    super.initState();
    _tabs = TabController(length: 2, vsync: this)..addListener(_onTab);
  }

  void _onTab() {
    // Else the focus goes back to where it was before, far up in the page.
    if (_panes[1 - _tabs.index].hasFocus) {
      FocusManager.instance.primaryFocus?.unfocus();
    }
    setState(() {});
  }

  @override
  void didUpdateWidget(CloudInitEditor old) {
    super.didUpdateWidget(old);
    if (widget.text == old.text || widget.text == _config.text) return;
    // Another text, not a change of this one.
    _readable = null;
    _emptied = null;
    _use(CloudConfig.parse(widget.text));
    _yaml.rewrite(widget.text);
  }

  @override
  void dispose() {
    _yaml.dispose();
    _yamlFocus.dispose();
    for (final pane in _panes) {
      pane.dispose();
    }
    _tabs.dispose();
    super.dispose();
  }

  void _use(CloudConfig config) {
    _config = config;
    if (config.problem == null) _readable = config;
    _refused = null;
  }

  void _typeYaml(String text) {
    _emptied = null;
    setState(() => _use(CloudConfig.parse(text)));
    widget.onChanged(text);
  }

  bool _write(Object field, ConfigChange change, {required bool empties}) {
    final emptied = _emptied;
    final again = !empties && emptied != null && emptied.field == field;
    final CloudConfig config;
    try {
      config = change(again ? emptied.before : _config, again: again);
    } on CloudEditRefused catch (refused) {
      setState(() => _refused = refused.message);
      return false;
    }
    final before = _config;
    setState(() => _use(config));
    if (config.text != before.text) {
      _emptied = empties ? (field: field, before: before) : null;
      _yaml.rewrite(config.text);
      widget.onChanged(config.text);
    }
    return true;
  }

  void _insert(String example) {
    final CloudConfig config;
    final TextSelection selection;
    try {
      final (config: added, :start, :end) = _config.insert(example);
      config = added;
      selection = TextSelection(baseOffset: start, extentOffset: end);
    } on CloudEditRefused catch (refused) {
      setState(() => _refused = refused.message);
      return;
    }
    _emptied = null;
    setState(() => _use(config));
    _yaml.text = config.text;
    widget.onChanged(config.text);
    _tabs.index = 1;
    // On the other tab it can't have the focus yet.
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      _yamlFocus.requestFocus();
      _yaml.selection = selection;
      // All of it, or its start if there isn't room.
      _yamlText
        ..bringIntoView(selection.extent)
        ..bringIntoView(selection.base);
    });
  }

  EditableTextState get _yamlText =>
      _yamlFocus.context!.findAncestorStateOfType<EditableTextState>()!;

  /// Tab indents. Shift + Tab still leaves the box.
  KeyEventResult _onYamlKey(FocusNode _, KeyEvent event) {
    if (event is KeyUpEvent ||
        event.logicalKey != LogicalKeyboardKey.tab ||
        HardwareKeyboard.instance.isShiftPressed) {
      return KeyEventResult.ignored;
    }
    // While a word is composed, the key is for the input method.
    if (_yaml.value.composing.isValid) {
      return KeyEventResult.skipRemainingHandlers;
    }
    // As if it was typed.
    _yamlText.userUpdateTextEditingValue(
      _indented(_yaml.value),
      SelectionChangedCause.keyboard,
    );
    return KeyEventResult.handled;
  }

  /// Asks about the packages of the text, and gives what is known. Null
  /// without an image.
  PackageMarks? _packageMarks() {
    final target = widget.target;
    if (target == null) return null;
    final names = _readable?.packageNames ?? const [];
    final Map<String, PackageCheck> checks;
    if (target.arch.isEmpty) {
      // The host hasn't told it yet.
      checks = {
        for (final name in askable(names))
          name: PackageCheck(name: name, state: PackageState.unknown),
      };
    } else {
      final provider = packageCheckProvider(target);
      ref.listen(provider, (_, _) => _keepTypedFieldInPlace());
      checks = ref.watch(provider);
      ref.read(provider.notifier).want(names);
    }
    return (
      system: '${target.os} ${target.version ?? target.release}',
      checks: checks,
    );
  }

  /// A mark that comes in above the field that has the focus would push it away
  /// from under the cursor: the page is scrolled by as much. Not while it is
  /// being scrolled, which this would stop.
  void _keepTypedFieldInPlace() {
    final focused = FocusManager.instance.primaryFocus?.context;
    final position = Scrollable.maybeOf(context)?.position;
    if (_isKeeping || focused == null || position == null) return;
    if (!_panes.any((pane) => pane.hasFocus)) return;
    // Where it is in the page, however far that is scrolled.
    double top() =>
        (focused.findRenderObject()! as RenderBox)
            .localToGlobal(Offset.zero)
            .dy +
        position.pixels;
    final before = top();
    _isKeeping = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _isKeeping = false;
      if (!mounted || !focused.mounted) return;
      final moved = top() - before;
      if (moved != 0 && !position.isScrollingNotifier.value) {
        position.jumpTo(position.pixels + moved);
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final marks = _packageMarks();
    final fields = _pane(0, _fieldsKey, _fields(marks));
    final yaml = _pane(
      1,
      _yamlKey,
      Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          ?_unknownKeys(theme),
          ?_skippedKeys(theme),
          _yamlBox(),
          ?_yamlPackages(marks),
        ],
      ),
    );
    Widget tab(int index, Widget child) => Visibility(
      visible: _tabs.index == index,
      maintainState: true,
      child: child,
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _message(theme),
        const SizedBox(height: 16),
        LayoutBuilder(
          builder: (context, constraints) =>
              constraints.maxWidth >= _twoColumnsWidth
              ? Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: 24,
                  children: [
                    Expanded(child: fields),
                    Expanded(child: yaml),
                  ],
                )
              : Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    TabBar(
                      controller: _tabs,
                      tabs: const [
                        Tab(key: ValueKey('ci-tab-fields'), text: 'Fields'),
                        Tab(key: ValueKey('ci-tab-yaml'), text: 'YAML'),
                      ],
                    ),
                    const SizedBox(height: 16),
                    tab(0, fields),
                    tab(1, yaml),
                  ],
                ),
        ),
      ],
    );
  }

  /// The side that has the focus is the open tab when there is room for only
  /// one, as after turning a phone.
  Widget _pane(int index, Key key, Widget child) => Focus(
    key: key,
    focusNode: _panes[index],
    onFocusChange: (hasFocus) {
      if (hasFocus) _tabs.index = index;
    },
    child: child,
  );

  /// Always there, so that a problem doesn't push the rest down.
  Widget _message(ThemeData theme) {
    final important = _refused ?? widget.error;
    final problem = important ?? _config.problem?.message;
    return Semantics(
      // Not for each half-typed line.
      liveRegion: important != null,
      child: Text(
        problem ?? 'The fields and the YAML are the same text.',
        style: TextStyle(
          color: problem == null
              ? theme.colorScheme.onSurfaceVariant
              : theme.colorScheme.error,
        ),
      ),
    );
  }

  Widget _fields(PackageMarks? marks) => switch (_readable) {
    null => const SizedBox(),
    final config => ConfigFields(
      config: config,
      locked: _config.problem != null,
      os: widget.target?.os,
      marks: marks,
      onWrite: _write,
      onInsert: _insert,
    ),
  };

  /// The packages that the fields can't show are marked here.
  Widget? _yamlPackages(PackageMarks? marks) {
    final config = _readable;
    if (marks == null || config == null || config.isTextList(['packages'])) {
      return null;
    }
    final names = config.packageNames.toSet();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final name in names)
          if (packageMark(marks, name) case final mark?)
            MergeSemantics(
              child: Padding(
                padding: const EdgeInsets.only(top: 8),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [Text(name), mark],
                ),
              ),
            ),
        CantCheck(marks, names),
      ],
    );
  }

  /// Cloud-init skips them. Not for a key that is half-typed.
  Widget? _unknownKeys(ThemeData theme) {
    final unknown = {...?_readable?.keys}.difference(knownKeys);
    if (unknown.isEmpty) return null;
    final names = unknown.map((key) => '`$key`').join(', ');
    return Padding(
      padding: const EdgeInsets.only(bottom: 16),
      child: Semantics(
        liveRegion: true,
        child: Text(
          unknown.length == 1
              ? "$names isn't a cloud-init setting."
              : "$names aren't cloud-init settings.",
          style: TextStyle(color: theme.colorScheme.error),
        ),
      ),
    );
  }

  /// Those without a field. A field says it itself.
  Widget? _skippedKeys(ThemeData theme) {
    final keys = {...?_readable?.keys};
    final lines = [
      for (final setting in settings)
        if (setting.kind == SettingKind.example && keys.contains(setting.key))
          if (setting.limit(widget.target?.os) case final limit?)
            '`${setting.key}`: $limit',
    ];
    if (lines.isEmpty) return null;
    return Padding(
      key: const ValueKey('ci-skipped'),
      padding: const EdgeInsets.only(bottom: 16),
      child: Semantics(
        liveRegion: true,
        child: Text(lines.join('\n'), style: theme.textTheme.bodySmall),
      ),
    );
  }

  Widget _yamlBox() => Focus(
    canRequestFocus: false,
    skipTraversal: true,
    onKeyEvent: _onYamlKey,
    child: TextField(
      key: const ValueKey('ci-yaml'),
      controller: _yaml,
      focusNode: _yamlFocus,
      decoration: const InputDecoration(
        labelText: 'YAML',
        alignLabelWithHint: true,
      ),
      style: codeStyle,
      minLines: 12,
      maxLines: null,
      keyboardType: TextInputType.multiline,
      autocorrect: false,
      // Often has secrets: keep them out of the keyboard's dictionary. Without
      // suggestions, though, some keyboards write only Latin letters.
      enableIMEPersonalizedLearning: false,
      onChanged: _typeYaml,
    ),
  );
}

/// [value] with two spaces at the cursor, or with the selected lines moved to
/// the right by two.
TextEditingValue _indented(TextEditingValue value) {
  final TextEditingValue(:text, :selection) = value;
  if (selection.isCollapsed) return value.replaced(selection, '  ');
  final starts = <int>[];
  var at = selection.start == 0
      ? 0
      : text.lastIndexOf('\n', selection.start - 1) + 1;
  while (at < selection.end) {
    final end = text.indexOf('\n', at);
    // Blank lines stay blank.
    if (!text.startsWith(RegExp(r'\r?\n'), at)) starts.add(at);
    if (end < 0) break;
    at = end + 1;
  }
  int moved(int offset) =>
      offset + 2 * starts.where((start) => start < offset).length;
  return TextEditingValue(
    text: starts.reversed.fold(
      text,
      (text, start) => text.replaceRange(start, start, '  '),
    ),
    selection: selection.copyWith(
      baseOffset: moved(selection.baseOffset),
      extentOffset: moved(selection.extentOffset),
    ),
  );
}
