import 'package:material_ui/material_ui.dart';

import 'tokens.dart';

/// Asks before something that can lose data. True only for a clear yes.
Future<bool> confirm(
  BuildContext context, {
  required String title,
  required String text,
  required String action,
  String cancel = 'Cancel',
  // Gets the dialog's route, to close it from outside.
  ValueChanged<Route<Object?>>? onRoute,
}) async =>
    await showDialog<bool>(
      context: context,
      builder: (context) {
        onRoute?.call(ModalRoute.of(context)!);
        return AlertDialog(
          title: Text(title),
          // Else a long name in the title pushes the rest off a phone.
          scrollable: true,
          content: SizedBox(width: Widths.dialog, child: Text(text)),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(context, false),
              child: Text(cancel),
            ),
            FilledButton(
              key: const ValueKey('confirm'),
              onPressed: () => Navigator.pop(context, true),
              child: Text(action),
            ),
          ],
        );
      },
    ) ??
    false;
