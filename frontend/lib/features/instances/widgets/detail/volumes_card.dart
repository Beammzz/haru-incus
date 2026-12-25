import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart';
import '../../../../core/api.dart';
import '../../../../core/confirm.dart';
import '../../../../core/section.dart';
import '../../../../core/tokens.dart';
import '../../../storage/data/storage_view.dart';
import '../../../storage/providers/storage_provider.dart';
import '../../../storage/providers/volume_actions.dart';
import '../../data/instance_view.dart';
import '../../providers/instance_detail_provider.dart';

/// A disk device that is a volume of a pool.
typedef VolumeDevice = ({
  String device,
  String pool,
  String source,
  String? path,
});

/// The volumes among the devices, profiles' included: not the root disk, a
/// folder of the host or another device.
List<VolumeDevice> volumeDevices(InstanceDetail detail) => [
  for (final d in detail.devices)
    if ({for (final e in d.props) e.key: e.value}
        case {'type': 'disk', 'pool': final pool, 'source': final source} &&
            final props
        when pool.isNotEmpty && source.isNotEmpty && props['path'] != '/')
      (device: d.name, pool: pool, source: source, path: props['path']),
];

/// The volumes an instance has, each with Detach, or the profile it is from.
class VolumesCard extends ConsumerStatefulWidget {
  const VolumesCard({
    super.key,
    required this.instance,
    required this.detail,
    required this.online,
  });

  final InstanceRef instance;
  final InstanceDetail detail;

  /// Whether the host is.
  final bool online;

  @override
  ConsumerState<VolumesCard> createState() => _VolumesCardState();
}

class _VolumesCardState extends ConsumerState<VolumesCard> {
  /// The devices being detached.
  final _detaching = <String>{};

  @override
  Widget build(BuildContext context) {
    final provider = storageProvider(widget.instance.hostId);
    // An offline host isn't asked; what it said before still counts.
    final storage = widget.online || ref.read(provider.exists)
        ? ref.watch(provider)
        : null;
    final devices = volumeDevices(widget.detail);
    return Section(
      title: 'Volumes',
      rows: true,
      children: [
        if (widget.online && storage != null && storage.hasError)
          Padding(
            padding: const EdgeInsets.fromLTRB(
              Space.lg,
              Space.xs,
              Space.xs,
              Space.xs,
            ),
            child: Row(
              spacing: Space.sm,
              children: [
                Expanded(
                  child: Text(
                    "Couldn't load the volumes: "
                    '${errorMessage(storage.error!)}',
                    style: TextStyle(
                      color: Theme.of(context).colorScheme.error,
                    ),
                  ),
                ),
                TextButton(
                  onPressed: () => ref.invalidate(provider),
                  child: const Text('Try again'),
                ),
              ],
            ),
          ),
        for (final device in devices) _row(device, devices, storage?.value),
      ],
    );
  }

  /// The profile [device] is from. The detail doesn't say which devices are
  /// the instance's own, so this goes by who Incus says has the volume.
  String? _profile(
    VolumeDevice device,
    List<VolumeDevice> all,
    Volume? volume,
  ) {
    // Twice on it: one of them may be its own, and the hub refuses the other.
    final same = all.where(
      (d) => d.pool == device.pool && d.source == device.source,
    );
    if (volume == null || same.length > 1) return null;
    // The last one that has it wins.
    return widget.detail.profiles.where(volume.profiles.contains).lastOrNull;
  }

  Widget _row(
    VolumeDevice device,
    List<VolumeDevice> all,
    HostStorage? storage,
  ) {
    final volume = storage?.volumes
        .where((v) => v.pool == device.pool && v.name == device.source)
        .firstOrNull;
    final profile = _profile(device, all, volume);
    final muted = TextStyle(
      color: Theme.of(context).colorScheme.onSurfaceVariant,
    );
    final what =
        device.path ?? (volume == null ? null : storedKindLabel(volume.kind));
    return Padding(
      key: ValueKey('volume-device:${device.device}'),
      padding: const EdgeInsets.fromLTRB(
        Space.lg,
        Space.sm,
        Space.xs,
        Space.sm,
      ),
      child: Row(
        spacing: Space.sm,
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(device.source, style: codeStyle),
                Text([device.pool, ?what].join(' · '), style: muted),
                if (profile != null)
                  Text('from profile $profile', style: muted),
              ],
            ),
          ),
          if (profile == null)
            TextButton(
              key: ValueKey('detach:${device.device}'),
              // Until the storage is there, a profile's may look like its own.
              onPressed:
                  widget.online &&
                      storage != null &&
                      !_detaching.contains(device.device)
                  ? () => _detach(device)
                  : null,
              child: _detaching.contains(device.device)
                  ? const SizedBox.square(
                      dimension: Sizes.iconSmall,
                      child: CircularProgressIndicator(
                        strokeWidth: 2,
                        semanticsLabel: 'Detaching',
                      ),
                    )
                  : const Text('Detach'),
            ),
        ],
      ),
    );
  }

  Future<void> _detach(VolumeDevice device) async {
    final instance = widget.instance;
    final sure = await confirm(
      context,
      title: 'Detach ${device.source}?',
      text:
          'Detach ${device.source} from ${instance.name}? '
          'The volume and what is in it stay on the host.',
      action: 'Detach',
    );
    if (!sure || !mounted) return;
    final actions = ref.read(volumeActionsProvider);
    final messenger = ScaffoldMessenger.of(context);
    setState(() => _detaching.add(device.device));
    try {
      await actions.run(
        instance.hostId,
        (storage) => storage.detachVolume(
          host: instance.hostId,
          name: instance.name,
          device: device.device,
        ),
      );
    } on Object catch (error) {
      messenger.showSnackBar(
        SnackBar(
          content: Text(
            "Couldn't detach ${device.source}: ${errorMessage(error)}",
          ),
        ),
      );
    }
    if (!mounted) return;
    setState(() => _detaching.remove(device.device));
    // The event that says so can get lost.
    ref.read(instanceDetailProvider(instance).notifier).refresh();
  }
}
