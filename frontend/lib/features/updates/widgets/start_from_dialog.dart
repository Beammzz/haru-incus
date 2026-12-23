import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/api.dart';
import '../../../core/reauth.dart';

/// For a dialog that starts something on a host: it closes once that runs, and
/// otherwise stays and says why not.
mixin StartFromDialog<T extends ConsumerStatefulWidget> on ConsumerState<T> {
  /// Buttons are off meanwhile.
  bool starting = false;
  Object? startError;

  /// Runs [body], asking for a fresh code with [reason] if the hub wants one.
  Future<void> startAndClose(
    Future<void> Function() body, {
    required String reason,
  }) async {
    setState(() {
      starting = true;
      startError = null;
    });
    var started = false;
    Object? failure;
    try {
      started = await withFreshCode(context, ref, body, reason: reason);
    } on Object catch (error) {
      failure = error;
    }
    if (!mounted) return;
    if (started) return Navigator.pop(context);
    setState(() {
      starting = false;
      startError = failure;
    });
  }

  /// Keeps [dialog] open while starting: else nobody hears why it didn't start.
  Widget holdWhileStarting(Widget dialog) =>
      PopScope(canPop: !starting, child: dialog);
}

/// Why something couldn't be done, in a dialog.
class Problem extends StatelessWidget {
  const Problem(this.error, {super.key});

  final Object error;

  @override
  Widget build(BuildContext context) => Semantics(
    liveRegion: true,
    child: Text(
      errorMessage(error),
      style: TextStyle(color: Theme.of(context).colorScheme.error),
    ),
  );
}
