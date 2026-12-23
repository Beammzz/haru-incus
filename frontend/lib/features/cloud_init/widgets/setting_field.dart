import 'package:material_ui/material_ui.dart';

import '../../../core/form_fields.dart';
import '../data/settings.dart';
import 'rewrite_text.dart';

const otherForm = 'Set in another way in the YAML.';

/// Of YAML and files.
const codeStyle = TextStyle(
  fontFamily: 'JetBrainsMono',
  fontSize: 13,
  // No ligatures: `::` stays two letters.
  fontFeatures: [FontFeature.disable('calt')],
);

/// Gives the focus up if it is inside [within]. Left to itself, it goes back to
/// where it was before when [within] is removed, maybe far up in the page.
void leaveFocus(BuildContext? within) {
  final focus = FocusManager.instance.primaryFocus;
  focus?.context?.visitAncestorElements((element) {
    if (element == within) focus.unfocus();
    return element != within;
  });
}

/// An x. A click on it leaves the focus in the text field.
class RemoveButton extends StatelessWidget {
  const RemoveButton({
    super.key,
    required this.name,
    required this.what,
    required this.onPressed,
  });

  /// The key of the button.
  final String name;
  final String what;
  final VoidCallback? onPressed;

  @override
  Widget build(BuildContext context) => TextFieldTapRegion(
    child: IconButton(
      key: ValueKey(name),
      tooltip: 'Remove $what',
      icon: const Icon(Icons.close),
      onPressed: onPressed,
    ),
  );
}

/// A setting that is on or off.
class OnOffField extends StatelessWidget {
  const OnOffField({
    super.key,
    required this.name,
    required this.label,
    required this.help,
    required this.value,
    required this.locked,
    required this.onChanged,
  });

  /// The key of the switch.
  final String name;
  final String label;
  final String? help;

  /// As the text has it.
  final Object? value;
  final bool locked;
  final ValueChanged<bool> onChanged;

  @override
  Widget build(BuildContext context) {
    final isKnown = value is bool?;
    return SwitchListTile(
      key: ValueKey(name),
      contentPadding: EdgeInsets.zero,
      title: Text(label),
      subtitle: Text(isKnown ? help ?? '' : otherForm),
      value: value == true,
      onChanged: isKnown && !locked ? onChanged : null,
    );
  }
}

/// A setting that is one of a few values.
class ChoiceField extends StatefulWidget {
  const ChoiceField({
    super.key,
    required this.name,
    required this.label,
    required this.help,
    required this.choices,
    required this.value,
    required this.locked,
    required this.onChanged,
  });

  /// The key of the dropdown.
  final String name;
  final String label;
  final String? help;
  final List<String> choices;

  /// As the text has it.
  final Object? value;
  final bool locked;

  /// Returns false if it was refused.
  final bool Function(Object value) onChanged;

  @override
  State<ChoiceField> createState() => _ChoiceFieldState();
}

class _ChoiceFieldState extends State<ChoiceField> {
  /// The dropdown keeps what was picked. A new one shows again what the text
  /// has.
  Key _shown = UniqueKey();

  @override
  Widget build(BuildContext context) {
    final ChoiceField(:choices, :value) = widget;
    final picked = choices
        .where((choice) => Setting.valueOf(choice) == value)
        .firstOrNull;
    final isKnown = value == null || picked != null;
    return KeyedSubtree(
      key: _shown,
      child: DropdownButtonFormField<String>(
        key: ValueKey(widget.name),
        initialValue: picked,
        isExpanded: true,
        decoration: _decoration(
          context,
          widget.label,
          isKnown ? widget.help : otherForm,
        ),
        items: [
          for (final choice in choices)
            DropdownMenuItem(value: choice, child: Text(choice)),
        ],
        onChanged: isKnown && !widget.locked
            ? (choice) {
                if (widget.onChanged(Setting.valueOf(choice!))) return;
                setState(() => _shown = UniqueKey());
              }
            : null,
      ),
    );
  }
}

/// A file of `write_files`.
class FileFields extends StatelessWidget {
  const FileFields({
    super.key,
    required this.name,
    required this.number,
    required this.file,
    required this.locked,
    required this.takesFocus,
    required this.onChanged,
  });

  /// Starts the keys of its text fields.
  final String name;

  /// Which one of the files it is.
  final int number;

  /// As the text has it: a map, or null for none yet.
  final Object? file;
  final bool locked;
  final bool takesFocus;

  /// Gets the key in the file and what was typed for it.
  final void Function(String key, String text) onChanged;

  @override
  Widget build(BuildContext context) {
    final file = this.file ?? const <Object?, Object?>{};
    if (file is! Map<Object?, Object?>) return const Text(otherForm);
    final isPlain = const [null, 'text/plain'].contains(file['encoding']);
    final hasNoPath = file.isNotEmpty && (file['path'] ?? '') == '';

    Widget field(
      String key,
      String label, {
      String? helper,
      bool isKnown = true,
      bool isContent = false,
    }) {
      final value = file[key];
      final canEdit = isKnown && value is String?;
      return FollowingField(
        name: '$name.$key',
        label: label,
        spoken: '$label, file $number',
        value: value is String ? value : '',
        helper: canEdit ? helper : otherForm,
        enabled: canEdit && !locked,
        minLines: isContent ? 3 : 1,
        maxLines: isContent ? null : 1,
        takesEnter: isContent,
        isExact: isContent,
        style: isContent ? codeStyle : null,
        takesFocus: takesFocus && key == 'path',
        onChanged: (text) => onChanged(key, text),
      );
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 8,
      children: [
        field(
          'path',
          'Path',
          helper: hasNoPath ? 'Cloud-init needs a path.' : null,
        ),
        field('content', 'Content', isKnown: isPlain, isContent: true),
        field('permissions', 'Permissions', helper: 'Empty: 0644'),
      ],
    );
  }
}

InputDecoration _decoration(
  BuildContext context,
  String label,
  String? helper, {
  String? spoken,
}) => InputDecoration(
  label: Text(label, semanticsLabel: spoken, overflow: TextOverflow.ellipsis),
  helperText: helper,
  helperMaxLines: 4,
  // It can say why the field is off, so it isn't greyed out with it.
  helperStyle: TextStyle(color: Theme.of(context).colorScheme.onSurfaceVariant),
);

/// A text field that shows [value]. It leaves alone what is typed in it while
/// that is the same but for the spaces around it.
class FollowingField extends StatefulWidget {
  const FollowingField({
    super.key,
    required this.name,
    required this.label,
    required this.value,
    required this.enabled,
    required this.onChanged,
    this.spoken,
    this.helper,
    this.minLines = 1,
    this.maxLines = 1,
    this.takesEnter = false,
    this.isExact = false,
    this.style,
    this.takesFocus = false,
  });

  /// The key of the text field. It may change: a row moves up when one above it
  /// is removed.
  final String name;
  final String label;
  final String value;
  final bool enabled;
  final ValueChanged<String> onChanged;

  /// What a screen reader says for [label], if it isn't clear alone.
  final String? spoken;
  final String? helper;
  final int minLines;
  final int? maxLines;

  /// Whether Enter starts a new line.
  final bool takesEnter;

  /// Whether spaces around the text count.
  final bool isExact;
  final TextStyle? style;

  /// Whether it has the focus from the start.
  final bool takesFocus;

  @override
  State<FollowingField> createState() => _FollowingFieldState();
}

class _FollowingFieldState extends State<FollowingField> {
  late final _controller = TextEditingController(text: widget.value);
  final _focus = FocusNode();

  /// With it, the text field stays the same one when its name changes.
  final _fieldKey = GlobalKey();

  @override
  void initState() {
    super.initState();
    if (widget.takesFocus) _focus.requestFocus();
  }

  @override
  void didUpdateWidget(FollowingField old) {
    super.didUpdateWidget(old);
    final (typed, value) = (_controller.text, widget.value);
    // With several lines, each space and line break counts.
    final isExact =
        widget.isExact || typed.contains('\n') || value.contains('\n');
    if (isExact ? typed != value : typed.trim() != value.trim()) {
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
      decoration: _decoration(
        context,
        widget.label,
        widget.helper,
        spoken: widget.spoken,
      ).copyWith(alignLabelWithHint: widget.minLines > 1),
      style: widget.style,
      minLines: widget.minLines,
      maxLines: widget.maxLines,
      inputFormatters: [
        if (widget.maxLines != 1 && !widget.takesEnter) const NoEnter(),
      ],
      autocorrect: false,
      enableSuggestions: false,
      // It can be a password.
      enableIMEPersonalizedLearning: false,
      onChanged: widget.onChanged,
    ),
  );
}
