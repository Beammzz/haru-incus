import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' show InstanceSummary;
import '../../../core/api.dart';
import '../../../core/confirm.dart';
import '../../../core/reauth.dart';
import '../../../core/tokens.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../instances/data/instance_availability.dart';
import '../../instances/data/instance_view.dart';
import '../../instances/providers/instances_provider.dart';
import '../../tasks/providers/local_tasks_provider.dart';
import '../data/rdp_api.dart';
import '../data/rdp_download.dart';

/// Opens the RD Gateway dialog for [instance]: quick-connect `.rdp` download
/// and saved revocable `.rdp` files.
Future<void> showRdpDialog(
  BuildContext context, {
  required InstanceSummary instance,
  required bool hostOnline,
}) => showDialog<void>(
  context: context,
  builder: (_) => _RdpDialog(instance: instance, hostOnline: hostOnline),
);

class _RdpDialog extends ConsumerStatefulWidget {
  const _RdpDialog({required this.instance, required this.hostOnline});

  final InstanceSummary instance;
  final bool hostOnline;

  @override
  ConsumerState<_RdpDialog> createState() => _RdpDialogState();
}

class _RdpDialogState extends ConsumerState<_RdpDialog> {
  final _portCtrl = TextEditingController(text: '3389');
  final _userCtrl = TextEditingController();
  final _labelCtrl = TextEditingController();
  final _daysCtrl = TextEditingController();

  List<RdpTokenSummary>? _tokens;
  String? _loadError;
  String? _actionError;
  bool _busyQuick = false;
  bool _busyCreate = false;
  int? _revokingId;

  @override
  void initState() {
    super.initState();
    _loadTokens();
  }

  @override
  void dispose() {
    _portCtrl.dispose();
    _userCtrl.dispose();
    _labelCtrl.dispose();
    _daysCtrl.dispose();
    super.dispose();
  }

  int? _parsedPort() {
    final text = _portCtrl.text.trim();
    if (text.isEmpty) return 3389;
    final p = int.tryParse(text);
    if (p == null || p < 1 || p > 65535) return null;
    return p;
  }

  Future<void> _loadTokens() async {
    setState(() {
      _loadError = null;
    });
    try {
      final list = await ref
          .read(rdpApiProvider)
          .listTokens(
            hostId: widget.instance.hostId,
            project: widget.instance.inProject,
            instance: widget.instance.name,
          );
      if (!mounted) return;
      setState(() => _tokens = list);
    } on Object catch (e) {
      if (!mounted) return;
      setState(() => _loadError = errorMessage(e));
    }
  }

  Future<void> _quickConnect() async {
    final port = _parsedPort();
    if (port == null) {
      setState(() => _actionError = 'Port must be between 1 and 65535.');
      return;
    }
    setState(() {
      _busyQuick = true;
      _actionError = null;
    });
    // The dialog may be closed before the hub answers.
    final tasks = ref.read(localTasksProvider.notifier);
    try {
      final res = await ref
          .read(rdpApiProvider)
          .quickConnect(
            hostId: widget.instance.hostId,
            project: widget.instance.inProject,
            instance: widget.instance.name,
            port: port,
            username: _userCtrl.text.trim(),
          );
      final saved = await saveRdpFile(res.filename, res.rdpFile);
      if (!saved) return;
      tasks.record(
        kind: 'session.rdp_short',
        hostId: widget.instance.hostId,
        project: widget.instance.inProject,
        target: widget.instance.name,
        message: 'Port $port (5 min)',
      );
      if (!mounted) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          content: Text('Downloaded ${res.filename} (valid 5 min to connect).'),
        ),
      );
    } on Object catch (e) {
      if (!mounted) return;
      setState(() => _actionError = errorMessage(e));
    } finally {
      if (mounted) setState(() => _busyQuick = false);
    }
  }

  Future<void> _createSaved() async {
    final label = _labelCtrl.text.trim();
    if (label.isEmpty) {
      setState(() => _actionError = 'Enter a label for the saved .rdp file.');
      return;
    }
    final port = _parsedPort();
    if (port == null) {
      setState(() => _actionError = 'Port must be between 1 and 65535.');
      return;
    }
    int? days;
    final daysText = _daysCtrl.text.trim();
    if (daysText.isNotEmpty) {
      days = int.tryParse(daysText);
      if (days == null || days < 1 || days > 3650) {
        setState(
          () => _actionError = 'Expiry days must be between 1 and 3650.',
        );
        return;
      }
    }
    setState(() {
      _busyCreate = true;
      _actionError = null;
    });
    // The dialog may be closed before the hub answers.
    final tasks = ref.read(localTasksProvider.notifier);
    final api = ref.read(rdpApiProvider);
    final username = _userCtrl.text.trim();
    try {
      CreateRdpTokenResult? made;
      await withFreshCode(
        context,
        ref,
        () async => made = await api.createToken(
          hostId: widget.instance.hostId,
          project: widget.instance.inProject,
          instance: widget.instance.name,
          label: label,
          port: port,
          username: username,
          expiresInDays: days,
        ),
        reason: 'A saved .rdp file works without signing in: enter a new code.',
      );
      final res = made;
      if (res == null) return;
      // It works from now on, whether its file is saved or not.
      tasks.record(
        kind: 'session.rdp_long',
        hostId: widget.instance.hostId,
        project: widget.instance.inProject,
        target: widget.instance.name,
        message: '${res.token.label} (port $port)',
      );
      if (mounted) {
        _labelCtrl.clear();
        _daysCtrl.clear();
        setState(() {
          _tokens = [res.token, ...?_tokens];
        });
      }
      final saved = await saveRdpFile(res.filename, res.rdpFile);
      if (!mounted) return;
      if (!saved) {
        setState(
          () => _actionError =
              'The file of "${res.token.label}" was not saved, and it is shown '
              'only once. Revoke it, and create another.',
        );
        return;
      }
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          content: Text(
            'Saved "${res.token.label}" and downloaded ${res.filename}.',
          ),
        ),
      );
    } on Object catch (e) {
      if (!mounted) return;
      setState(() => _actionError = errorMessage(e));
    } finally {
      if (mounted) setState(() => _busyCreate = false);
    }
  }

  Future<void> _revoke(RdpTokenSummary token) async {
    final sure = await confirm(
      context,
      title: 'Revoke "${token.label}"?',
      text:
          'Any saved .rdp file using this token will stop working and active '
          'connections using it will close.',
      action: 'Revoke',
    );
    if (!sure || !mounted) return;
    setState(() {
      _revokingId = token.id;
      _actionError = null;
    });
    try {
      await ref
          .read(rdpApiProvider)
          .deleteToken(
            hostId: widget.instance.hostId,
            project: widget.instance.inProject,
            instance: widget.instance.name,
            id: token.id,
          );
      if (!mounted) return;
      setState(() {
        _tokens = _tokens?.where((t) => t.id != token.id).toList();
      });
    } on Object catch (e) {
      if (!mounted) return;
      setState(() => _actionError = errorMessage(e));
    } finally {
      if (mounted) setState(() => _revokingId = null);
    }
  }

  String _formatDate(int unixSec) {
    final dt = DateTime.fromMillisecondsSinceEpoch(unixSec * 1000).toLocal();
    final m = dt.month.toString().padLeft(2, '0');
    final d = dt.day.toString().padLeft(2, '0');
    final h = dt.hour.toString().padLeft(2, '0');
    final min = dt.minute.toString().padLeft(2, '0');
    return '${dt.year}-$m-$d $h:$min';
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    // As they are now, not as they were when the dialog was opened.
    final instance =
        ref
            .watch(instancesProvider)
            .value
            ?.where((i) => i.ref == widget.instance.ref)
            .firstOrNull ??
        widget.instance;
    final hosts = ref.watch(hostsByIdProvider);
    final hostOnline = hosts.isEmpty
        ? widget.hostOnline
        : availabilityOf(instance, hosts).online;
    final canCreate = hostOnline && instance.isRunning;
    final canQuick = canCreate && !_busyQuick;
    return AlertDialog(
      title: Text('RDP · ${widget.instance.name}'),
      content: SizedBox(
        width: Widths.dialogWide,
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: Space.md,
            children: [
              Text(
                'Connect with a native RDP client (mstsc, Windows App, FreeRDP) '
                'over HTTPS via RD Gateway.',
                style: theme.textTheme.bodySmall,
              ),
              Row(
                spacing: Space.sm,
                children: [
                  SizedBox(
                    width: 110,
                    child: TextField(
                      controller: _portCtrl,
                      keyboardType: TextInputType.number,
                      decoration: const InputDecoration(
                        labelText: 'Port',
                        isDense: true,
                      ),
                    ),
                  ),
                  Expanded(
                    child: TextField(
                      controller: _userCtrl,
                      decoration: const InputDecoration(
                        labelText: 'Username (optional)',
                        isDense: true,
                      ),
                    ),
                  ),
                ],
              ),
              FilledButton.icon(
                key: const ValueKey('rdp-quick-connect'),
                icon: _busyQuick
                    ? const SizedBox.square(
                        dimension: 16,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      )
                    : const Icon(Icons.download),
                label: const Text('Quick connect (.rdp, valid 5 min)'),
                onPressed: canQuick ? _quickConnect : null,
              ),
              if (!canCreate)
                Text(
                  !hostOnline
                      ? 'Host is offline — creating new .rdp files requires the host '
                            'online to verify RDP on the guest, but you can still revoke '
                            'saved tokens below.'
                      : 'Instance is not running — start it to verify RDP and '
                            'create new .rdp files. You can still revoke saved tokens below.',
                  style: theme.textTheme.bodySmall,
                ),
              const Divider(),
              Text('Saved .rdp files', style: theme.textTheme.titleSmall),
              Row(
                spacing: Space.sm,
                children: [
                  Expanded(
                    child: TextField(
                      key: const ValueKey('rdp-label'),
                      controller: _labelCtrl,
                      decoration: const InputDecoration(
                        labelText: 'Label (e.g. Laptop)',
                        isDense: true,
                      ),
                    ),
                  ),
                  SizedBox(
                    width: 120,
                    child: TextField(
                      controller: _daysCtrl,
                      keyboardType: TextInputType.number,
                      decoration: const InputDecoration(
                        labelText: 'Days (optional)',
                        isDense: true,
                      ),
                    ),
                  ),
                ],
              ),
              OutlinedButton.icon(
                key: const ValueKey('rdp-create-saved'),
                icon: _busyCreate
                    ? const SizedBox.square(
                        dimension: 16,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      )
                    : const Icon(Icons.add),
                label: const Text('Create & download saved .rdp'),
                onPressed: canCreate && !_busyCreate ? _createSaved : null,
              ),
              if (_actionError != null)
                Text(
                  _actionError!,
                  style: theme.textTheme.bodySmall?.copyWith(
                    color: theme.colorScheme.error,
                  ),
                ),
              if (_loadError != null)
                Text(
                  _loadError!,
                  style: theme.textTheme.bodySmall?.copyWith(
                    color: theme.colorScheme.error,
                  ),
                )
              else if (_tokens == null)
                const Padding(
                  padding: EdgeInsets.all(Space.md),
                  child: Center(child: CircularProgressIndicator()),
                )
              else if (_tokens!.isEmpty)
                Text(
                  'No saved .rdp files for this instance.',
                  style: theme.textTheme.bodySmall,
                )
              else
                Column(
                  children: [
                    for (final token in _tokens!)
                      ListTile(
                        dense: true,
                        contentPadding: EdgeInsets.zero,
                        title: Text('${token.label} (port ${token.port})'),
                        subtitle: Text(
                          [
                            if (token.lastUsedAt != null)
                              'Last used ${_formatDate(token.lastUsedAt!)}'
                            else
                              'Never used',
                            if (token.expiresAt != null)
                              'Expires ${_formatDate(token.expiresAt!)}'
                            else
                              'No expiry',
                          ].join(' · '),
                        ),
                        trailing: IconButton(
                          tooltip: 'Revoke',
                          icon: _revokingId == token.id
                              ? const SizedBox.square(
                                  dimension: 16,
                                  child: CircularProgressIndicator(
                                    strokeWidth: 2,
                                  ),
                                )
                              : const Icon(Icons.delete_outline),
                          onPressed: _revokingId == null
                              ? () => _revoke(token)
                              : null,
                        ),
                      ),
                  ],
                ),
            ],
          ),
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Close'),
        ),
      ],
    );
  }
}
