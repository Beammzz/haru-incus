import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/reauth.dart';
import '../../../core/tokens.dart';
import '../../create/widgets/rows.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../data/areas.dart';
import '../providers/keys_provider.dart';
import 'permission_rows.dart';

/// Asks for name, hosts, end date and permissions, then creates the key.
/// Pops with [CreatedKey] on success, or `null` if cancelled.
class NewKeyDialog extends ConsumerStatefulWidget {
  const NewKeyDialog({super.key});

  @override
  ConsumerState<NewKeyDialog> createState() => _NewKeyDialogState();
}

class _NewKeyDialogState extends ConsumerState<NewKeyDialog> {
  final _name = TextEditingController();
  bool _allHosts = false;
  final _hostIds = <String>{};
  int _expiresInDays = 30;
  Permissions _permissions = const Permissions();
  bool _hostShell = false;
  bool _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    _name.addListener(() => setState(() {}));
  }

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  bool get _hasValidName {
    final trimmed = _name.text.trim();
    return trimmed.isNotEmpty && trimmed.length <= 60;
  }

  bool get _hasHost => _allHosts || _hostIds.isNotEmpty;

  bool get _canSubmit => !_busy && _hasValidName && _hasHost;

  Future<void> _create() async {
    if (!_canSubmit) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    final body = CreateKey(
      name: _name.text.trim(),
      allHosts: _allHosts,
      hostIds: _allHosts ? const [] : _hostIds.toList(),
      permissions: _permissions,
      hostShell: _hostShell,
      expiresInDays: _expiresInDays,
    );
    CreatedKey? created;
    try {
      final ran = await withFreshCode(context, ref, () async {
        created = await ref.read(keysProvider.notifier).create(body);
      }, reason: 'Creating an API key requires a fresh code.');
      if (!mounted) return;
      if (ran && created != null) {
        Navigator.of(context).pop(created);
        return;
      }
    } on Object catch (error) {
      if (!mounted) return;
      setState(() {
        _error = switch (errorCode(error)) {
          'key_exists' => 'A key with that name already exists.',
          'too_many_keys' => 'You already have the maximum of 20 API keys.',
          _ => errorMessage(error),
        };
      });
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  void _onPermissionChanged(KeyArea area, Level level) {
    setState(() {
      if (area.id == AreaId.hostShell) {
        _hostShell = level == Level.write;
      } else {
        _permissions = area.apply(_permissions, level);
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final hosts = ref.watch(hostsProvider);

    return PopScope(
      canPop: !_busy,
      child: AlertDialog(
        title: const Text('New API key'),
        scrollable: true,
        content: SizedBox(
          width: Widths.dialogWide,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              TextField(
                key: const ValueKey('new-key-name'),
                controller: _name,
                autofocus: true,
                enabled: !_busy,
                decoration: InputDecoration(
                  labelText: 'Name',
                  helperText: _name.text.trim().length > 60
                      ? null
                      : '1 to 60 characters',
                  errorText: _name.text.trim().length > 60
                      ? 'At most 60 characters.'
                      : null,
                ),
              ),
              const SizedBox(height: Space.lg),
              Text('Hosts', style: theme.textTheme.titleSmall),
              CheckboxListTile(
                key: const ValueKey('host-all'),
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
                        key: ValueKey('host-${h.id}'),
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
              const SizedBox(height: Space.lg),
              Text('Expires in', style: theme.textTheme.titleSmall),
              const SizedBox(height: Space.sm),
              Align(
                alignment: Alignment.centerLeft,
                child: SegmentedButton<int>(
                  key: const ValueKey('key-days'),
                  showSelectedIcon: false,
                  segments: const [
                    ButtonSegment(value: 7, label: Text('7 days')),
                    ButtonSegment(value: 30, label: Text('30 days')),
                    ButtonSegment(value: 90, label: Text('90 days')),
                  ],
                  selected: {_expiresInDays},
                  onSelectionChanged: _busy
                      ? null
                      : (v) => setState(() => _expiresInDays = v.single),
                ),
              ),
              const SizedBox(height: Space.lg),
              Text('Permissions', style: theme.textTheme.titleSmall),
              const SizedBox(height: Space.xs),
              PermissionRows(
                permissions: _permissions,
                hostShell: _hostShell,
                enabled: !_busy,
                onChanged: _onPermissionChanged,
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
            onPressed: _busy ? null : () => Navigator.of(context).pop(),
            child: const Text('Cancel'),
          ),
          FilledButton(
            key: const ValueKey('create-key-submit'),
            onPressed: _canSubmit ? _create : null,
            child: const Text('Create'),
          ),
        ],
      ),
    );
  }
}
