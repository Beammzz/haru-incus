import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/form_fields.dart';
import '../../../core/tokens.dart';
import '../../instances/data/instance_view.dart';
import '../../instances/providers/instance_detail_provider.dart';
import '../../instances/providers/instances_provider.dart';
import '../../instances/providers/snapshots_provider.dart';
import '../../storage/widgets/job_dialog.dart';
import '../data/image_view.dart';

/// Makes an image of [instance] as it is, which only a stopped one can be, or
/// of one of its snapshots; [snapshot] is picked at first.
class PublishDialog extends ConsumerStatefulWidget {
  const PublishDialog(this.instance, {super.key, this.snapshot});

  final InstanceRef instance;
  final String? snapshot;

  @override
  ConsumerState<PublishDialog> createState() => _PublishDialogState();
}

/// The instance as it is, where the others are the names of snapshots, which
/// are never empty.
const _asItIs = '';

class _PublishDialogState extends ConsumerState<PublishDialog> {
  String _name = '';
  String _description = '';

  /// The disk that is published: what was picked, or the first there was. Null
  /// once it has gone, until another is picked.
  late String? _from = widget.snapshot;
  bool _gone = false;

  @override
  Widget build(BuildContext context) {
    final instance = widget.instance;
    final theme = Theme.of(context);
    final listed = ref.watch(
      instancesProvider.select(
        (list) => list.value?.where((i) => i.ref == instance).firstOrNull,
      ),
    );
    final summary =
        listed ?? ref.watch(instanceDetailProvider(instance)).detail?.summary;
    final snapshots = ref.watch(snapshotsProvider(instance));
    final sources = [
      if (summary?.isStopped ?? false) _asItIs,
      for (final s in snapshots.value ?? const <Snapshot>[]) s.name,
    ];
    // Never traded for another by itself: it is a different disk. Gone only
    // when what would list it is known.
    if (_from case final picked? when !sources.contains(picked)) {
      final known = picked == _asItIs ? summary != null : snapshots.hasValue;
      if (known) {
        _from = null;
        _gone = true;
      }
    } else if (_from == null && !_gone) {
      _from = sources.firstOrNull;
    }
    final from = sources.contains(_from) ? _from : null;
    final name = _name.trim();
    final nameError = name.isEmpty ? null : aliasError(name);
    return JobDialog(
      title: 'Publish as image',
      action: 'Publish',
      hostId: instance.hostId,
      ready: from != null && name.isNotEmpty && nameError == null,
      start: () {
        final api = ref.read(apiProvider).images;
        final body = PublishImage(
          alias: name,
          description: _description.trim(),
          snapshot: from == _asItIs ? null : from,
        );
        return (_) => api.publishImage(
          host: instance.hostId,
          name: instance.name,
          project: instance.queryProject,
          body: body,
        );
      },
      onDone: _sayDone(context, name),
      children: (enabled) => [
        const Text('The image holds all files of the disk, passwords too.'),
        if (sources.isNotEmpty)
          KeyedSubtree(
            key: const ValueKey('publish-from'),
            child: DropdownButtonFormField<String>(
              // Snapshots come and go, and the instance stops and starts.
              key: ValueKey((sources.join('/'), from)),
              initialValue: from,
              isExpanded: true,
              decoration: fieldDecoration('From', null),
              items: [
                for (final source in sources)
                  DropdownMenuItem(
                    value: source,
                    child: Text(
                      source == _asItIs ? 'As it is now' : 'Snapshot $source',
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
              ],
              onChanged: enabled
                  ? (source) => setState(() => _from = source)
                  : null,
            ),
          )
        else if (snapshots.hasValue)
          const Text('Stop it first, or create a snapshot.'),
        if (snapshots.isLoading && !snapshots.hasValue)
          const LinearProgressIndicator(),
        if (snapshots.error case final error? when !snapshots.isLoading)
          Padding(
            padding: const EdgeInsets.only(top: Space.xs),
            child: Text(
              "Couldn't load snapshots: ${errorMessage(error)}",
              style: TextStyle(color: theme.colorScheme.error),
            ),
          ),
        TextFormField(
          key: const ValueKey('publish-name'),
          enabled: enabled,
          autocorrect: false,
          enableSuggestions: false,
          decoration: fieldDecoration('Name', nameError),
          onChanged: (text) => setState(() => _name = text),
        ),
        TextFormField(
          key: const ValueKey('publish-description'),
          enabled: enabled,
          decoration: fieldDecoration('Description', null),
          onChanged: (text) => setState(() => _description = text),
        ),
      ],
    );
  }

  /// Said on whatever page is open once the job is done.
  VoidCallback _sayDone(BuildContext context, String name) {
    final messenger = ScaffoldMessenger.of(context);
    return () {
      if (!messenger.mounted) return;
      messenger.showSnackBar(SnackBar(content: Text('Published $name.')));
    };
  }
}
