import 'package:material_ui/material_ui.dart';

/// Asks to type the instance's name. Pops `true` when it matches.
class DeleteInstanceDialog extends StatefulWidget {
  const DeleteInstanceDialog({
    super.key,
    required this.name,
    required this.running,
  });

  final String name;
  final bool running;

  @override
  State<DeleteInstanceDialog> createState() => _DeleteInstanceDialogState();
}

class _DeleteInstanceDialogState extends State<DeleteInstanceDialog> {
  final _typed = TextEditingController();

  @override
  void dispose() {
    _typed.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final matches = _typed.text.trim() == widget.name;
    void delete() => Navigator.pop(context, true);
    return AlertDialog(
      title: Text('Delete ${widget.name}?'),
      content: SizedBox(
        width: 400,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(
              'This deletes ${widget.name} and its snapshots. '
              "It can't be undone.",
            ),
            if (widget.running) ...[
              const SizedBox(height: 8),
              const Text("It's running and will be force-stopped first."),
            ],
            const SizedBox(height: 16),
            TextField(
              controller: _typed,
              autofocus: true,
              autocorrect: false,
              enableSuggestions: false,
              decoration: InputDecoration(
                labelText: 'Type ${widget.name} to confirm',
              ),
              onChanged: (_) => setState(() {}),
              onSubmitted: (_) => matches ? delete() : null,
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
          onPressed: matches ? delete : null,
          child: const Text('Delete'),
        ),
      ],
    );
  }
}
