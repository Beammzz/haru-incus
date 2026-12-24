import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../create/widgets/rows.dart';
import '../providers/key_activity_provider.dart';

/// Recent writes, shells and refusals of an API key, newest first.
class KeyActivity extends ConsumerWidget {
  const KeyActivity({super.key, required this.keyId});

  final int keyId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final activity = ref.watch(keyActivityProvider(keyId));
    final theme = Theme.of(context);

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            Expanded(
              child: Text('Activity', style: theme.textTheme.titleMedium),
            ),
            IconButton(
              tooltip: 'Refresh activity',
              icon: const Icon(Icons.refresh),
              onPressed: () => ref.invalidate(keyActivityProvider(keyId)),
            ),
          ],
        ),
        const SizedBox(height: 8),
        if (activity.error case final error? when !activity.isLoading)
          LoadFailed(
            "Couldn't load the activity",
            error,
            retryKey: 'retry-activity',
            onRetry: () => ref.invalidate(keyActivityProvider(keyId)),
          )
        else if (activity.value case final entries?)
          if (entries.isEmpty)
            Text(
              'No activity yet.',
              style: theme.textTheme.bodyMedium?.copyWith(
                color: theme.colorScheme.onSurfaceVariant,
              ),
            )
          else
            Card(
              margin: EdgeInsets.zero,
              clipBehavior: Clip.antiAlias,
              child: Column(
                children: [
                  for (var i = 0; i < entries.length; i++) ...[
                    if (i > 0) const Divider(height: 1),
                    _ActivityRow(entry: entries[i]),
                  ],
                ],
              ),
            )
        else
          const Padding(
            padding: EdgeInsets.symmetric(vertical: 16),
            child: Center(child: CircularProgressIndicator()),
          ),
      ],
    );
  }
}

class _ActivityRow extends StatelessWidget {
  const _ActivityRow({required this.entry});

  final ActivityEntry entry;

  bool get _refused =>
      entry.status == 401 || entry.status == 403 || entry.status == 404;

  String get _time {
    final t = DateTime.fromMillisecondsSinceEpoch(entry.lastAt * 1000);
    final hh = t.hour.toString().padLeft(2, '0');
    final mm = t.minute.toString().padLeft(2, '0');
    return '$hh:$mm';
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final muted = theme.textTheme.bodySmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
      fontFeatures: const [FontFeature.tabularFigures()],
    );
    final mono = theme.textTheme.bodySmall?.copyWith(fontFamily: 'monospace');

    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
      child: Row(
        children: [
          Text(_time, style: muted),
          const SizedBox(width: 8),
          Text(
            entry.method,
            style: mono?.copyWith(fontWeight: FontWeight.w600),
          ),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              entry.path,
              style: mono,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
            ),
          ),
          if (_refused) ...[
            const SizedBox(width: 8),
            Text(
              'refused',
              style: theme.textTheme.bodySmall?.copyWith(
                color: theme.colorScheme.error,
              ),
            ),
          ],
          if (entry.count > 1) ...[
            const SizedBox(width: 8),
            Text('\u00d7${entry.count}', style: muted),
          ],
        ],
      ),
    );
  }
}
