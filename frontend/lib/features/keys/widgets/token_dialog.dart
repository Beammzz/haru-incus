import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/tokens.dart';

/// Shows an API key's one-time [token] with Copy and Done.
/// Neither Back nor a tap outside closes it — only Done does.
Future<void> showToken(BuildContext context, String token) => showDialog<void>(
  context: context,
  barrierDismissible: false,
  builder: (_) => _TokenDialog(token),
);

class _TokenDialog extends StatelessWidget {
  const _TokenDialog(this.token);

  final String token;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return PopScope(
      // Else Android's Back loses the token, which only Done may close.
      canPop: false,
      child: AlertDialog(
        title: const Text('API key token'),
        content: SizedBox(
          width: Widths.dialogWide,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              const Text('Copy this token now. It is shown only once.'),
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
                    Expanded(child: SelectableText(token, style: codeStyle)),
                    IconButton(
                      tooltip: 'Copy',
                      icon: const Icon(Icons.copy),
                      onPressed: () async {
                        final messenger = ScaffoldMessenger.of(context);
                        await Clipboard.setData(ClipboardData(text: token));
                        messenger.showSnackBar(
                          const SnackBar(content: Text('Copied')),
                        );
                      },
                    ),
                  ],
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
      ),
    );
  }
}
