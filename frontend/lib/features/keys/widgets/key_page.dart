import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/confirm.dart';
import '../../../core/format.dart';
import '../../../core/reauth.dart';
import '../../create/widgets/rows.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../../shell_layout/widgets/shell_layout.dart' show isWide;
import '../data/areas.dart';
import '../providers/keys_provider.dart';
import 'key_activity.dart';
import 'key_hosts_dialog.dart';
import 'permission_rows.dart';
import 'token_dialog.dart';

/// `/settings/keys/:id`: view and change one API key while it is in use.
class KeyPage extends ConsumerStatefulWidget {
  const KeyPage({super.key, required this.id});

  final int id;

  @override
  ConsumerState<KeyPage> createState() => _KeyPageState();
}

class _KeyPageState extends ConsumerState<KeyPage> {
  final _pendingPermissions = <AreaId, Level>{};
  bool? _pendingEnabled;
  Timer? _hostShellTimer;
  int? _scheduledUntil;

  @override
  void dispose() {
    _hostShellTimer?.cancel();
    super.dispose();
  }

  void _syncHostShellTimer(int? until, DateTime now) {
    if (until == _scheduledUntil && _hostShellTimer?.isActive == true) return;
    _hostShellTimer?.cancel();
    _hostShellTimer = null;
    _scheduledUntil = null;
    if (until == null) return;
    final remainingMs = until * 1000 - now.millisecondsSinceEpoch;
    if (remainingMs <= 0) return;
    _scheduledUntil = until;
    _hostShellTimer = Timer(Duration(milliseconds: remainingMs + 10), () {
      if (mounted) setState(() {});
    });
  }

  Future<void> _toggleEnabled(ApiKey key, bool enabled) async {
    final messenger = ScaffoldMessenger.of(context);
    setState(() => _pendingEnabled = enabled);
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
    } finally {
      if (mounted && _pendingEnabled == enabled) {
        setState(() => _pendingEnabled = null);
      }
    }
  }

  Future<void> _changeArea(ApiKey key, KeyArea area, Level level) async {
    final messenger = ScaffoldMessenger.of(context);
    setState(() => _pendingPermissions[area.id] = level);
    try {
      await withFreshCode(
        context,
        ref,
        () => ref.read(keysProvider.notifier).change(key.id, area.patch(level)),
        reason: 'Allowing ${area.title} requires a fresh code.',
      );
    } on Object catch (error) {
      messenger.showSnackBar(SnackBar(content: Text(errorMessage(error))));
    } finally {
      if (mounted && _pendingPermissions[area.id] == level) {
        setState(() => _pendingPermissions.remove(area.id));
      }
    }
  }

  Future<void> _editHosts(ApiKey key) async {
    await showDialog<bool>(
      context: context,
      builder: (_) => KeyHostsDialog(apiKey: key),
    );
  }

  Future<void> _extend(ApiKey key, int days) async {
    final messenger = ScaffoldMessenger.of(context);
    try {
      await withFreshCode(
        context,
        ref,
        () => ref
            .read(keysProvider.notifier)
            .change(key.id, UpdateKey(expiresInDays: days)),
        reason: 'Extending this key requires a fresh code.',
      );
    } on Object catch (error) {
      messenger.showSnackBar(SnackBar(content: Text(errorMessage(error))));
    }
  }

  Future<void> _newSecret(ApiKey key) async {
    final ok = await confirm(
      context,
      title: 'New secret',
      text:
          'The current token stops working as soon as a new one is created. '
          'The rest of the key stays as it is.',
      action: 'New secret',
    );
    if (!ok || !mounted) return;
    final messenger = ScaffoldMessenger.of(context);
    String? token;
    try {
      final ran = await withFreshCode(context, ref, () async {
        token = await ref.read(keysProvider.notifier).newSecret(key.id);
      }, reason: 'Creating a new secret requires a fresh code.');
      if (ran && token != null && mounted) {
        await showToken(context, token!);
      }
    } on Object catch (error) {
      messenger.showSnackBar(SnackBar(content: Text(errorMessage(error))));
    }
  }

  Future<void> _delete(ApiKey key) async {
    final ok = await confirm(
      context,
      title: 'Delete "${key.name}"?',
      text:
          'This removes the key and its activity. Anything using it stops '
          'working at once.',
      action: 'Delete',
    );
    if (!ok || !mounted) return;
    final messenger = ScaffoldMessenger.of(context);
    try {
      await ref.read(keysProvider.notifier).remove(key.id);
      if (mounted) context.go('/settings/keys');
    } on Object catch (error) {
      messenger.showSnackBar(SnackBar(content: Text(errorMessage(error))));
    }
  }

  String _hostsLabel(ApiKey key, Map<String, HostSummary> hostsById) {
    if (key.allHosts) return 'All hosts';
    if (key.hostIds.isEmpty) return 'No hosts';
    return key.hostIds.map((id) => hostsById[id]?.name ?? id).join(', ');
  }

  String _lastUseLabel(ApiKey key, DateTime now) {
    final used = key.lastUsed;
    if (used == null) return 'Never used';
    final ip = key.lastIp;
    return ip == null
        ? 'Last used ${ago(used, now: now)}'
        : 'Last used ${ago(used, now: now)} from $ip';
  }

  Permissions _effectivePermissions(ApiKey key) {
    var perms = key.permissions;
    for (final entry in _pendingPermissions.entries) {
      if (entry.key == AreaId.hostShell) continue;
      final area = areas.firstWhere((a) => a.id == entry.key);
      perms = area.apply(perms, entry.value);
    }
    return perms;
  }

  int? _effectiveHostShellUntil(ApiKey key, DateTime now) {
    final pending = _pendingPermissions[AreaId.hostShell];
    if (pending != null) {
      return pending == Level.write
          ? now.millisecondsSinceEpoch ~/ 1000 + 3600
          : null;
    }
    return key.hostShellUntil;
  }

  @override
  Widget build(BuildContext context) {
    final keys = ref.watch(keysProvider);
    final hostsById = ref.watch(hostsByIdProvider);
    final now = ref.watch(keysClockProvider)();
    final side = isWide(context) ? 24.0 : 16.0;

    final back = IconButton(
      key: const ValueKey('back'),
      tooltip: 'API keys',
      icon: const Icon(Icons.arrow_back),
      onPressed: () => context.go('/settings/keys'),
    );

    return PopScope(
      // Android's Back: one level up, not out of the app.
      canPop: false,
      onPopInvokedWithResult: (popped, _) {
        if (!popped) context.go('/settings/keys');
      },
      child: _body(context, keys, hostsById, now, side, back),
    );
  }

  Widget _body(
    BuildContext context,
    AsyncValue<List<ApiKey>> keys,
    Map<String, HostSummary> hostsById,
    DateTime now,
    double side,
    Widget back,
  ) {
    if (keys.error case final error? when !keys.isLoading) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          PageHeader(title: 'API key', back: back),
          Padding(
            padding: EdgeInsets.symmetric(horizontal: side),
            child: LoadFailed(
              "Couldn't load the API keys",
              error,
              retryKey: 'retry-keys',
              onRetry: () => ref.invalidate(keysProvider),
            ),
          ),
        ],
      );
    }

    final list = keys.value;
    if (list == null) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          PageHeader(title: 'API key', back: back),
          const Expanded(child: Center(child: CircularProgressIndicator())),
        ],
      );
    }

    final key = list.where((k) => k.id == widget.id).firstOrNull;
    if (key == null) {
      _syncHostShellTimer(null, now);
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          PageHeader(title: 'API key', back: back),
          const Expanded(
            child: Center(child: Text('This key no longer exists.')),
          ),
        ],
      );
    }

    final theme = Theme.of(context);
    final effectiveEnabled = _pendingEnabled ?? key.enabled;
    final effectivePermissions = _effectivePermissions(key);
    final effectiveHostShellUntil = _effectiveHostShellUntil(key, now);
    _syncHostShellTimer(effectiveHostShellUntil, now);

    final nowSec = now.millisecondsSinceEpoch ~/ 1000;
    final expired = key.expiresAt <= nowSec;
    final secondaryStyle = theme.textTheme.bodyMedium?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        PageHeader(
          title: key.name,
          back: back,
          actions: [
            Switch(
              key: const ValueKey('key-enabled'),
              value: effectiveEnabled,
              onChanged: (value) => _toggleEnabled(key, value),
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
                      Wrap(
                        spacing: 16,
                        runSpacing: 4,
                        crossAxisAlignment: WrapCrossAlignment.center,
                        children: [
                          Wrap(
                            spacing: 4,
                            crossAxisAlignment: WrapCrossAlignment.center,
                            children: [
                              Text('Hosts: ${_hostsLabel(key, hostsById)}'),
                              TextButton(
                                key: const ValueKey('edit-hosts'),
                                onPressed: () => _editHosts(key),
                                style: const ButtonStyle(
                                  visualDensity: VisualDensity.compact,
                                ),
                                child: const Text('Edit'),
                              ),
                            ],
                          ),
                          Wrap(
                            spacing: 4,
                            crossAxisAlignment: WrapCrossAlignment.center,
                            children: [
                              Text(
                                expired
                                    ? 'Ends: ${formatDay(key.expiresAt)} (Expired)'
                                    : 'Ends: ${formatDay(key.expiresAt)}',
                                style: expired
                                    ? TextStyle(color: theme.colorScheme.error)
                                    : null,
                              ),
                              PopupMenuButton<int>(
                                key: const ValueKey('extend-key'),
                                tooltip: 'Extend key',
                                onSelected: (days) => _extend(key, days),
                                itemBuilder: (_) => const [
                                  PopupMenuItem(
                                    value: 7,
                                    child: Text('7 days'),
                                  ),
                                  PopupMenuItem(
                                    value: 30,
                                    child: Text('30 days'),
                                  ),
                                  PopupMenuItem(
                                    value: 90,
                                    child: Text('90 days'),
                                  ),
                                ],
                                child: Padding(
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: 8,
                                    vertical: 4,
                                  ),
                                  child: Text(
                                    'Extend',
                                    style: theme.textTheme.labelLarge?.copyWith(
                                      color: theme.colorScheme.primary,
                                    ),
                                  ),
                                ),
                              ),
                            ],
                          ),
                        ],
                      ),
                      const SizedBox(height: 4),
                      Text(_lastUseLabel(key, now), style: secondaryStyle),
                      const SizedBox(height: 16),
                      Card(
                        margin: EdgeInsets.zero,
                        child: Padding(
                          padding: EdgeInsets.symmetric(
                            horizontal: isWide(context) ? 16 : 12,
                            vertical: 8,
                          ),
                          child: PermissionRows(
                            permissions: effectivePermissions,
                            hostShellUntil: effectiveHostShellUntil,
                            now: now,
                            onChanged: (area, level) =>
                                _changeArea(key, area, level),
                          ),
                        ),
                      ),
                      const SizedBox(height: 16),
                      Wrap(
                        spacing: 8,
                        runSpacing: 8,
                        children: [
                          OutlinedButton.icon(
                            key: const ValueKey('new-secret'),
                            onPressed: () => _newSecret(key),
                            icon: const Icon(Icons.key),
                            label: const Text('New secret'),
                          ),
                          OutlinedButton.icon(
                            key: const ValueKey('delete-key'),
                            onPressed: () => _delete(key),
                            style: OutlinedButton.styleFrom(
                              foregroundColor: theme.colorScheme.error,
                            ),
                            icon: const Icon(Icons.delete_outline),
                            label: const Text('Delete'),
                          ),
                        ],
                      ),
                      const SizedBox(height: 24),
                      KeyActivity(keyId: key.id),
                    ],
                  ),
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }
}
