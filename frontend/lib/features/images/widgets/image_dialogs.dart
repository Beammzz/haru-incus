import 'dart:async';

import 'package:flutter/foundation.dart' show listEquals;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/app_messenger.dart';
import '../../../core/confirm.dart';
import '../../../core/form_fields.dart';
import '../../../core/reauth.dart';
import '../../../core/tokens.dart';
import '../../files/data/device_files.dart';
import '../../files/widgets/transfer_dialog.dart';
import '../../shell_layout/widgets/host_list_page.dart';
import '../../storage/providers/volume_actions.dart';
import '../../storage/widgets/job_dialog.dart';
import '../data/image_view.dart';
import '../providers/images_provider.dart';

/// What can be done with an image.
class ImageMenu extends ConsumerWidget {
  const ImageMenu({super.key, required this.host, required this.image});

  final HostSummary host;
  final LocalImage image;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    void show(Widget dialog) =>
        unawaited(showDialog<void>(context: context, builder: (_) => dialog));
    return PopupMenuButton<VoidCallback>(
      key: ValueKey(
        'more-image:${host.id}/${image.project}/${image.fingerprint}',
      ),
      tooltip: 'Actions for ${image.name}',
      // Over the sidebar too: a press there closes it.
      useRootNavigator: true,
      onSelected: (run) => run(),
      itemBuilder: (_) => [
        // The OCI form makes those of app images.
        if (!image.oci)
          rowAction(
            context,
            'create-image',
            'Create instance',
            () => context.go(createFromImagePath(host.id, image)),
            off: image.runsOn(host.arch)
                ? null
                : 'It is for ${image.architecture}, ${host.name} is '
                      '${host.arch ?? 'unknown'}.',
          ),
        rowAction(
          context,
          'edit-image',
          'Edit',
          () => show(EditImageDialog(host: host, image: image)),
        ),
        rowAction(
          context,
          'download-image',
          'Download',
          () => show(ImageFilesDialog(host: host, image: image)),
        ),
        rowAction(
          context,
          'delete-image',
          'Delete',
          () => _delete(context, ref),
        ),
      ],
    );
  }

  Future<void> _delete(BuildContext context, WidgetRef ref) async {
    // This menu may be gone before the job ends.
    final actions = ref.read(volumeActionsProvider);
    final api = ref.read(apiProvider).images;
    final say = failureSayer(context);
    final name = image.name;
    final sure = await confirm(
      context,
      title: 'Delete $name?',
      text:
          'Delete $name from ${host.name}? Instances made from it are not '
          'touched.'
          '${image.cached ? ' It is downloaded again when needed.' : ''}',
      action: 'Delete',
    );
    if (!sure) return;
    try {
      await actions.run(
        host.id,
        (_) => api.deleteLocalImage(
          host: host.id,
          fingerprint: image.fingerprint,
          project: image.queryProject,
        ),
      );
    } on Object catch (error) {
      say("Couldn't delete $name: ${errorMessage(error)}");
    }
  }
}

/// The names and the description of an image.
class EditImageDialog extends ConsumerStatefulWidget {
  const EditImageDialog({super.key, required this.host, required this.image});

  final HostSummary host;
  final LocalImage image;

  @override
  ConsumerState<EditImageDialog> createState() => _EditImageDialogState();
}

class _EditImageDialogState extends ConsumerState<EditImageDialog> {
  /// Those it has that stay.
  late final _kept = [...widget.image.aliases];
  String _alias = '';
  late String _description = widget.image.description;

  @override
  Widget build(BuildContext context) {
    final EditImageDialog(:host, :image) = widget;
    final added = _alias.trim();
    // One that it has may be anything.
    final error = added.isEmpty || image.aliases.contains(added)
        ? null
        : aliasError(added);
    final description = _description == image.description
        ? image.description
        : _description.trim();
    // The names it has once [now] is saved: what was removed or added here,
    // on top of what it has by then.
    List<String> names(LocalImage now) {
      final aliases = [
        for (final alias in now.aliases)
          if (_kept.contains(alias) || !image.aliases.contains(alias)) alias,
      ];
      if (added.isNotEmpty && !aliases.contains(added)) aliases.add(added);
      return aliases;
    }

    final aliases = names(image);
    final changed =
        !listEquals(aliases, image.aliases) || description != image.description;
    return JobDialog(
      title: 'Edit ${image.name}',
      action: 'Save',
      hostId: host.id,
      ready: changed && error == null,
      start: () {
        final api = ref.read(apiProvider).images;
        // The list follows the host, so someone else's change is in it.
        final now =
            ref
                .read(imagesProvider(host.id))
                .value
                ?.where(
                  (it) =>
                      it.fingerprint == image.fingerprint &&
                      it.queryProject == image.queryProject,
                )
                .firstOrNull ??
            image;
        final body = UpdateLocalImage(
          aliases: names(now),
          description: description == image.description
              ? now.description
              : description,
        );
        return (_) => api.updateLocalImage(
          host: host.id,
          fingerprint: image.fingerprint,
          project: image.queryProject,
          body: body,
        );
      },
      children: (enabled) => [
        if (image.cached)
          const Text(
            'Incus removes cached images after a while, named or not.',
          ),
        for (final alias in _kept)
          Row(
            spacing: Space.sm,
            children: [
              Expanded(child: Text(alias, style: codeStyle)),
              IconButton(
                key: ValueKey('remove-alias:$alias'),
                tooltip: 'Remove $alias',
                icon: const Icon(Icons.close),
                onPressed: enabled
                    ? () => setState(() => _kept.remove(alias))
                    : null,
              ),
            ],
          ),
        TextFormField(
          key: const ValueKey('image-alias'),
          enabled: enabled,
          autocorrect: false,
          enableSuggestions: false,
          decoration: fieldDecoration('New name', error),
          onChanged: (text) => setState(() => _alias = text),
        ),
        TextFormField(
          key: const ValueKey('image-description'),
          initialValue: _description,
          enabled: enabled,
          decoration: fieldDecoration('Description', null),
          onChanged: (text) => setState(() => _description = text),
        ),
      ],
    );
  }
}

/// The files of an image, one or two, each to be downloaded. Listing them and
/// downloading both want a fresh code.
class ImageFilesDialog extends ConsumerStatefulWidget {
  const ImageFilesDialog({super.key, required this.host, required this.image});

  final HostSummary host;
  final LocalImage image;

  @override
  ConsumerState<ImageFilesDialog> createState() => _ImageFilesDialogState();
}

class _ImageFilesDialogState extends ConsumerState<ImageFilesDialog> {
  static const _reason = 'An image is a whole disk, passwords too.';

  List<ImageFile>? _files;

  /// Why the list, or the last download, failed.
  String? _problem;
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    // The code's dialog can't open while this one is being built.
    WidgetsBinding.instance.addPostFrameCallback((_) => _list());
  }

  Future<void> _list() async {
    if (!mounted) return;
    final api = ref.read(apiProvider).images;
    final route = ModalRoute.of(context)!;
    final navigator = Navigator.of(context);
    var files = const <ImageFile>[];
    try {
      final done = await withFreshCode(context, ref, () async {
        final list = await api.listLocalImageFiles(
          host: widget.host.id,
          fingerprint: widget.image.fingerprint,
          project: widget.image.queryProject,
        );
        files = list.files;
      }, reason: _reason);
      if (!mounted) return;
      if (!done) {
        if (route.isCurrent) navigator.pop();
        return;
      }
      setState(() => _files = files);
    } on Object catch (error) {
      if (mounted) _say(error);
    }
  }

  void _say(Object error) => setState(
    () => _problem =
        "Couldn't download ${widget.image.name}: ${errorMessage(error)}",
  );

  Future<void> _save(ImageFile file) async {
    if (_busy) return;
    final device = ref.read(deviceFilesProvider);
    final project = widget.image.queryProject;
    final endpoint =
        '/api/v1/hosts/${Uri.encodeComponent(widget.host.id)}/local-images/'
        '${widget.image.fingerprint}/files/${Uri.encodeComponent(file.part)}'
        '${project == null ? '' : '?project=${Uri.encodeQueryComponent(project)}'}';
    setState(() {
      _busy = true;
      _problem = null;
    });
    try {
      await withFreshCode(context, ref, () async {
        final transfer = await device.save(endpoint, file.name);
        if (transfer == null || !mounted) return;
        await runTransfer(context, 'Downloading ${file.name}', transfer);
      }, reason: _reason);
    } on Object catch (error) {
      if (mounted) _say(error);
    }
    if (mounted) setState(() => _busy = false);
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final files = _files;
    return AlertDialog(
      title: Text('Download ${widget.image.name}'),
      scrollable: true,
      content: SizedBox(
        width: Widths.dialog,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: Space.md,
          children: [
            for (final file in files ?? const <ImageFile>[])
              Row(
                spacing: Space.sm,
                children: [
                  Expanded(child: Text(file.name, style: codeStyle)),
                  OutlinedButton(
                    key: ValueKey('download-part:${file.part}'),
                    onPressed: _busy ? null : () => _save(file),
                    child: const Text('Download'),
                  ),
                ],
              ),
            if (files != null && files.length > 1)
              Text(
                'To upload them again, pick Two files: the metadata first, '
                'then the other one.',
                style: TextStyle(color: theme.colorScheme.onSurfaceVariant),
              ),
            if (_problem case final problem?)
              Semantics(
                liveRegion: true,
                child: Text(
                  problem,
                  style: TextStyle(color: theme.colorScheme.error),
                ),
              ),
            if (files == null && _problem == null)
              const LinearProgressIndicator(),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('Close'),
        ),
      ],
    );
  }
}
