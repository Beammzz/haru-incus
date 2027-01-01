import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/format.dart';
import '../../../core/tokens.dart';
import '../providers/updates_provider.dart';
import 'start_from_dialog.dart';

/// Asks before [host] is switched back to [generation], and starts it.
class RollbackDialog extends ConsumerStatefulWidget {
  const RollbackDialog({
    super.key,
    required this.host,
    required this.generation,
  });

  final HostUpdateSummary host;
  final HostGeneration generation;

  @override
  ConsumerState<RollbackDialog> createState() => _RollbackDialogState();
}

class _RollbackDialogState extends ConsumerState<RollbackDialog>
    with StartFromDialog {
  Future<void> _start() {
    final updates = ref.read(updatesProvider.notifier);
    return startAndClose(
      () => updates.rollback(widget.host.hostId, widget.generation.number),
      reason: 'A rollback switches ${widget.host.hostName} to an older system.',
    );
  }

  @override
  Widget build(BuildContext context) {
    final name = widget.host.hostName;
    final generation = widget.generation;
    return holdWhileStarting(
      AlertDialog(
        title: Text('Roll back $name?'),
        scrollable: true,
        content: SizedBox(
          width: Widths.dialog,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: Space.md,
            children: [
              Text(
                '$name switches to generation ${generation.number} '
                '(${formatDate(generation.createdAt)}) now.',
              ),
              // Its agent takes no updates or rollbacks from here. We can't
              // know which version a generation holds, so it always says so.
              Text(
                widget.host.isHubHost
                    ? 'This host runs the hub. If this generation is from '
                          'before HaruIncus 1.0, the other hosts can go offline '
                          'too, and going forward again needs SSH.'
                    : 'If this generation is from before HaruIncus 1.0, going '
                          'forward again needs SSH.',
              ),
              if (startError case final error?) Problem(error),
            ],
          ),
        ),
        actions: [
          TextButton(
            key: const ValueKey('cancel-rollback'),
            onPressed: starting ? null : () => Navigator.pop(context),
            child: const Text('Cancel'),
          ),
          FilledButton(
            key: const ValueKey('confirm-rollback'),
            onPressed: starting ? null : _start,
            child: const Text('Roll back'),
          ),
        ],
      ),
    );
  }
}
