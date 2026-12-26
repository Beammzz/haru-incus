import 'dart:async';

import 'package:dio/dio.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/form_fields.dart';
import '../../../core/format.dart';
import '../../../core/tokens.dart';
import '../../create/data/create_form.dart' show defaultPool;
import '../../create/providers/create_provider.dart' show hostOptionsProvider;
import '../../files/data/device_files.dart';
import '../../files/widgets/transfer_dialog.dart';
import '../../instances/data/instance_view.dart';
import '../../updates/widgets/start_from_dialog.dart' show Problem;
import '../data/storage_view.dart';
import '../providers/storage_provider.dart';
import 'job_dialog.dart';

const _title = 'Add ISO';

final _sha256 = RegExp(r'^[0-9a-fA-F]{64}$');

enum _Source { link, upload }

/// Puts an ISO on one of [hosts], which have pools, that can run VMs: the host
/// downloads it, or this device sends it.
class AddIsoDialog extends ConsumerStatefulWidget {
  const AddIsoDialog(this.hosts, {super.key, this.name = ''});

  final List<(HostSummary, HostStorage)> hosts;

  /// What the name field starts with.
  final String name;

  @override
  ConsumerState<AddIsoDialog> createState() => _AddIsoDialogState();
}

class _AddIsoDialogState extends ConsumerState<AddIsoDialog> {
  var _source = _Source.link;

  /// The picked ones; else, or once it isn't offered, the first.
  String? _host;
  String? _pool;
  late final _name = TextEditingController(text: widget.name);
  final _url = TextEditingController();
  final _sum = TextEditingController();
  DeviceFile? _file;

  /// The name the last picked file gave, which the next one may replace.
  String? _fileName;

  /// Errors show once Add was pressed.
  bool _tried = false;
  bool _uploading = false;

  /// Why the last upload failed.
  Object? _problem;

  @override
  void dispose() {
    _name.dispose();
    _url.dispose();
    _sum.dispose();
    super.dispose();
  }

  Future<void> _choose() async {
    final picked = await ref.read(deviceFilesProvider).pick();
    if (!mounted || picked.isEmpty) return;
    setState(() {
      _file = picked.first;
      _problem = null;
      if (_name.text.isEmpty || _name.text == _fileName) {
        _name.text = _fileName = isoName(picked.first.name);
      }
    });
  }

  String? _nameError(HostStorage storage, String pool) {
    final name = _name.text.trim();
    final taken = storage.volumes.any((v) => v.pool == pool && v.name == name);
    return volumeNameError(name) ??
        (taken
            ? 'There is already a volume with this name in this pool.'
            : null);
  }

  String? get _urlError {
    final url = Uri.tryParse(_url.text.trim());
    final web =
        url != null &&
        (url.isScheme('http') || url.isScheme('https')) &&
        url.host.isNotEmpty;
    return web ? null : 'An http or https address.';
  }

  String? get _sumError {
    final sum = _sum.text.trim();
    return sum.isEmpty || _sha256.hasMatch(sum)
        ? null
        : '64 hex digits, or nothing.';
  }

  /// Why the picked file can't be sent. The hub checks the room too, but its
  /// answer to a large upload that it refuses can get lost.
  String? _fileError(HostStorage storage, String pool) {
    final file = _file;
    if (file == null) return 'Pick a file.';
    final in_ = storage.pools.where((p) => p.name == pool).firstOrNull;
    final (used, total) = (in_?.used, in_?.total);
    if (used == null || total == null || total == 0) return null;
    final free = total - used;
    return file.size > free
        ? 'The pool has only ${formatBytes(free < 0 ? 0 : free)} free.'
        : null;
  }

  Future<void> _upload(String host, String pool) async {
    if (_uploading) return;
    _uploading = true;
    final name = _name.text.trim();
    final file = _file!;
    final send = ref
        .read(deviceFilesProvider)
        .send(
          file,
          '/api/v1/hosts/${Uri.encodeComponent(host)}/pools/'
          '${Uri.encodeComponent(pool)}/isos/${Uri.encodeComponent(name)}',
        );
    final messenger = ScaffoldMessenger.of(context);
    final route = ModalRoute.of(context)!;
    var sentAll = false;
    setState(() => _problem = null);
    try {
      final sent = await runTransfer(
        context,
        'Uploading $name',
        (onProgress, cancel) => send((done, total) {
          if (total > 0 && done >= total) sentAll = true;
          onProgress(done, total);
        }, cancel),
        ask: true,
      );
      if (!mounted) return;
      if (!sent) {
        _uploading = false;
        // Stopped, but the host may have had all of it by then.
        if (sentAll) {
          ref.invalidate(storageProvider(host));
          setState(
            () => _problem = HubError(
              'stopped',
              'Stopped after the whole file was sent. Look in the list '
                  'before you upload it again.',
            ),
          );
        }
        return;
      }
    } on Object catch (error) {
      _uploading = false;
      if (mounted) {
        setState(() => _problem = _whyNot(error, sentAll: sentAll));
      }
      return;
    }
    // It stays set: the dialog goes, and the ISO's name is taken by now.
    // The event that says so can get lost.
    ref.invalidate(storageProvider(host));
    messenger.showSnackBar(
      SnackBar(
        content: Text('Uploaded $name. The host moves it into the pool.'),
      ),
    );
    if (route.isCurrent) {
      route.navigator!.pop();
    } else if (route.isActive) {
      route.navigator!.removeRoute(route);
    }
  }

  /// The hub's reason, unless the line broke or the hub gave up waiting.
  static Object _whyNot(Object error, {required bool sentAll}) {
    final status = error is DioException ? error.response?.statusCode : null;
    if (errorCode(error) != null && status != 408) return error;
    return HubError(
      'stopped',
      // With all of it sent, the host may have made the ISO of it.
      sentAll
          ? 'The connection was lost after the whole file was sent. Look in '
                'the list before you upload it again.'
          : 'The upload stopped. Nothing was kept.',
    );
  }

  @override
  Widget build(BuildContext context) {
    final offered = <(HostSummary, HostStorage)>[];
    final failed = <(HostSummary, Object)>[];
    var asking = false;
    for (final (host, storage) in widget.hosts) {
      final options = ref.watch(
        hostOptionsProvider((hostId: host.id, project: defaultProject)),
      );
      if (options.value case final value?) {
        if (value.vms) offered.add((host, storage));
      } else if (options.hasError && !options.isLoading) {
        failed.add((host, options.error!));
      } else {
        asking = true;
      }
    }
    if (offered.isEmpty) return _none(asking, failed);

    final (host, atOpen) = offered.firstWhere(
      (h) => h.$1.id == _host,
      orElse: () => offered.first,
    );
    // As it is now: names get taken and pools fill up while this is open.
    final now = ref.watch(storageProvider(host.id)).value;
    final storage = now == null || now.pools.isEmpty ? atOpen : now;
    final pools = [for (final p in storage.pools) p.name];
    final pool = pools.contains(_pool) ? _pool! : defaultPool(pools)!;
    final upload = _source == _Source.upload;
    return JobDialog(
      title: _title,
      action: 'Add',
      hostId: host.id,
      start: () {
        setState(() => _tried = true);
        if (_nameError(storage, pool) != null) return null;
        if (upload) {
          if (_fileError(storage, pool) == null) {
            unawaited(_upload(host.id, pool));
          }
          return null;
        }
        if (_urlError != null || _sumError != null) return null;
        final sum = _sum.text.trim();
        final body = DownloadIso(
          pool: pool,
          name: _name.text.trim(),
          url: _url.text.trim(),
          sha256: sum.isEmpty ? null : sum,
        );
        return (api) => api.downloadIso(host: host.id, body: body);
      },
      children: (enabled) => [
        SegmentedButton<_Source>(
          key: const ValueKey('iso-source'),
          showSelectedIcon: false,
          segments: const [
            ButtonSegment(value: _Source.link, label: Text('From a link')),
            ButtonSegment(value: _Source.upload, label: Text('Upload')),
          ],
          selected: {_source},
          onSelectionChanged: enabled
              ? (source) => setState(() {
                  _source = source.single;
                  _tried = false;
                  _problem = null;
                })
              : null,
        ),
        DropdownButtonFormField<String>(
          key: const ValueKey('iso-host'),
          initialValue: host.id,
          isExpanded: true,
          decoration: fieldDecoration('Host', null),
          items: [
            for (final (h, _) in offered)
              DropdownMenuItem(
                value: h.id,
                child: Text(h.name, overflow: TextOverflow.ellipsis),
              ),
          ],
          onChanged: enabled ? (id) => setState(() => _host = id) : null,
        ),
        DropdownButtonFormField<String>(
          // Another host has other pools.
          key: ValueKey('iso-pool:${host.id}'),
          initialValue: pool,
          isExpanded: true,
          decoration: fieldDecoration('Pool', null),
          items: [
            for (final p in pools)
              DropdownMenuItem(
                value: p,
                child: Text(p, overflow: TextOverflow.ellipsis),
              ),
          ],
          onChanged: enabled ? (p) => setState(() => _pool = p) : null,
        ),
        if (upload) ..._fileFields(enabled, storage, pool),
        TextField(
          key: const ValueKey('iso-name'),
          controller: _name,
          enabled: enabled,
          autocorrect: false,
          enableSuggestions: false,
          decoration: fieldDecoration(
            'Name',
            // Not while its own job runs: that makes a volume of this name.
            _tried && enabled && !_uploading ? _nameError(storage, pool) : null,
          ),
          onChanged: (_) => setState(() {}),
        ),
        if (!upload) ...[
          TextField(
            key: const ValueKey('iso-url'),
            controller: _url,
            enabled: enabled,
            keyboardType: TextInputType.url,
            autocorrect: false,
            enableSuggestions: false,
            decoration: fieldDecoration('Link', _tried ? _urlError : null)
                .copyWith(
                  helperText:
                      'The host downloads it, also when the app is closed.',
                  helperMaxLines: 2,
                ),
            onChanged: (_) => setState(() {}),
          ),
          TextField(
            key: const ValueKey('iso-sha256'),
            controller: _sum,
            enabled: enabled,
            autocorrect: false,
            enableSuggestions: false,
            decoration: fieldDecoration(
              'SHA-256 (optional)',
              _tried ? _sumError : null,
            ),
            onChanged: (_) => setState(() {}),
          ),
        ],
        if (_problem case final problem?) Problem(problem),
      ],
    );
  }

  List<Widget> _fileFields(bool enabled, HostStorage storage, String pool) {
    final theme = Theme.of(context);
    final file = _file;
    // Too large shows at once.
    final error = file != null || _tried ? _fileError(storage, pool) : null;
    return [
      Align(
        alignment: Alignment.centerLeft,
        child: OutlinedButton(
          key: const ValueKey('iso-file'),
          onPressed: enabled ? _choose : null,
          child: const Text('Choose file'),
        ),
      ),
      if (file != null)
        Text('${file.name} · ${formatBytes(file.size)}', style: codeStyle),
      if (error != null)
        Text(error, style: TextStyle(color: theme.colorScheme.error)),
      for (final line in [uploadTime(file?.size), 'It has to stay open.'])
        Text(line, style: TextStyle(color: theme.colorScheme.onSurfaceVariant)),
    ];
  }

  /// While no host is known that could take one.
  Widget _none(bool asking, List<(HostSummary, Object)> failed) => AlertDialog(
    title: const Text(_title),
    scrollable: true,
    content: SizedBox(
      width: Widths.dialog,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: Space.md,
        children: [
          for (final (host, error) in failed)
            Text("Couldn't ask ${host.name}: ${errorMessage(error)}"),
          if (asking)
            const LinearProgressIndicator()
          else if (failed.isEmpty)
            const Text('No online host can run VMs.'),
        ],
      ),
    ),
    actions: [
      TextButton(
        onPressed: () => Navigator.pop(context),
        child: const Text('Cancel'),
      ),
    ],
  );
}
