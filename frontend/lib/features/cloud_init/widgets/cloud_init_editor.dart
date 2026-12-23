import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../data/cloud_config.dart';
import 'config_fields.dart';
import 'rewrite_text.dart';

/// The image that a text is for.
typedef CloudTarget = ({String os, String release, String arch});

/// From this width on, the fields and the YAML are side by side.
const _twoColumnsWidth = 720.0;

/// An edit that left nothing in [field]. [before] is what was there, and [text]
/// what it became.
typedef _Emptied = ({Object field, CloudConfig before, String text});

/// A cloud-init text as fields and as YAML. Both show the same text and follow
/// each other while one of them is typed in. [onChanged] gets every change.
class CloudInitEditor extends StatefulWidget {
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
  State<CloudInitEditor> createState() => _CloudInitEditorState();
}

class _CloudInitEditorState extends State<CloudInitEditor>
    with SingleTickerProviderStateMixin {
  late final _yaml = TextEditingController(text: widget.text);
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

  /// Why the last change of a field wasn't made.
  String? _refused;

  /// Typing in the field again starts from the text before it. Else its key
  /// would go to the end, without its comments.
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
    setState(() => _use(CloudConfig.parse(text)));
    widget.onChanged(text);
  }

  bool _write(
    List<String> path,
    Object? value, {
    required Object field,
    required bool empties,
  }) {
    var from = _config;
    if (_emptied case (field: final last, :final before, :final text)
        when !empties && last == field && text == _config.text) {
      from = before;
    }
    final CloudConfig config;
    try {
      config = from.write(path, value);
    } on CloudEditRefused catch (refused) {
      setState(() => _refused = refused.message);
      return false;
    }
    final before = _config;
    setState(() => _use(config));
    if (config.text != before.text) {
      _emptied = empties
          ? (field: field, before: before, text: config.text)
          : null;
      _yaml.rewrite(config.text);
      widget.onChanged(config.text);
    }
    return true;
  }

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
    _yamlFocus.context!
        .findAncestorStateOfType<EditableTextState>()!
        .userUpdateTextEditingValue(
          _indented(_yaml.value),
          SelectionChangedCause.keyboard,
        );
    return KeyEventResult.handled;
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final fields = _pane(0, _fieldsKey, _fields());
    final yaml = _pane(1, _yamlKey, _yamlBox(theme));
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

  Widget _fields() => switch (_readable) {
    null => const SizedBox(),
    final config => ConfigFields(
      config: config,
      locked: _config.problem != null,
      onWrite: _write,
    ),
  };

  Widget _yamlBox(ThemeData theme) => Focus(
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
      style: const TextStyle(
        fontFamily: 'JetBrainsMono',
        fontSize: 13,
        // No ligatures: `::` stays two letters.
        fontFeatures: [FontFeature.disable('calt')],
      ),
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
    if (end != at) starts.add(at);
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
