import 'package:material_ui/material_ui.dart';

import '../../../core/tokens.dart';
import '../data/file_paths.dart';

/// Asks for a file's or folder's name. Pops the name.
class NameDialog extends StatefulWidget {
  const NameDialog({
    super.key,
    required this.title,
    required this.action,
    this.name = '',
  });

  final String title;
  final String action;

  /// What is in the field at first.
  final String name;

  @override
  State<NameDialog> createState() => _NameDialogState();
}

class _NameDialogState extends State<NameDialog> {
  late final _name = TextEditingController(text: widget.name)
    ..selection = TextSelection(
      baseOffset: 0,
      // Without the extension, which mostly stays.
      extentOffset: switch (widget.name.lastIndexOf('.')) {
        > 0 && final dot => dot,
        _ => widget.name.length,
      },
    );
  String? _problem;

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  void _done() {
    final name = _name.text;
    final problem = nameProblem(name);
    if (problem != null) return setState(() => _problem = problem);
    Navigator.pop(context, name);
  }

  @override
  Widget build(BuildContext context) => AlertDialog(
    title: Text(widget.title),
    scrollable: true,
    content: SizedBox(
      width: Widths.dialog,
      child: TextField(
        key: const ValueKey('file-name'),
        controller: _name,
        autofocus: true,
        autocorrect: false,
        enableSuggestions: false,
        decoration: InputDecoration(labelText: 'Name', errorText: _problem),
        onSubmitted: (_) => _done(),
      ),
    ),
    actions: [
      TextButton(
        onPressed: () => Navigator.pop(context),
        child: const Text('Cancel'),
      ),
      FilledButton(
        key: const ValueKey('confirm'),
        onPressed: _done,
        child: Text(widget.action),
      ),
    ],
  );
}
