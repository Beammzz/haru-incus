import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../data/cloud_config.dart';
import 'config_fields.dart';
import 'rewrite_text.dart';

/// The image that a text is for.
typedef CloudTarget = ({String os, String release, String arch});

/// From this width on, the fields and the YAML are side by side.
const _twoColumnsWidth = 720.0;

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

  bool _write(List<String> path, Object? value) {
    final CloudConfig config;
    try {
      config = _config.write(path, value);
    } on CloudEditRefused catch (refused) {
      setState(() => _refused = refused.message);
      return false;
    }
    final isChanged = config.text != _config.text;
    setState(() => _use(config));
    if (isChanged) {
      _yaml.rewrite(config.text);
      widget.onChanged(config.text);
    }
    return true;
  }

  /// Tab puts in two spaces. Shift + Tab still leaves the box.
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
    Actions.invoke(
      _yamlFocus.context!,
      ReplaceTextIntent(
        _yaml.value,
        '  ',
        _yaml.selection,
        SelectionChangedCause.keyboard,
      ),
    );
    return KeyEventResult.handled;
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final fields = _pane(0, _fieldsKey, _fields(theme));
    final yaml = _pane(1, _yamlKey, _yamlBox(theme));
    Widget tab(int index, Widget child) => Visibility(
      visible: _tabs.index == index,
      maintainState: true,
      child: child,
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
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
        if (widget.error case final error?) ...[
          const SizedBox(height: 8),
          Semantics(
            liveRegion: true,
            child: Text(
              error,
              style: TextStyle(color: theme.colorScheme.error),
            ),
          ),
        ],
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

  Widget _fields(ThemeData theme) {
    final problem = _config.problem?.message ?? _refused;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Semantics(
          // Not for each half-typed line.
          liveRegion: _refused != null,
          child: Text(
            // Always there, so that a problem doesn't push the fields down.
            problem ?? 'The fields and the YAML are the same text.',
            style: TextStyle(
              color: problem == null
                  ? theme.colorScheme.onSurfaceVariant
                  : theme.colorScheme.error,
            ),
          ),
        ),
        const SizedBox(height: 16),
        if (_readable case final config?)
          ConfigFields(
            config: config,
            locked: _config.problem != null,
            onWrite: _write,
          ),
      ],
    );
  }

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
