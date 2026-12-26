import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/reauth.dart';
import '../../../core/tokens.dart';
import '../../create/widgets/rows.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../providers/keys_provider.dart';

/// Dialog to change which hosts an existing API key may reach.
class KeyHostsDialog extends ConsumerStatefulWidget {
  const KeyHostsDialog({super.key, required this.apiKey});

  final ApiKey apiKey;

  @override
  ConsumerState<KeyHostsDialog> createState() => _KeyHostsDialogState();
}

class _KeyHostsDialogState extends ConsumerState<KeyHostsDialog> {
  late bool _allHosts;
  late Set<String> _hostIds;
  bool _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    _allHosts = widget.apiKey.allHosts;
    _hostIds = widget.apiKey.hostIds.toSet();
  }

  Future<void> _save() async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    final body = UpdateKey(
      allHosts: _allHosts,
      hostIds: _allHosts ? const [] : _hostIds.toList(),
    );
    try {
      final ran = await withFreshCode(
        context,
        ref,
        () => ref.read(keysProvider.notifier).change(widget.apiKey.id, body),
        reason: 'Widening hosts on this key requires a fresh code.',
      );
      if (!mounted) return;
      if (ran) {
        Navigator.of(context).pop(true);
        return;
      }
    } on Object catch (error) {
      if (!mounted) return;
      setState(() => _error = errorMessage(error));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final hosts = ref.watch(hostsProvider);

    return PopScope(
      canPop: !_busy,
      child: AlertDialog(
        title: const Text('Hosts'),
        scrollable: true,
        content: SizedBox(
          width: Widths.dialogWide,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              CheckboxListTile(
                key: const ValueKey('edit-host-all'),
                contentPadding: EdgeInsets.zero,
                dense: true,
                value: _allHosts,
                title: const Text('All hosts'),
                subtitle: const Text('Includes hosts added later'),
                onChanged: _busy
                    ? null
                    : (v) => setState(() => _allHosts = v ?? false),
              ),
              if (!_allHosts)
                if (hosts.error case final error? when !hosts.isLoading)
                  LoadFailed(
                    "Couldn't load the hosts",
                    error,
                    retryKey: 'retry-hosts',
                    onRetry: () => ref.invalidate(hostsProvider),
                  )
                else if (hosts.value case final list?)
                  if (list.isEmpty)
                    Padding(
                      padding: const EdgeInsets.only(bottom: Space.sm),
                      child: Text(
                        'No hosts yet.',
                        style: theme.textTheme.bodySmall?.copyWith(
                          color: theme.colorScheme.onSurfaceVariant,
                        ),
                      ),
                    )
                  else
                    for (final h in list)
                      CheckboxListTile(
                        key: ValueKey('edit-host-${h.id}'),
                        contentPadding: EdgeInsets.zero,
                        dense: true,
                        value: _hostIds.contains(h.id),
                        title: Text(h.name),
                        onChanged: _busy
                            ? null
                            : (v) => setState(() {
                                if (v == true) {
                                  _hostIds.add(h.id);
                                } else {
                                  _hostIds.remove(h.id);
                                }
                              }),
                      )
                else
                  const Padding(
                    padding: EdgeInsets.symmetric(vertical: Space.sm),
                    child: Center(child: CircularProgressIndicator()),
                  ),
              if (_error case final error?) ...[
                const SizedBox(height: Space.md),
                Text(error, style: TextStyle(color: theme.colorScheme.error)),
              ],
            ],
          ),
        ),
        actions: [
          TextButton(
            onPressed: _busy ? null : () => Navigator.of(context).pop(false),
            child: const Text('Cancel'),
          ),
          FilledButton(
            key: const ValueKey('save-hosts'),
            onPressed: _busy ? null : _save,
            child: const Text('Save'),
          ),
        ],
      ),
    );
  }
}
