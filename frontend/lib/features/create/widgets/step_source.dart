import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/form_fields.dart';
import '../../../core/section.dart';
import '../../../core/tag.dart';
import '../../../core/tokens.dart';
import '../../images/providers/images_provider.dart';
import '../../instances/data/instance_view.dart';
import '../data/create_form.dart';
import '../data/iso_form.dart';
import '../data/linux_form.dart';
import '../providers/create_provider.dart';
import 'image_picker.dart';
import 'iso_fields.dart';
import 'rows.dart';

/// Step 2: what the instance is made from — OCI registry/image/tag/entrypoint,
/// Linux container image, or VM image / ISO installer.
class StepSource extends ConsumerStatefulWidget {
  const StepSource({
    super.key,
    required this.mode,
    required this.form,
    required this.linux,
    required this.iso,
    required this.host,
    required this.where,
    required this.registries,
    required this.images,
    required this.local,
    required this.storage,
    required this.errors,
    required this.onPickSource,
    required this.onChanged,
  });

  final CreateMode mode;
  final CreateForm form;
  final LinuxForm linux;
  final IsoForm iso;
  final HostSummary? host;
  final ProjectRef? where;
  final AsyncValue<List<Registry>> registries;
  final AsyncValue<List<LinuxImage>>? images;
  final AsyncValue<List<LocalImage>>? local;
  final AsyncValue<HostStorage>? storage;
  final Map<String, String> errors;
  final ValueChanged<bool> onPickSource;
  final VoidCallback onChanged;

  @override
  ConsumerState<StepSource> createState() => _StepSourceState();
}

class _StepSourceState extends ConsumerState<StepSource> {
  // Controlled so pasting `ghcr.io/owner/app:1.2` splits cleanly into fields.
  late final _image = TextEditingController(text: widget.form.image);
  late final _tag = TextEditingController(text: widget.form.tag);

  @override
  void didUpdateWidget(StepSource oldWidget) {
    super.didUpdateWidget(oldWidget);
    _syncOci();
  }

  @override
  void dispose() {
    _image.dispose();
    _tag.dispose();
    super.dispose();
  }

  void _syncOci() {
    final CreateForm(:image, :tag) = widget.form;
    if (_image.text != image) {
      _image.value = TextEditingValue(
        text: image,
        selection: TextSelection.collapsed(offset: image.length),
      );
    }
    if (_tag.text != tag) _tag.text = tag;
  }

  void _imageChanged(String text) {
    final form = widget.form;
    final pasted = (text.length - form.image.length).abs() != 1;
    form.image = text;
    if (pasted) {
      final known = widget.registries.value ?? const [];
      form.splitImage(known.map((r) => r.name));
      _syncOci();
    }
    widget.onChanged();
  }

  @override
  Widget build(BuildContext context) {
    return switch (widget.mode) {
      CreateMode.oci => _oci(context),
      CreateMode.container => _linuxImage(context),
      CreateMode.vm => Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: Space.lg,
        children: [
          Section(
            title: 'Install method',
            children: [
              Align(
                alignment: Alignment.centerLeft,
                child: SegmentedButton<bool>(
                  key: const ValueKey('source'),
                  showSelectedIcon: false,
                  segments: const [
                    ButtonSegment(value: false, label: Text('Image')),
                    ButtonSegment(value: true, label: Text('ISO')),
                  ],
                  selected: {widget.iso.picked},
                  onSelectionChanged: (picked) =>
                      widget.onPickSource(picked.single),
                ),
              ),
            ],
          ),
          if (widget.iso.picked) _vmIso(context) else _linuxImage(context),
        ],
      ),
    };
  }

  Widget _oci(BuildContext context) {
    final StepSource(:form, :registries, :errors, :onChanged) = widget;
    final known = registries.value ?? const <Registry>[];
    return Section(
      title: 'App image',
      children: [
        if (registries.error case final error?)
          LoadFailed(
            "Couldn't load registries",
            error,
            retryKey: 'retry-registries',
            onRetry: () => ref.invalidate(registriesProvider),
          ),
        DropdownButtonFormField<String>(
          key: const ValueKey('registry'),
          initialValue: known.any((r) => r.name == form.registry)
              ? form.registry
              : null,
          isExpanded: true,
          decoration: fieldDecoration('Registry', errors['registry']),
          items: [
            for (final r in known)
              DropdownMenuItem(value: r.name, child: Text(r.name)),
          ],
          onChanged: (registry) {
            form.registry = registry;
            onChanged();
          },
        ),
        LayoutBuilder(
          builder: (context, box) {
            final imageField = TextFormField(
              key: const ValueKey('image'),
              controller: _image,
              decoration: fieldDecoration('Image', errors['image']).copyWith(
                helperText: 'Paste a full reference like ghcr.io/owner/app:1.2 to fill all three.',
                helperMaxLines: 2,
              ),
              autocorrect: false,
              enableSuggestions: false,
              onChanged: _imageChanged,
            );
            final tagField = TextFormField(
              key: const ValueKey('tag'),
              controller: _tag,
              decoration: fieldDecoration('Tag', errors['tag']),
              autocorrect: false,
              enableSuggestions: false,
              onChanged: (text) {
                form.tag = text;
                onChanged();
              },
            );
            if (box.maxWidth >= Widths.dialogWide) {
              return Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: Space.md,
                children: [
                  Expanded(flex: 3, child: imageField),
                  Expanded(flex: 1, child: tagField),
                ],
              );
            }
            return Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: Space.md,
              children: [imageField, tagField],
            );
          },
        ),
        TextFormField(
          key: const ValueKey('entrypoint'),
          initialValue: form.entrypoint,
          decoration: fieldDecoration(
            'Entrypoint (optional)',
            errors['entrypoint'],
          ),
          minLines: 1,
          maxLines: null,
          inputFormatters: const [NoEnter()],
          autocorrect: false,
          enableSuggestions: false,
          onChanged: (text) {
            form.entrypoint = text;
            onChanged();
          },
        ),
      ],
    );
  }

  Widget _linuxImage(BuildContext context) {
    final StepSource(
      :mode,
      :linux,
      :where,
      :images,
      :local,
      :errors,
      :onChanged,
    ) = widget;
    final reading = images?.isLoading ?? false;
    final picked = linux.image;
    final pickedLocal = linux.local;
    return Section(
      title: mode == CreateMode.vm ? 'VM image' : 'Linux image',
      children: [
        if (images?.error case final error? when !reading)
          LoadFailed(
            "Couldn't read the image list",
            error,
            retryKey: 'retry-images',
            onRetry: () => ref.invalidate(linuxImagesProvider(where!.hostId)),
          ),
        if (local?.error case final error?
            when !local!.isLoading && errorCode(error) != 'hub_too_old')
          LoadFailed(
            "Couldn't read the images on this host",
            error,
            retryKey: 'retry-local-images',
            onRetry: () => ref.invalidate(imagesProvider(where!.hostId)),
          ),
        ImagePicker(
          key: const ValueKey('linux-image'),
          images: images?.value,
          local: local?.value ?? const [],
          mode: mode,
          selected: picked,
          selectedLocal: pickedLocal,
          hint: where == null
              ? 'Pick a host first.'
              : reading
              ? 'Reading the image list…'
              : null,
          error: errors['image'],
          onPicked: (image) {
            linux.image = image;
            onChanged();
          },
          onPickedLocal: (image) {
            linux.local = image;
            onChanged();
          },
        ),
        if (picked != null || pickedLocal != null)
          Wrap(
            spacing: Space.sm,
            runSpacing: Space.xs,
            children: [
              Tag(pickedLocal != null ? 'On this host' : 'Image server'),
              if (pickedLocal != null)
                Tag(
                  pickedLocal.cloudInit
                      ? 'Cloud-init ready'
                      : 'Cloud-init not reported',
                )
              else if (picked != null)
                Tag(
                  picked.cloudAlias != null
                      ? 'Cloud-init available'
                      : 'No cloud-init variant',
                ),
            ],
          ),
      ],
    );
  }

  Widget _vmIso(BuildContext context) {
    final StepSource(:iso, :host, :storage, :errors, :onChanged) = widget;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Space.lg,
      children: [
        Section(
          title: 'Installer ISO',
          children: [
            IsoPicker(
              form: iso,
              host: host,
              storage: storage,
              error: errors['iso'],
              onChanged: onChanged,
            ),
          ],
        ),
        Section(
          title: 'Installer options',
          children: [
            IsoOptions(
              form: iso,
              host: host,
              storage: storage?.value,
              onChanged: onChanged,
            ),
          ],
        ),
      ],
    );
  }
}
