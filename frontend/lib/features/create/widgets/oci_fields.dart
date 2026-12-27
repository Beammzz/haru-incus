import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/form_fields.dart';
import '../../../core/tokens.dart';
import '../data/create_form.dart';
import '../providers/create_provider.dart';
import 'compute_fields.dart';
import 'env_fields.dart';
import 'port_fields.dart';
import 'rows.dart';
import 'volume_fields.dart';

const _limitHint = "Empty: the profile's limit, if it has one";

/// The fields of an OCI container. [options] is null without a host.
class OciFields extends ConsumerStatefulWidget {
  const OciFields({
    super.key,
    required this.form,
    required this.registries,
    required this.options,
    required this.errors,
    required this.onChanged,
  });

  final CreateForm form;
  final AsyncValue<List<Registry>> registries;
  final AsyncValue<HostOptions>? options;
  final Map<String, String> errors;
  final VoidCallback onChanged;

  @override
  ConsumerState<OciFields> createState() => _OciFieldsState();
}

class _OciFieldsState extends ConsumerState<OciFields> {
  // Controlled, because a pasted reference rewrites them.
  late final _image = TextEditingController(text: widget.form.image);
  late final _tag = TextEditingController(text: widget.form.tag);

  @override
  void didUpdateWidget(OciFields oldWidget) {
    super.didUpdateWidget(oldWidget);
    // Create splits a typed reference in the form.
    _showForm();
  }

  @override
  void dispose() {
    _image.dispose();
    _tag.dispose();
    super.dispose();
  }

  void _showForm() {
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
    // Not one character typed or erased: a paste.
    final pasted = (text.length - form.image.length).abs() != 1;
    form.image = text;
    if (pasted) {
      final known = widget.registries.value ?? const [];
      form.splitImage(known.map((r) => r.name));
      _showForm();
    }
    widget.onChanged();
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final OciFields(:form, :registries, :options, :errors, :onChanged) = widget;
    final known = registries.value ?? const <Registry>[];
    const gap = SizedBox(height: Space.lg);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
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
        gap,
        TextFormField(
          key: const ValueKey('image'),
          controller: _image,
          decoration: fieldDecoration('Image', errors['image']),
          autocorrect: false,
          enableSuggestions: false,
          onChanged: _imageChanged,
        ),
        gap,
        TextFormField(
          key: const ValueKey('tag'),
          controller: _tag,
          decoration: fieldDecoration('Tag', errors['tag']),
          autocorrect: false,
          enableSuggestions: false,
          onChanged: (text) {
            form.tag = text;
            onChanged();
          },
        ),
        const SizedBox(height: Space.xl),
        ComputeFields(
          limits: form,
          errors: errors,
          cpuHint: _limitHint,
          memoryHint: _limitHint,
          onChanged: onChanged,
        ),
        gap,
        EnvFields(rows: form.env, errors: errors, onChanged: onChanged),
        gap,
        PortFields(rows: form.ports, errors: errors, onChanged: onChanged),
        gap,
        if (options?.error case final error?)
          LoadFailed(
            "Couldn't read the host's volumes",
            error,
            retryKey: 'retry-options',
            onRetry: () => ref.invalidate(hostOptionsProvider(form.where!)),
          ),
        VolumeFields(
          rows: form.volumes,
          options: options?.value,
          errors: errors,
          onChanged: onChanged,
        ),
        Text(
          "Data outside a volume doesn't move to the new version when you "
          'update.',
          style: theme.textTheme.bodySmall?.copyWith(
            color: theme.colorScheme.onSurfaceVariant,
          ),
        ),
        const SizedBox(height: Space.xl),
        TextFormField(
          key: const ValueKey('entrypoint'),
          initialValue: form.entrypoint,
          decoration: fieldDecoration(
            'Entrypoint (optional)',
            errors['entrypoint'],
          ),
          // As the env values: line breaks stay, and are refused.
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
}
