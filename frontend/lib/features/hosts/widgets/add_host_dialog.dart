import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/tokens.dart';
import '../providers/hosts_provider.dart';

final _validName = RegExp(r'^[A-Za-z0-9._-]{1,64}$');

/// Asks for a name, then shows the install command to run on the new host.
class AddHostDialog extends ConsumerStatefulWidget {
  const AddHostDialog({super.key});

  @override
  ConsumerState<AddHostDialog> createState() => _AddHostDialogState();
}

class _AddHostDialogState extends ConsumerState<AddHostDialog> {
  final _name = TextEditingController();
  bool _busy = false;
  String? _error;
  CreateResponse? _created;

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  Future<void> _create() async {
    final name = _name.text.trim();
    if (!_validName.hasMatch(name)) {
      setState(() => _error = 'Use 1 to 64 letters, digits, "-", "_" or ".".');
      return;
    }
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final created = await ref.read(hostsProvider.notifier).create(name);
      if (mounted) setState(() => _created = created);
    } on Object catch (error) {
      if (!mounted) return;
      setState(
        () => _error = errorCode(error) == 'conflict'
            ? 'A host with that name already exists.'
            : errorMessage(error),
      );
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final created = _created;
    return PopScope(
      // Else Android's Back loses the command, which only Done may close.
      canPop: created == null && !_busy,
      child: created == null
          ? _askName(context)
          : _showCommand(context, created),
    );
  }

  Widget _askName(BuildContext context) {
    return AlertDialog(
      title: const Text('Add host'),
      content: SizedBox(
        width: Widths.dialog,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            TextField(
              controller: _name,
              autofocus: true,
              decoration: InputDecoration(labelText: 'Name', errorText: _error),
              onSubmitted: (_) => _busy ? null : _create(),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: _busy ? null : () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        FilledButton(
          onPressed: _busy ? null : _create,
          child: const Text('Create'),
        ),
      ],
    );
  }

  Widget _showCommand(BuildContext context, CreateResponse created) {
    final theme = Theme.of(context);
    final command = created.installCommand;
    return AlertDialog(
      title: const Text('Install the agent'),
      content: SizedBox(
        width: Widths.dialogWide,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const Text('Run this on the new host:'),
            const SizedBox(height: Space.md),
            Container(
              decoration: BoxDecoration(
                color: theme.colorScheme.surfaceContainerHighest,
                borderRadius: BorderRadius.circular(Corner.md),
              ),
              padding: const EdgeInsets.fromLTRB(
                Space.md,
                Space.xs,
                Space.xs,
                Space.xs,
              ),
              child: Row(
                children: [
                  Expanded(child: SelectableText(command, style: codeStyle)),
                  IconButton(
                    tooltip: 'Copy',
                    icon: const Icon(Icons.copy),
                    onPressed: () async {
                      final messenger = ScaffoldMessenger.of(context);
                      await Clipboard.setData(ClipboardData(text: command));
                      messenger.showSnackBar(
                        const SnackBar(content: Text('Copied')),
                      );
                    },
                  ),
                ],
              ),
            ),
            const SizedBox(height: Space.md),
            Text(
              'The token in it works for one hour and is shown only once.',
              style: theme.textTheme.bodySmall?.copyWith(
                color: theme.colorScheme.onSurfaceVariant,
              ),
            ),
          ],
        ),
      ),
      actions: [
        FilledButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Done'),
        ),
      ],
    );
  }
}
