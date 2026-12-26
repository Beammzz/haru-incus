import 'package:material_ui/material_ui.dart';

import 'tokens.dart';

/// Asks to type [name] before something that can't be undone. Pops `true` when
/// it matches.
class ConfirmNameDialog extends StatefulWidget {
  const ConfirmNameDialog({
    super.key,
    required this.name,
    required this.action,
    required this.text,
  });

  final String name;

  /// The verb: it is in the title, before the name, and on the button.
  final String action;

  /// The paragraphs of what will happen.
  final List<String> text;

  @override
  State<ConfirmNameDialog> createState() => _ConfirmNameDialogState();
}

class _ConfirmNameDialogState extends State<ConfirmNameDialog> {
  final _typed = TextEditingController();

  @override
  void dispose() {
    _typed.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final matches = _typed.text.trim() == widget.name;
    void confirm() => Navigator.pop(context, true);
    return AlertDialog(
      title: Text('${widget.action} ${widget.name}?'),
      // A long name and the keyboard else push the field off a phone.
      scrollable: true,
      content: SizedBox(
        width: Widths.dialog,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            for (final (i, text) in widget.text.indexed) ...[
              if (i > 0) const SizedBox(height: Space.sm),
              Text(text),
            ],
            const SizedBox(height: Space.lg),
            TextField(
              controller: _typed,
              autofocus: true,
              autocorrect: false,
              enableSuggestions: false,
              decoration: InputDecoration(
                labelText: 'Type ${widget.name} to confirm',
              ),
              onChanged: (_) => setState(() {}),
              onSubmitted: (_) => matches ? confirm() : null,
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context, false),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const ValueKey('confirm'),
          style: FilledButton.styleFrom(
            backgroundColor: Theme.of(context).colorScheme.error,
            foregroundColor: Theme.of(context).colorScheme.onError,
          ),
          onPressed: matches ? confirm : null,
          child: Text(widget.action),
        ),
      ],
    );
  }
}
