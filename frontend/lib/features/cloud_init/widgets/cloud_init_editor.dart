import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/tokens.dart';
import '../data/cloud_config.dart';
import '../data/cloud_target.dart';
import '../data/settings.dart';
import '../providers/package_check_provider.dart';
import 'config_fields.dart';
import 'package_marks.dart';
import 'rewrite_text.dart';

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
  ScaffoldFeatureController<SnackBar, SnackBarClosedReason>? _refusedBar;

  /// True while the user is editing in the YAML box (clicked, typed, or
  /// inserted an example). False when focus arrived by Tab or after Esc, so
  /// Tab moves on to the next control instead of indenting.
  bool _yamlEditing = false;

  /// Own undo/redo stack for the YAML box: on the web Flutter leaves undo to
  /// the browser's hidden textarea, which misses field edits, Tab indents and
  /// inserted examples.
  final _undo = <TextEditingValue>[];
  final _redo = <TextEditingValue>[];
  late TextEditingValue _lastYaml;
  Timer? _undoTimer;

  /// The last change of the text, if it was one. Typing in the field again
  /// starts from the text before it. Else its key would go to the end, without
  /// its comments.
  _Emptied? _emptied;

  @override
  void initState() {
    super.initState();
    _lastYaml = _yaml.value;
    _tabs = TabController(length: 2, vsync: this)..addListener(_onTab);
    _yamlFocus.addListener(_onYamlFocus);
  }

  void _onYamlFocus() {
    if (_yamlFocus.hasFocus) {
      final byTab = HardwareKeyboard.instance.logicalKeysPressed.contains(
        LogicalKeyboardKey.tab,
      );
      _yamlEditing = !byTab;
    } else {
      _yamlEditing = false;
    }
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
    final before = _lastYaml;
    _readable = null;
    _emptied = null;
    _use(CloudConfig.parse(widget.text), dismissSnackBar: false);
    if (_refusedBar != null) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) _clearRefusedBar();
      });
    }
    _yaml.rewrite(widget.text);
    _recordUndo(before, coalesce: false);
  }

  @override
  void dispose() {
    _undoTimer?.cancel();
    _yamlFocus.removeListener(_onYamlFocus);
    _yaml.dispose();
    _yamlFocus.dispose();
    for (final pane in _panes) {
      pane.dispose();
    }
    _tabs.dispose();
    super.dispose();
  }

  void _recordUndo(TextEditingValue before, {required bool coalesce}) {
    final now = _yaml.value;
    _lastYaml = now;
    if (before.text == now.text) return;
    _redo.clear();
    if (coalesce && _undoTimer != null) {
      _undoTimer!.cancel();
      _undoTimer = Timer(
        const Duration(milliseconds: 500),
        () => _undoTimer = null,
      );
      return;
    }
    _undoTimer?.cancel();
    _undoTimer = coalesce
        ? Timer(const Duration(milliseconds: 500), () => _undoTimer = null)
        : null;
    _undo.add(before);
    if (_undo.length > 200) _undo.removeAt(0);
  }

  void _applySnapshot(TextEditingValue snapshot) {
    _undoTimer?.cancel();
    _undoTimer = null;
    _emptied = null;
    _yaml.value = snapshot;
    _lastYaml = snapshot;
    setState(() => _use(CloudConfig.parse(snapshot.text)));
    widget.onChanged(snapshot.text);
  }

  void _clearRefusedBar() {
    if (_refusedBar == null) return;
    _refusedBar = null;
    ScaffoldMessenger.maybeOf(context)?.removeCurrentSnackBar();
  }

  void _showRefused(String message) {
    setState(() => _refused = message);
    _clearRefusedBar();
    final bar = ScaffoldMessenger.maybeOf(context)
        ?.showSnackBar(SnackBar(content: Text(message)));
    _refusedBar = bar;
    bar?.closed.then((_) {
      if (_refusedBar == bar) _refusedBar = null;
    });
  }

  void _use(CloudConfig config, {bool dismissSnackBar = true}) {
    _config = config;
    if (config.problem == null) _readable = config;
    if (_refused != null) {
      _refused = null;
      if (dismissSnackBar) _clearRefusedBar();
    }
  }

  void _typeYaml(String text) {
    final before = _lastYaml;
    _yamlEditing = true;
    _emptied = null;
    _recordUndo(
      before,
      coalesce: (text.length - before.text.length).abs() <= 1,
    );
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
      _showRefused(refused.message);
      return false;
    }
    final before = _config;
    setState(() => _use(config));
    if (config.text != before.text) {
      final beforeYaml = _lastYaml;
      _emptied = empties ? (field: field, before: before) : null;
      _yaml.rewrite(config.text);
      _recordUndo(beforeYaml, coalesce: false);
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
      _showRefused(refused.message);
      return;
    }
    final beforeYaml = _lastYaml;
    _emptied = null;
    setState(() => _use(config));
    _yaml.text = config.text;
    _recordUndo(beforeYaml, coalesce: false);
    widget.onChanged(config.text);
    _tabs.index = 1;
    // On the other tab it can't have the focus yet.
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      _yamlFocus.requestFocus();
      _yamlEditing = true;
      _yaml.selection = selection;
      _lastYaml = _yaml.value;
      // All of it, or its start if there isn't room.
      _yamlText
        ..bringIntoView(selection.extent)
        ..bringIntoView(selection.base);
    });
  }

  EditableTextState get _yamlText =>
      _yamlFocus.context!.findAncestorStateOfType<EditableTextState>()!;

  /// Tab indents while editing; Esc lets the next Tab leave. Ctrl+Z / Ctrl+Y
  /// use our own history so field edits, Tab indents and examples undo cleanly.
  KeyEventResult _onYamlKey(FocusNode _, KeyEvent event) {
    if (event is KeyUpEvent) return KeyEventResult.ignored;
    final key = event.logicalKey;
    final keyboard = HardwareKeyboard.instance;
    final primary = keyboard.isControlPressed || keyboard.isMetaPressed;
    if (primary &&
        !keyboard.isAltPressed &&
        (key == LogicalKeyboardKey.keyZ || key == LogicalKeyboardKey.keyY)) {
      if (_yaml.value.composing.isValid) {
        return KeyEventResult.skipRemainingHandlers;
      }
      final isRedo = key == LogicalKeyboardKey.keyY || keyboard.isShiftPressed;
      if (isRedo) {
        if (_redo.isNotEmpty) {
          _undo.add(_yaml.value);
          _applySnapshot(_redo.removeLast());
        }
      } else {
        if (_undo.isNotEmpty) {
          _redo.add(_yaml.value);
          _applySnapshot(_undo.removeLast());
        }
      }
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.escape && _yamlEditing) {
      _yamlEditing = false;
      return KeyEventResult.handled;
    }
    if (key != LogicalKeyboardKey.tab ||
        keyboard.isShiftPressed ||
        !_yamlEditing) {
      return KeyEventResult.ignored;
    }
    // While a word is composed, the key is for the input method.
    if (_yaml.value.composing.isValid) {
      return KeyEventResult.skipRemainingHandlers;
    }
    // As if it was typed (which fires onChanged -> _typeYaml -> _recordUndo).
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
        const SizedBox(height: Space.lg),
        LayoutBuilder(
          builder: (context, constraints) =>
              constraints.maxWidth >= _twoColumnsWidth
              ? Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: Space.xl,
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
                    const SizedBox(height: Space.lg),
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
                padding: const EdgeInsets.only(top: Space.sm),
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
      padding: const EdgeInsets.only(bottom: Space.lg),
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
      padding: const EdgeInsets.only(bottom: Space.lg),
      child: Semantics(
        liveRegion: true,
        child: Text(lines.join('\n'), style: theme.textTheme.bodySmall),
      ),
    );
  }

  Widget _yamlBox() => Focus(
    key: const ValueKey('ci-yaml-focus'),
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
        helperText: 'Tab indents while editing; Esc then Tab leaves.',
      ),
      style: codeStyle,
      minLines: 12,
      maxLines: null,
      keyboardType: TextInputType.multiline,
      autocorrect: false,
      // Often has secrets: keep them out of the keyboard's dictionary. Without
      // suggestions, though, some keyboards write only Latin letters.
      enableIMEPersonalizedLearning: false,
      onTap: () => _yamlEditing = true,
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
