import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart';
import '../../../../core/api.dart';
import '../../../../core/app_messenger.dart';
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
  String? profile,
});

/// The volumes among the devices, profiles' included: not the root disk, a
/// folder of the host or another device.
List<VolumeDevice> volumeDevices(InstanceDetail detail) => [
  for (final d in detail.devices)
    if ({for (final e in d.props) e.key: e.value}
        case {'type': 'disk', 'pool': final pool, 'source': final source} &&
            final props
        when pool.isNotEmpty && source.isNotEmpty && props['path'] != '/')
      (
        device: d.name,
        pool: pool,
        source: source,
        path: props['path'],
        profile: d.profile,
      ),
];

/// The volumes and ISOs an instance has, each with Detach (an ISO: Eject), or
/// the profile it is from.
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
        for (final device in devices) _row(device, storage?.value),
      ],
    );
  }

  Widget _row(VolumeDevice device, HostStorage? storage) {
    final volume = storage?.volumes
        .where((v) => v.pool == device.pool && v.name == device.source)
        .firstOrNull;
    final profile = device.profile;
    final iso = volume?.kind == StoredKind.iso;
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
              onPressed: widget.online && !_detaching.contains(device.device)
                  ? () => _detach(device, iso: iso)
                  : null,
              child: _detaching.contains(device.device)
                  ? SizedBox.square(
                      dimension: Sizes.iconSmall,
                      child: CircularProgressIndicator(
                        strokeWidth: 2,
                        semanticsLabel: iso ? 'Ejecting' : 'Detaching',
                      ),
                    )
                  : Text(iso ? 'Eject' : 'Detach'),
            ),
        ],
      ),
    );
  }

  Future<void> _detach(VolumeDevice device, {required bool iso}) async {
    final instance = widget.instance;
    await detachAsking(
      context,
      ref,
      instance: instance,
      device: device.device,
      source: device.source,
      iso: iso,
      running: widget.detail.summary.isRunning,
      // The name may stand for something else by now, or for nothing.
      unchanged: () {
        final now = mounted
            ? volumeDevices(widget.detail)
                  .where((d) => d.device == device.device)
                  .firstOrNull
            : null;
        return now?.pool == device.pool && now?.source == device.source;
      },
      onStart: () => setState(() => _detaching.add(device.device)),
      onEnd: () {
        if (!mounted) return;
        setState(() => _detaching.remove(device.device));
        // The event that says so can get lost.
        ref.read(instanceDetailProvider(instance).notifier).refresh();
      },
    );
  }
}

/// Asks, then detaches the volume [source] that is the [device] of [instance]
/// (an [iso] is ejected). Nothing is sent if it isn't [unchanged] by then.
/// [onStart] runs when it is sent, [onEnd] when its job is over.
Future<void> detachAsking(
  BuildContext context,
  WidgetRef ref, {
  required InstanceRef instance,
  required String device,
  required String source,
  required bool iso,
  required bool running,
  required bool Function() unchanged,
  required VoidCallback onStart,
  required VoidCallback onEnd,
}) async {
  final messenger = ScaffoldMessenger.of(context);
  final say = failureSayer(context);
  final verb = iso ? 'Eject' : 'Detach';
  final sure = await confirm(
    context,
    title: '$verb $source?',
    text:
        '$verb $source from ${instance.name}? '
        '${iso ? 'The ISO stays' : 'The volume and what is in it stay'} '
        'on the host.',
    action: verb,
  );
  if (!sure) return;
  if (!unchanged()) {
    messenger.showSnackBar(
      SnackBar(
        content: Text(
          '$source changed meanwhile, so it was not '
          '${iso ? 'ejected' : 'detached'}.',
        ),
      ),
    );
    return;
  }
  // The caller's `ref` is still there: `unchanged` says so.
  final actions = ref.read(volumeActionsProvider);
  onStart();
  try {
    await actions.run(
      instance.hostId,
      (storage) => storage.detachVolume(
        host: instance.hostId,
        project: instance.queryProject,
        name: instance.name,
        device: device,
      ),
    );
  } on Object catch (error) {
    final why = iso
        ? ejectError(error, instance: instance.name, running: running)
        : errorMessage(error);
    say("Couldn't ${verb.toLowerCase()} $source: $why");
  }
  onEnd();
}
