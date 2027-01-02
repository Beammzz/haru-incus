import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/tokens.dart';
import '../../create/data/create_form.dart' show CreateMode;
import '../../create/data/linux_form.dart' show LinuxImageView;
import '../../create/providers/create_provider.dart' show linuxImagesProvider;
import '../../create/widgets/image_picker.dart';
import '../../create/widgets/rows.dart' show LoadFailed;
import '../../hosts/providers/hosts_provider.dart';
import '../../images/data/image_view.dart';
import '../../images/providers/images_provider.dart';
import '../../projects/providers/projects_provider.dart';
import '../data/instance_view.dart';
import '../data/rebuild_image.dart';
import '../providers/instance_detail_provider.dart';
import '../providers/instances_provider.dart';

/// The image to rebuild from, as the hub takes it.
typedef RebuildFrom = ({String alias, bool local});

/// Asks which image to rebuild [instance] from, and to type its name. Pops with
/// a [RebuildFrom].
class RebuildDialog extends ConsumerStatefulWidget {
  const RebuildDialog(this.instance, {super.key});

  final InstanceSummary instance;

  @override
  ConsumerState<RebuildDialog> createState() => _RebuildDialogState();
}

class _RebuildDialogState extends ConsumerState<RebuildDialog> {
  LinuxImage? _picked;
  LocalImage? _pickedLocal;
  String _typed = '';

  @override
  Widget build(BuildContext context) {
    final InstanceSummary(:ref, :name, :hostId, :inProject, :kind) =
        widget.instance;
    final mode = kind == Kind.vm ? CreateMode.vm : CreateMode.container;
    final detail = this.ref.watch(instanceDetailProvider(ref)).detail;
    final images = this.ref.watch(linuxImagesProvider(hostId));
    final local = this.ref.watch(imagesProvider(hostId));
    final arch = this.ref.watch(hostsByIdProvider)[hostId]?.arch;
    final projects = this.ref.watch(projectsProvider(hostId)).value;
    final separate =
        projects?.any((p) => p.name == inProject && p.separate) ?? false;
    final kept =
        this.ref.watch(
          instancesProvider.select(
            (list) => list.value?.any((i) => i.isKeptFor(ref)),
          ),
        ) ??
        false;

    final fitting = [
      for (final image in images.value ?? const <LinuxImage>[])
        if (image.fits(mode)) image,
    ];
    final picked = _pickedLocal != null || detail == null
        ? null
        : _picked ?? madeFrom(detail, fitting);
    final RebuildFrom? from = switch ((_pickedLocal, picked)) {
      (final image?, _) => (alias: image.fingerprint, local: true),
      (_, final image?) => (alias: rebuildAlias(detail!, image), local: false),
      _ => null,
    };
    final hasCloudInit =
        _pickedLocal?.cloudInit ??
        (from != null && from.alias == picked?.cloudAlias);
    final ready = from != null && _typed.trim() == name;
    void done() => Navigator.pop(context, from);

    final error = Theme.of(context).colorScheme.error;
    return AlertDialog(
      title: Text('Rebuild $name?'),
      // A long name and the keyboard else push the field off a phone.
      scrollable: true,
      content: SizedBox(
        width: Widths.dialog,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: Space.md,
          children: [
            if (images.error case final error? when !images.isLoading)
              LoadFailed(
                "Couldn't read the image list",
                error,
                retryKey: 'retry-images',
                onRetry: () => this.ref.invalidate(linuxImagesProvider(hostId)),
              ),
            if (local.error case final error? when !local.isLoading)
              LoadFailed(
                "Couldn't read the images on this host",
                error,
                retryKey: 'retry-local-images',
                onRetry: () => this.ref.invalidate(imagesProvider(hostId)),
              ),
            ImagePicker(
              key: const ValueKey('rebuild-image'),
              images: images.value,
              local: [
                for (final image in imagesOfProject(
                  local.value ?? const [],
                  inProject,
                  separate: separate,
                ))
                  if (image.runsOn(arch)) image,
              ],
              mode: mode,
              selected: picked,
              selectedLocal: _pickedLocal,
              hint: images.isLoading ? 'Reading the image list…' : null,
              onPicked: (image) => setState(() {
                _picked = image;
                _pickedLocal = null;
              }),
              onPickedLocal: (image) => setState(() => _pickedLocal = image),
            ),
            if (from != null && !hasCloudInit && hasCloudInitSettings(detail!))
              const Text(
                'This image has no cloud-init, so your cloud-init settings '
                "won't run.",
              ),
            Text(
              '$name gets a fresh system from this image. Its settings, '
              'devices, volumes and addresses '
              '${hasCloudInit ? 'stay, and cloud-init runs again.' : 'stay.'}',
            ),
            Text(
              'The new one is made first, then $name is down for a few '
              'seconds. Files outside a volume, and its snapshots, stay in '
              '$name-old, which you can roll back to.',
            ),
            if (kept)
              Text(
                'This deletes the current $name-old and its snapshots.',
                style: TextStyle(color: error),
              ),
            TextField(
              key: const ValueKey('rebuild-name'),
              autocorrect: false,
              enableSuggestions: false,
              decoration: InputDecoration(labelText: 'Type $name to confirm'),
              onChanged: (text) => setState(() => _typed = text),
              onSubmitted: (_) => ready ? done() : null,
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const ValueKey('confirm'),
          onPressed: ready ? done : null,
          child: const Text('Rebuild'),
        ),
      ],
    );
  }
}
