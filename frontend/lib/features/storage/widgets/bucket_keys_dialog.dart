import 'package:dio/dio.dart' show DioException;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/app_messenger.dart';
import '../../../core/confirm.dart';
import '../../../core/dropdown.dart';
import '../../../core/form_fields.dart';
import '../../../core/reauth.dart';
import '../../../core/session.dart';
import '../../../core/tokens.dart';
import '../data/storage_view.dart';
import '../providers/storage_provider.dart';
import 's3_card.dart' show copyText;

String _roleName(BucketRole role) => switch (role) {
  BucketRole.readOnly => 'Read-only',
  BucketRole.admin => 'Admin (read and write)',
};

/// Not the error's own text: that of an answer that couldn't be read may quote
/// it, with a secret in it.
String _why(Object error) =>
    error is DioException ? errorMessage(error) : 'The request failed.';

/// The keys of one bucket. A secret is kept in this dialog's state and nowhere
/// else: it is gone once this closes or the session ends.
class BucketKeysDialog extends ConsumerStatefulWidget {
  const BucketKeysDialog({
    super.key,
    required this.hostId,
    this.project,
    required this.pool,
    required this.bucket,
  });

  final String hostId;

  /// Null for `default`.
  final String? project;
  final String pool;
  final String bucket;

  @override
  ConsumerState<BucketKeysDialog> createState() => _BucketKeysDialogState();
}

class _BucketKeysDialogState extends ConsumerState<BucketKeysDialog> {
  /// Read when this opens; then only what is done here changes it.
  List<BucketKey>? _keys;
  final _secrets = <String, String>{};
  final _name = TextEditingController();
  var _role = BucketRole.readOnly;
  bool _busy = false;

  /// A create or delete is under way: closed now, nobody would hear whether it
  /// was done.
  bool _writing = false;
  bool _tried = false;
  String? _failure;

  StorageClient get _api => ref.read(apiProvider).storage;

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _secrets.clear();
    _name.dispose();
    super.dispose();
  }

  /// Runs one request, saying why if it fails.
  Future<void> _run(Future<void> Function() body) async {
    setState(() {
      _busy = true;
      _failure = null;
    });
    String? failure;
    try {
      await body();
    } on Object catch (error) {
      failure = _why(error);
    }
    if (mounted) {
      setState(() {
        _busy = false;
        _failure = failure;
      });
    }
  }

  Future<List<BucketKey>> _read(StorageClient api) => api.listBucketKeys(
    host: widget.hostId,
    project: widget.project,
    pool: widget.pool,
    name: widget.bucket,
  );

  Future<void> _load() => _run(() async {
    final keys = await _read(_api);
    if (mounted) setState(() => _keys = keys);
  });

  /// Runs a create or delete. [what] says what didn't work, should this be
  /// gone by then.
  Future<void> _write(
    String what,
    Future<void> Function(StorageClient api) body,
  ) async {
    final api = _api;
    // The count of keys in the list behind is out of date afterwards.
    final container = ProviderScope.containerOf(context, listen: false);
    final say = failureSayer(context);
    setState(() => _writing = true);
    await _run(() async {
      try {
        await body(api);
      } on Object catch (error) {
        final status = error is DioException
            ? error.response?.statusCode
            : null;
        // Without a clear refusal it may have been done: look.
        if (mounted && (status == null || status >= 500)) {
          try {
            final keys = await _read(api);
            if (mounted) setState(() => _keys = keys);
          } on Object {
            // The first failure is the one to say.
          }
        }
        if (!mounted) say('$what: ${_why(error)}');
        rethrow;
      } finally {
        container.invalidate(storageProvider(widget.hostId));
      }
    });
    if (mounted) setState(() => _writing = false);
  }

  Future<void> _create() async {
    if (_busy) return;
    setState(() => _tried = true);
    if (volumeNameError(_name.text) != null) return;
    final body = CreateBucketKey(name: _name.text.trim(), role: _role);
    await _write("Couldn't create the key ${body.name}", (api) async {
      CreatedBucketKey? made;
      final done = await withFreshCode(
        context,
        ref,
        () async => made = await api.createBucketKey(
          host: widget.hostId,
          project: widget.project,
          pool: widget.pool,
          name: widget.bucket,
          body: body,
        ),
        reason: 'A new key has a secret: enter a new code.',
      );
      final key = made;
      if (!done || key == null || !mounted) return;
      setState(() {
        _keys = [
          ...?_keys,
          BucketKey(name: key.name, role: key.role, accessKey: key.accessKey),
        ]..sort((a, b) => a.name.compareTo(b.name));
        _secrets[key.name] = key.secretKey;
        _name.clear();
        _tried = false;
      });
    });
  }

  Future<void> _show(String key) async {
    if (_busy) return;
    await _run(() async {
      final api = _api;
      await withFreshCode(context, ref, () async {
        final answer = await api.getBucketSecret(
          host: widget.hostId,
          project: widget.project,
          pool: widget.pool,
          name: widget.bucket,
          key: key,
        );
        if (mounted) setState(() => _secrets[key] = answer.secretKey);
      }, reason: 'Showing a secret key needs a new code.');
    });
  }

  Future<void> _delete(String key) async {
    if (_busy) return;
    final sure = await confirm(
      context,
      title: 'Delete the key $key?',
      text: 'Clients with it are refused from now on.',
      action: 'Delete',
    );
    if (!sure || !mounted || _busy) return;
    await _write("Couldn't delete the key $key", (api) async {
      await api.deleteBucketKey(
        host: widget.hostId,
        project: widget.project,
        pool: widget.pool,
        name: widget.bucket,
        key: key,
      );
      if (!mounted) return;
      setState(() {
        _keys = [
          for (final k in _keys ?? const <BucketKey>[])
            if (k.name != key) k,
        ];
        _secrets.remove(key);
      });
    });
  }

  Widget _value(String id, String label, String value) => Row(
    spacing: Space.sm,
    children: [
      Expanded(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(label, style: Theme.of(context).textTheme.bodySmall),
            SelectableText(value, style: codeStyle),
          ],
        ),
      ),
      IconButton(
        key: ValueKey('copy-$id'),
        tooltip: 'Copy ${label.toLowerCase()}',
        icon: const Icon(Icons.copy),
        onPressed: () => copyText(context, value),
      ),
    ],
  );

  Widget _key(BucketKey key) => Column(
    key: ValueKey('key:${key.name}'),
    crossAxisAlignment: CrossAxisAlignment.stretch,
    spacing: Space.xs,
    children: [
      Text(key.name, style: codeStyle.copyWith(fontWeight: Weights.strong)),
      Text(_roleName(key.role)),
      _value('access:${key.name}', 'Access key', key.accessKey),
      if (_secrets[key.name] case final secret?)
        KeyedSubtree(
          key: ValueKey('secret:${key.name}'),
          child: _value('secret:${key.name}', 'Secret key', secret),
        ),
      Wrap(
        spacing: Space.sm,
        children: [
          if (!_secrets.containsKey(key.name))
            TextButton(
              key: ValueKey('show-secret:${key.name}'),
              onPressed: _busy ? null : () => _show(key.name),
              child: const Text('Show secret'),
            ),
          TextButton(
            key: ValueKey('delete-key:${key.name}'),
            onPressed: _busy ? null : () => _delete(key.name),
            child: const Text('Delete'),
          ),
        ],
      ),
      const Divider(),
    ],
  );

  @override
  Widget build(BuildContext context) {
    ref.listen(sessionEpochProvider, (_, _) {
      _secrets.clear();
      final route = ModalRoute.of(context);
      if (route != null && route.isActive) {
        Navigator.of(context).removeRoute(route);
      }
    });
    final keys = _keys;
    final dialog = AlertDialog(
      title: Text('Keys of ${widget.bucket}'),
      // Long names, and the keyboard over the form.
      scrollable: true,
      content: SizedBox(
        width: Widths.dialogWide,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: Space.md,
          children: [
            if (keys != null && keys.isEmpty) const Text('No keys yet.'),
            for (final key in keys ?? const <BucketKey>[]) _key(key),
            if (_failure case final failure?)
              Text(
                failure,
                style: TextStyle(color: Theme.of(context).colorScheme.error),
              ),
            // Of a create or delete, the sign is beside Close: always in view.
            if (_busy && !_writing) const LinearProgressIndicator(),
            if (keys == null && !_busy)
              TextButton(onPressed: _load, child: const Text('Try again')),
            if (keys != null) ...[
              TextField(
                key: const ValueKey('key-name'),
                controller: _name,
                enabled: !_busy,
                autocorrect: false,
                enableSuggestions: false,
                decoration: fieldDecoration(
                  'New key',
                  _tried ? volumeNameError(_name.text) : null,
                ),
                onChanged: (_) => setState(() {}),
              ),
              Dropdown<BucketRole>(
                key: const ValueKey('key-role'),
                value: _role,
                decoration: fieldDecoration('Role', null),
                items: [
                  for (final role in const [
                    BucketRole.readOnly,
                    BucketRole.admin,
                  ])
                    DropdownMenuItem(value: role, child: Text(_roleName(role))),
                ],
                onChanged: _busy
                    ? null
                    : (role) => setState(() => _role = role!),
              ),
              Align(
                alignment: Alignment.centerLeft,
                child: FilledButton(
                  key: const ValueKey('create-key'),
                  onPressed: _busy ? null : _create,
                  child: const Text('Create key'),
                ),
              ),
            ],
          ],
        ),
      ),
      actions: [
        if (_writing)
          const SizedBox.square(
            dimension: Sizes.iconSmall,
            child: CircularProgressIndicator(strokeWidth: 2),
          ),
        TextButton(
          onPressed: _writing ? null : () => Navigator.pop(context),
          child: const Text('Close'),
        ),
      ],
    );
    return PopScope(canPop: !_writing, child: dialog);
  }
}
