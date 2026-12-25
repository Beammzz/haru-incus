import 'package:material_ui/material_ui.dart';

import '../../../../core/api.dart';
import '../../../../core/tokens.dart';

/// What a tab shows while it has no data: why, or a spinner.
class DetailPlaceholder extends StatelessWidget {
  const DetailPlaceholder({
    super.key,
    required this.what,
    required this.online,
    required this.error,
    required this.onRetry,
  });

  /// "Details", "Snapshots", …
  final String what;

  /// Whether the host is.
  final bool online;
  final Object? error;
  final VoidCallback onRetry;

  @override
  Widget build(BuildContext context) {
    final error = this.error;
    return Center(
      child: !online
          ? Text('$what need the host online.')
          : error == null
          ? const CircularProgressIndicator()
          : Column(
              mainAxisSize: MainAxisSize.min,
              spacing: Space.sm,
              children: [
                Text(errorMessage(error), textAlign: TextAlign.center),
                OutlinedButton(
                  onPressed: onRetry,
                  child: const Text('Try again'),
                ),
              ],
            ),
    );
  }
}
