import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/app_messenger.dart';
import '../../../core/confirm_name_dialog.dart';
import '../../../core/form_fields.dart';
import '../../create/data/create_form.dart' show defaultPool;
import '../../create/data/compute_limits.dart' show MemoryUnit;
import '../../shell_layout/widgets/host_list_page.dart';
import '../data/storage_view.dart';
import '../providers/volume_actions.dart';
import 'bucket_keys_dialog.dart';
import 'job_dialog.dart';
import 'new_volume_dialog.dart';
import 's3_card.dart' show copyText;
import 'volumes_tab.dart' show projectColumn;

List<ListedColumn> bucketColumns({required bool projects}) => [
  const ListedColumn('Name', mono: true),
  const ListedColumn('Host'),
  if (projects) projectColumn,
  const ListedColumn('Pool', mono: true),
  const ListedColumn('Size limit'),
  const ListedColumn('Keys'),
  const ListedColumn('Address', mono: true, width: 320),
];

/// The buckets, in the order of their rows.
List<(HostSummary, Bucket)> bucketsOf(List<(HostSummary, HostStorage)> said) =>
    [
      for (final (host, storage) in said)
        for (final b in storage.buckets) (host, b),
    ];

List<ListedRow> bucketRows(
  List<(HostSummary, Bucket)> buckets, {
  required bool projects,
}) => [
  for (final (host, b) in buckets)
    (
      id: 'bucket:${host.id}/${b.key}',
      cells: [
        b.name,
        host.name,
        if (projects) b.inProject,
        b.pool,
        formatLimit(b.size),
        '${b.keys}',
        b.url ?? '—',
      ],
    ),
];

/// What can be done with one bucket.
class BucketMenu extends ConsumerWidget {
  const BucketMenu({super.key, required this.host, required this.bucket});

  final HostSummary host;
  final Bucket bucket;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final url = bucket.url;
    void show(Widget dialog) =>
        showDialog<void>(context: context, builder: (_) => dialog);
    return PopupMenuButton<VoidCallback>(
      key: ValueKey('more-bucket:${host.id}/${bucket.key}'),
      tooltip: 'Actions for ${bucket.name}',
      // Over the sidebar too: a press there closes it.
      useRootNavigator: true,
      onSelected: (run) => run(),
      itemBuilder: (_) => [
        rowAction(
          context,
          'keys-bucket',
          'Keys',
          () => show(
            BucketKeysDialog(
              hostId: host.id,
              project: bucket.queryProject,
              pool: bucket.pool,
              bucket: bucket.name,
            ),
          ),
        ),
        rowAction(
          context,
          'copy-bucket',
          'Copy address',
          () => copyText(context, url!),
          off: url == null ? 'S3 gives no address' : null,
        ),
        rowAction(
          context,
          'resize-bucket',
          'Change limit',
          () => show(ResizeBucketDialog(hostId: host.id, bucket: bucket)),
        ),
        rowAction(
          context,
          'delete-bucket',
          'Delete',
          () => _delete(context, ref),
        ),
      ],
    );
  }

  Future<void> _delete(BuildContext context, WidgetRef ref) async {
    // The row may be gone before the job ends.
    final actions = ref.read(volumeActionsProvider);
    final say = failureSayer(context);
    final (hostId, pool, name) = (host.id, bucket.pool, bucket.name);
    final project = bucket.queryProject;
    final of = project == null ? '' : ', in the project $project';
    final sure = await showDialog<bool>(
      context: context,
      builder: (_) => ConfirmNameDialog(
        name: name,
        action: 'Delete',
        text: [
          'This deletes the bucket $name of the pool $pool on ${host.name}$of, '
              'and all that is in it. Its keys stop working. It '
              "can't be undone.",
        ],
      ),
    );
    if (sure != true) return;
    try {
      await actions.run(
        hostId,
        (storage) => storage.deleteBucket(
          host: hostId,
          pool: pool,
          name: name,
          project: project,
        ),
      );
    } on Object catch (error) {
      say("Couldn't delete $name: ${errorMessage(error)}");
    }
  }
}

/// Creates a bucket on one of [hosts], which have a pool for them.
class NewBucketDialog extends StatefulWidget {
  const NewBucketDialog(this.hosts, {super.key});

  final List<(HostSummary, HostStorage)> hosts;

  @override
  State<NewBucketDialog> createState() => _NewBucketDialogState();
}

class _NewBucketDialogState extends State<NewBucketDialog> {
  late String _host = widget.hosts.first.$1.id;
  late String _pool = _defaultPool();
  final _name = TextEditingController();
  final _size = TextEditingController();
  var _unit = MemoryUnit.gib;

  /// Errors show once Create was pressed.
  bool _tried = false;

  List<String> get _pools => [
    for (final p in widget.hosts.firstWhere((h) => h.$1.id == _host).$2.pools)
      if (p.buckets) p.name,
  ];

  String _defaultPool() => defaultPool(_pools)!;

  @override
  void dispose() {
    _name.dispose();
    _size.dispose();
    super.dispose();
  }

  String? get _sizeError => sizeError(_size.text, _unit, needed: false);

  @override
  Widget build(BuildContext context) => JobDialog(
    title: 'Create bucket',
    action: 'Create',
    hostId: _host,
    start: () {
      setState(() => _tried = true);
      if (bucketNameError(_name.text) != null || _sizeError != null) {
        return null;
      }
      final host = _host;
      final body = CreateBucket(
        pool: _pool,
        name: _name.text.trim(),
        sizeMib: sizeMib(_size.text, _unit),
      );
      return (storage) => storage.createBucket(host: host, body: body);
    },
    children: (enabled) => [
      DropdownButtonFormField<String>(
        key: const ValueKey('bucket-host'),
        initialValue: _host,
        isExpanded: true,
        decoration: fieldDecoration('Host', null),
        items: [
          for (final (host, _) in widget.hosts)
            DropdownMenuItem(
              value: host.id,
              child: Text(host.name, overflow: TextOverflow.ellipsis),
            ),
        ],
        onChanged: enabled
            ? (id) => setState(() {
                _host = id!;
                _pool = _defaultPool();
              })
            : null,
      ),
      DropdownButtonFormField<String>(
        // Another host has other pools.
        key: ValueKey('bucket-pool:$_host'),
        initialValue: _pool,
        isExpanded: true,
        decoration: fieldDecoration('Pool', null),
        items: [
          for (final pool in _pools)
            DropdownMenuItem(
              value: pool,
              child: Text(pool, overflow: TextOverflow.ellipsis),
            ),
        ],
        onChanged: enabled ? (pool) => _pool = pool! : null,
      ),
      TextField(
        key: const ValueKey('bucket-name'),
        controller: _name,
        enabled: enabled,
        autocorrect: false,
        enableSuggestions: false,
        decoration: fieldDecoration(
          'Name',
          _tried ? bucketNameError(_name.text) : null,
        ),
        onChanged: (_) => setState(() {}),
      ),
      SizeField(
        enabled: enabled,
        controller: _size,
        unit: _unit,
        label: 'Size limit',
        hint: 'Empty is no limit.',
        error: _tried ? _sizeError : null,
        onUnit: (unit) => setState(() => _unit = unit),
        onChanged: () => setState(() {}),
      ),
    ],
  );
}

/// Changes a bucket's size limit, or takes it away.
class ResizeBucketDialog extends StatefulWidget {
  const ResizeBucketDialog({
    super.key,
    required this.hostId,
    required this.bucket,
  });

  final String hostId;
  final Bucket bucket;

  @override
  State<ResizeBucketDialog> createState() => _ResizeBucketDialogState();
}

class _ResizeBucketDialogState extends State<ResizeBucketDialog> {
  /// The limit as prefilled; saved like that, nothing is sent.
  late final _before = prefilledSize(widget.bucket.size);
  late final _size = TextEditingController(text: _before.text);
  late MemoryUnit _unit = _before.unit;
  bool _tried = false;

  @override
  void dispose() {
    _size.dispose();
    super.dispose();
  }

  String? get _error => sizeError(_size.text, _unit, needed: false);

  @override
  Widget build(BuildContext context) => JobDialog(
    title: 'Change limit of ${widget.bucket.name}',
    action: 'Change limit',
    hostId: widget.hostId,
    start: () {
      setState(() => _tried = true);
      if (_error != null) return null;
      final next = sizeMib(_size.text, _unit);
      if (next == _before.mib) {
        Navigator.pop(context);
        return null;
      }
      final (host, pool, name) = (
        widget.hostId,
        widget.bucket.pool,
        widget.bucket.name,
      );
      // 0 takes the limit away.
      final body = UpdateBucket(sizeMib: next ?? 0);
      final project = widget.bucket.queryProject;
      return (storage) => storage.updateBucket(
        host: host,
        pool: pool,
        name: name,
        project: project,
        body: body,
      );
    },
    children: (enabled) => [
      SizeField(
        enabled: enabled,
        controller: _size,
        unit: _unit,
        label: 'Size limit',
        hint: 'Empty is no limit.',
        error: _tried ? _error : null,
        onUnit: (unit) => setState(() => _unit = unit),
        onChanged: () => setState(() {}),
      ),
    ],
  );
}
