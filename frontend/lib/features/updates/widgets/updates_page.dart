import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../instances/widgets/detail/out_of_date.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../../shell_layout/widgets/shell_layout.dart';
import '../data/update_view.dart';
import '../providers/updates_provider.dart';
import 'host_update_card.dart';
import 'rollout_banner.dart';
import 'rollout_dialog.dart';

/// `/updates`: what can be updated on every host, one by one or all at once.
class UpdatesPage extends ConsumerStatefulWidget {
  const UpdatesPage({super.key});

  @override
  ConsumerState<UpdatesPage> createState() => _UpdatesPageState();
}

class _UpdatesPageState extends ConsumerState<UpdatesPage> {
  /// Until the hub has taken it; the cards show the rest.
  bool _checking = false;

  Future<void> _check() async {
    final messenger = ScaffoldMessenger.of(context);
    setState(() => _checking = true);
    try {
      await ref.read(updatesProvider.notifier).check();
    } on Object catch (error) {
      messenger.showSnackBar(
        SnackBar(content: Text('Check for updates: ${errorMessage(error)}')),
      );
    }
    if (mounted) setState(() => _checking = false);
  }

  @override
  Widget build(BuildContext context) {
    final updates = ref.watch(updatesProvider);
    final overview = updates.value;
    final check = _checking || overview == null ? null : _check;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        PageHeader(
          title: 'Updates',
          actions: [
            if (isWide(context))
              OutlinedButton.icon(
                key: const ValueKey('check-now'),
                onPressed: check,
                icon: const Icon(Icons.refresh),
                label: const Text('Check now'),
              )
            else
              IconButton(
                key: const ValueKey('check-now'),
                tooltip: 'Check now',
                onPressed: check,
                icon: const Icon(Icons.refresh),
              ),
            FilledButton(
              key: const ValueKey('update-all'),
              onPressed: overview != null && _canUpdateAll(overview)
                  ? () => showDialog<void>(
                      context: context,
                      builder: (_) => const RolloutDialog(),
                    )
                  : null,
              child: const Text('Update all'),
            ),
          ],
        ),
        if (overview != null && updates.hasError)
          OutOfDate(
            errorMessage(updates.error!),
            onRetry: ref.read(updatesProvider.notifier).refresh,
          ),
        Expanded(
          child: overview != null
              ? _Hosts(overview)
              : Center(
                  child: updates.hasError
                      ? _Failed(
                          updates.error!,
                          onRetry: ref.read(updatesProvider.notifier).refresh,
                        )
                      : const CircularProgressIndicator(),
                ),
        ),
      ],
    );
  }

  static bool _canUpdateAll(UpdatesOverview overview) =>
      overview.activeRollout == null &&
      overview.hosts.every((h) => h.activeRun == null) &&
      overview.hosts.any((h) => h.isInRollout(UpdateScope.all));
}

class _Hosts extends StatelessWidget {
  const _Hosts(this.overview);

  final UpdatesOverview overview;

  @override
  Widget build(BuildContext context) {
    if (overview.hosts.isEmpty) {
      return const Center(child: Text('No hosts yet. Add one under Hosts.'));
    }
    final side = pageEdge(context);
    // Not a lazy list: a card out of sight would forget its open log.
    return SingleChildScrollView(
      padding: EdgeInsets.fromLTRB(side, 0, side, Space.xl),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          RolloutBanner(overview),
          for (final host in overview.hosts)
            Padding(
              key: ValueKey(host.hostId),
              padding: const EdgeInsets.only(bottom: Space.md),
              child: HostUpdateCard(host),
            ),
        ],
      ),
    );
  }
}

class _Failed extends StatelessWidget {
  const _Failed(this.error, {required this.onRetry});

  final Object error;
  final VoidCallback onRetry;

  @override
  Widget build(BuildContext context) => Column(
    mainAxisSize: MainAxisSize.min,
    children: [
      Text(
        "Couldn't load updates: ${errorMessage(error)}",
        textAlign: TextAlign.center,
      ),
      const SizedBox(height: Space.sm),
      TextButton(onPressed: onRetry, child: const Text('Try again')),
    ],
  );
}
