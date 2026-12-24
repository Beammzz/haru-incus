import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/format.dart';
import '../../../core/reauth.dart';
import '../../create/widgets/rows.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../../shell_layout/widgets/shell_layout.dart' show isWide;
import '../providers/keys_provider.dart';
import 'new_key_dialog.dart';
import 'token_dialog.dart';

/// `/settings/keys`: list of API keys and creating a new one.
class KeysPage extends ConsumerWidget {
  const KeysPage({super.key});

  Future<void> _newKey(BuildContext context) async {
    final created = await showDialog<CreatedKey>(
      context: context,
      builder: (_) => const NewKeyDialog(),
    );
    if (created != null && context.mounted) {
      await showToken(context, created.token);
    }
  }

  Future<void> _toggleEnabled(
    BuildContext context,
    WidgetRef ref,
    ApiKey key,
    bool enabled,
  ) async {
    final messenger = ScaffoldMessenger.of(context);
    try {
      await withFreshCode(
        context,
        ref,
        () => ref
            .read(keysProvider.notifier)
            .change(key.id, UpdateKey(enabled: enabled)),
        reason: 'Turning this key back on requires a fresh code.',
      );
    } on Object catch (error) {
      messenger.showSnackBar(SnackBar(content: Text(errorMessage(error))));
    }
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final keys = ref.watch(keysProvider);
    final hostsById = ref.watch(hostsByIdProvider);
    final side = isWide(context) ? 24.0 : 16.0;

    return PopScope(
      // Android's Back: one level up, not out of the app.
      canPop: false,
      onPopInvokedWithResult: (popped, _) {
        if (!popped) context.go('/settings');
      },
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          PageHeader(
            title: 'API keys',
            back: IconButton(
              key: const ValueKey('back'),
              tooltip: 'Settings',
              icon: const Icon(Icons.arrow_back),
              onPressed: () => context.go('/settings'),
            ),
            actions: [
              FilledButton.icon(
                key: const ValueKey('key-new'),
                onPressed: () => _newKey(context),
                icon: const Icon(Icons.add),
                label: const Text('New key'),
              ),
            ],
          ),
          Expanded(
            child: ListView(
              padding: EdgeInsets.fromLTRB(side, 0, side, 24),
              children: [
                Align(
                  alignment: Alignment.topLeft,
                  child: ConstrainedBox(
                    constraints: const BoxConstraints(maxWidth: 720),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        if (keys.error case final error? when !keys.isLoading)
                          LoadFailed(
                            "Couldn't load the API keys",
                            error,
                            retryKey: 'retry-keys',
                            onRetry: () => ref.invalidate(keysProvider),
                          )
                        else if (keys.value case final list?)
                          if (list.isEmpty)
                            const Text(
                              'No API keys yet. Create one with New key.',
                            )
                          else
                            Card(
                              clipBehavior: Clip.antiAlias,
                              child: Column(
                                children: [
                                  for (final item in list)
                                    _KeyTile(
                                      apiKey: item,
                                      hostsById: hostsById,
                                      onToggle: (value) => _toggleEnabled(
                                        context,
                                        ref,
                                        item,
                                        value,
                                      ),
                                      onTap: () => context.go(
                                        '/settings/keys/${item.id}',
                                      ),
                                    ),
                                ],
                              ),
                            )
                        else
                          const Center(child: CircularProgressIndicator()),
                      ],
                    ),
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

class _KeyTile extends StatelessWidget {
  const _KeyTile({
    required this.apiKey,
    required this.hostsById,
    required this.onToggle,
    required this.onTap,
  });

  final ApiKey apiKey;
  final Map<String, HostSummary> hostsById;
  final ValueChanged<bool> onToggle;
  final VoidCallback onTap;

  String _hostsLabel() {
    if (apiKey.allHosts) return 'All hosts';
    if (apiKey.hostIds.isEmpty) return 'No hosts';
    return apiKey.hostIds.map((id) => hostsById[id]?.name ?? id).join(', ');
  }

  String _lastUseLabel() {
    final used = apiKey.lastUsed;
    if (used == null) return 'Never used';
    final ip = apiKey.lastIp;
    return ip == null
        ? 'Last used ${ago(used)}'
        : 'Last used ${ago(used)} from $ip';
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final nowSec = DateTime.now().millisecondsSinceEpoch ~/ 1000;
    final expired = apiKey.expiresAt <= nowSec;

    return ListTile(
      title: Wrap(
        spacing: 8,
        runSpacing: 4,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          Text(apiKey.name),
          if (!apiKey.enabled)
            _Badge('Off', theme.colorScheme.surfaceContainerHighest),
          if (expired) _Badge('Expired', theme.colorScheme.errorContainer),
        ],
      ),
      subtitle: Text(
        '${_hostsLabel()} · Ends ${formatDay(apiKey.expiresAt)} · ${_lastUseLabel()}',
      ),
      trailing: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Switch(
            key: ValueKey('key-switch-${apiKey.id}'),
            value: apiKey.enabled,
            onChanged: onToggle,
          ),
          const Icon(Icons.chevron_right),
        ],
      ),
      onTap: onTap,
    );
  }
}

class _Badge extends StatelessWidget {
  const _Badge(this.label, this.color);

  final String label;
  final Color color;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
      decoration: BoxDecoration(
        color: color,
        borderRadius: BorderRadius.circular(4),
      ),
      child: Text(label, style: theme.textTheme.labelSmall),
    );
  }
}
