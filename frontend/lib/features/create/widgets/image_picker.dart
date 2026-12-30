import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/form_fields.dart';
import '../../../core/format.dart';
import '../../../core/tag.dart';
import '../../../core/tokens.dart';
import '../../images/data/image_view.dart';
import '../../shell_layout/widgets/search_dialog.dart';
import '../data/create_form.dart';
import '../data/linux_form.dart';

/// A field that opens a searchable list of the images for [mode]: those the
/// host keeps, [local], and those of the image server, [images]. It is off
/// while there is none; [hint] can say why.
class ImagePicker extends StatefulWidget {
  const ImagePicker({
    super.key,
    required this.images,
    required this.local,
    required this.mode,
    required this.selected,
    required this.selectedLocal,
    required this.onPicked,
    required this.onPickedLocal,
    this.hint,
    this.error,
  });

  /// Null while they aren't read.
  final List<LinuxImage>? images;
  final List<LocalImage> local;
  final CreateMode mode;
  final LinuxImage? selected;
  final LocalImage? selectedLocal;
  final ValueChanged<LinuxImage> onPicked;
  final ValueChanged<LocalImage> onPickedLocal;
  final String? hint;
  final String? error;

  @override
  State<ImagePicker> createState() => _ImagePickerState();
}

class _ImagePickerState extends State<ImagePicker> {
  bool _focused = false;

  Future<void> _open(List<LocalImage> local, List<LinuxImage> images) async {
    final picked = await showDialog<Object>(
      context: context,
      builder: (_) =>
          _ImageDialog(local, images, widget.selectedLocal, widget.selected),
    );
    if (!mounted) return;
    switch (picked) {
      case final LocalImage image:
        widget.onPickedLocal(image);
      case final LinuxImage image:
        widget.onPicked(image);
    }
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final ImagePicker(:images, :mode, :selected, :selectedLocal) = widget;
    final fitting = [...?images?.where((image) => image.fits(mode))];
    final local = [...widget.local.where((image) => image.fits(mode))];
    final on = fitting.isNotEmpty || local.isNotEmpty;
    final hint = images != null && !on
        ? 'No image fits this host and type.'
        : widget.hint;
    return Semantics(
      container: true,
      button: true,
      enabled: on,
      child: InkWell(
        borderRadius: BorderRadius.circular(Corner.sm),
        onTap: on ? () => _open(local, fitting) : null,
        onFocusChange: (focused) => setState(() => _focused = focused),
        child: InputDecorator(
          isFocused: _focused,
          isEmpty: selected == null && selectedLocal == null,
          // An error would hide the hint, and nothing can be picked anyway.
          decoration: fieldDecoration('Image', on ? widget.error : null)
              .copyWith(
                enabled: on,
                helperText: hint,
                helperMaxLines: 2,
                suffixIcon: const Icon(Icons.search),
              ),
          child: Text(
            selectedLocal?.label ?? selected?.title ?? '',
            overflow: TextOverflow.ellipsis,
            style: theme.textTheme.bodyLarge?.copyWith(
              color: on ? null : theme.disabledColor,
            ),
          ),
        ),
      ),
    );
  }
}

enum _ImageOrigin { all, local, remote }

/// Pops with the picked image.
class _ImageDialog extends StatefulWidget {
  const _ImageDialog(
    this.local,
    this.images,
    this.selectedLocal,
    this.selected,
  );

  final List<LocalImage> local;
  final List<LinuxImage> images;
  final LocalImage? selectedLocal;
  final LinuxImage? selected;

  @override
  State<_ImageDialog> createState() => _ImageDialogState();
}

class _ImageDialogState extends State<_ImageDialog> {
  String _query = '';
  _ImageOrigin _origin = _ImageOrigin.all;
  String? _os;
  bool _cloudInitOnly = false;

  /// Of the picked row, or the first one if that isn't shown. With no row at
  /// all it must not be used.
  final _start = FocusNode();

  late final List<String> _distributions = () {
    final seen = <String>{for (final image in widget.images) image.os}.toList()
      ..sort();
    return seen;
  }();

  late final bool _hasCloudInit =
      widget.local.any((i) => i.cloudInit) ||
      widget.images.any((i) => i.cloudAlias != null);

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) => _showStart());
  }

  @override
  void dispose() {
    _start.dispose();
    super.dispose();
  }

  void _showStart() {
    final context = _start.context;
    if (context != null) Scrollable.ensureVisible(context);
  }

  void _toList() {
    _start.requestFocus();
    _showStart();
  }

  bool _matchesLocal(LocalImage image) {
    if (_origin == _ImageOrigin.remote) return false;
    if (_cloudInitOnly && !image.cloudInit) return false;
    if (_os case final os?) {
      final needle = os.toLowerCase();
      final text = '${image.label} ${image.description}'.toLowerCase();
      if (!text.contains(needle)) return false;
    }
    return image.matches(_query);
  }

  bool _matchesServer(LinuxImage image) {
    if (_origin == _ImageOrigin.local) return false;
    if (_cloudInitOnly && image.cloudAlias == null) return false;
    if (_os != null && image.os != _os) return false;
    return image.matches(_query);
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final compact = MediaQuery.sizeOf(context).width < Widths.dialogWide;

    final local = [
      for (final image in widget.local)
        if (_matchesLocal(image)) image,
    ];
    final server = [
      for (final image in widget.images)
        if (_matchesServer(image)) image,
    ];
    final found = <Object>[...local, ...server];
    final picked = found.indexWhere(
      (image) => switch (image) {
        LocalImage() => image.fingerprint == widget.selectedLocal?.fingerprint,
        LinuxImage() => image.alias == widget.selected?.alias,
        _ => false,
      },
    );
    final start = picked < 0 ? 0 : picked;
    void pick(Object image) => Navigator.pop(context, image);

    final heading = theme.textTheme.titleSmall;
    final muted = theme.textTheme.bodySmall?.copyWith(
      color: scheme.onSurfaceVariant,
    );
    final monoMuted = codeStyle.copyWith(color: scheme.onSurfaceVariant);

    Widget header(String text, int count) => Padding(
      padding: const EdgeInsets.fromLTRB(
        Space.lg,
        Space.md,
        Space.lg,
        Space.xs,
      ),
      child: Row(
        spacing: Space.sm,
        children: [
          Semantics(header: true, child: Text(text, style: heading)),
          Text('$count', style: muted),
        ],
      ),
    );

    Widget buildTags(List<Widget> tags, {bool selected = false}) => Wrap(
      spacing: Space.xs,
      runSpacing: Space.xs,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        ...tags,
        if (selected && !compact)
          Icon(Icons.check, size: Sizes.iconSmall, color: scheme.primary),
      ],
    );

    Widget localSubtitle(LocalImage image, List<Widget> tags) {
      final hasAliases = image.aliases.isNotEmpty;
      final desc = image.description.trim();
      final meta = <String>[
        if (image.architecture.isNotEmpty) image.architecture,
        if (image.size > 0) formatBytes(image.size),
        if (image.createdAt case final created?) formatDay(created),
      ];
      final showHash = image.label != image.shortFingerprint;
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: Space.xs,
        children: [
          if (hasAliases && desc.isNotEmpty)
            Text(desc, maxLines: 1, overflow: TextOverflow.ellipsis),
          Wrap(
            spacing: Space.sm,
            runSpacing: Space.xs,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              if (meta.isNotEmpty) Text(meta.join(' · '), style: muted),
              if (showHash) Text(image.shortFingerprint, style: monoMuted),
            ],
          ),
          if (compact && tags.isNotEmpty) buildTags(tags),
        ],
      );
    }

    Widget serverSubtitle(LinuxImage image, List<Widget> tags) {
      final kind = switch ((image.container, image.vm)) {
        (true, true) => 'Container & VM',
        (true, false) => 'Container',
        (false, true) => 'VM',
        _ => '',
      };
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: Space.xs,
        children: [
          Wrap(
            spacing: Space.sm,
            runSpacing: Space.xs,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(image.alias, style: monoMuted),
              if (kind.isNotEmpty) Text(kind, style: muted),
            ],
          ),
          if (compact && tags.isNotEmpty) buildTags(tags),
        ],
      );
    }

    Widget tile(int i) {
      final image = found[i];
      final selected = i == picked;
      final List<Widget> tags;
      final String titleText;
      final Widget subtitle;

      switch (image) {
        case final LocalImage img:
          titleText = img.label;
          tags = [
            if (img.cloudInit) const Tag('Cloud-init', tone: TagTone.accent),
            Tag(img.cached ? 'Cached' : 'Local'),
          ];
          subtitle = localSubtitle(img, tags);
        case final LinuxImage img:
          titleText = img.title;
          tags = [
            if (img.variant != 'default') Tag(img.variant),
            if (img.cloudAlias != null)
              const Tag('Cloud-init', tone: TagTone.accent),
          ];
          subtitle = serverSubtitle(img, tags);
        default:
          titleText = '';
          tags = const [];
          subtitle = const SizedBox.shrink();
      }

      return ListTile(
        focusNode: i == start ? _start : null,
        title: Text(titleText, maxLines: 2, overflow: TextOverflow.ellipsis),
        subtitle: subtitle,
        trailing: !compact && (tags.isNotEmpty || selected)
            ? buildTags(tags, selected: selected)
            : null,
        selected: selected,
        selectedTileColor: scheme.surfaceContainerHighest,
        onTap: () => pick(image),
      );
    }

    final showOrigin = widget.local.isNotEmpty && widget.images.isNotEmpty;
    final showOs = _distributions.length > 1;
    final hasActiveFilters =
        _origin != _ImageOrigin.all || _os != null || _cloudInitOnly;

    final filters = (showOrigin || showOs || _hasCloudInit)
        ? Wrap(
            spacing: Space.sm,
            runSpacing: Space.xs,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              if (showOrigin)
                SegmentedButton<_ImageOrigin>(
                  key: const ValueKey('image-filter-origin'),
                  showSelectedIcon: false,
                  segments: const [
                    ButtonSegment(value: _ImageOrigin.all, label: Text('All')),
                    ButtonSegment(
                      value: _ImageOrigin.local,
                      label: Text('Local'),
                    ),
                    ButtonSegment(
                      value: _ImageOrigin.remote,
                      label: Text('Remote'),
                    ),
                  ],
                  selected: {_origin},
                  onSelectionChanged: (v) => setState(() => _origin = v.single),
                ),
              if (showOs)
                ConstrainedBox(
                  constraints: const BoxConstraints(
                    maxWidth: Widths.dialog / 2,
                  ),
                  child: DropdownButtonHideUnderline(
                    child: DecoratedBox(
                      decoration: BoxDecoration(
                        border: Border.all(color: scheme.outlineVariant),
                        borderRadius: BorderRadius.circular(Corner.md),
                      ),
                      child: Padding(
                        padding: const EdgeInsets.symmetric(
                          horizontal: Space.sm,
                        ),
                        child: DropdownButton<String?>(
                          key: const ValueKey('image-filter-os'),
                          value: _os,
                          isDense: true,
                          isExpanded: true,
                          hint: const Text(
                            'All distributions',
                            overflow: TextOverflow.ellipsis,
                          ),
                          items: [
                            const DropdownMenuItem<String?>(
                              value: null,
                              child: Text(
                                'All distributions',
                                overflow: TextOverflow.ellipsis,
                              ),
                            ),
                            for (final os in _distributions)
                              DropdownMenuItem<String?>(
                                value: os,
                                child: Text(
                                  os,
                                  overflow: TextOverflow.ellipsis,
                                ),
                              ),
                          ],
                          onChanged: (value) => setState(() => _os = value),
                        ),
                      ),
                    ),
                  ),
                ),
              if (_hasCloudInit)
                FilterChip(
                  key: const ValueKey('image-filter-cloud-init'),
                  label: const Text('Cloud-init'),
                  selected: _cloudInitOnly,
                  onSelected: (v) => setState(() => _cloudInitOnly = v),
                ),
              if (hasActiveFilters)
                TextButton(
                  key: const ValueKey('image-filter-reset'),
                  onPressed: () => setState(() {
                    _origin = _ImageOrigin.all;
                    _os = null;
                    _cloudInitOnly = false;
                  }),
                  child: const Text('Reset'),
                ),
            ],
          )
        : null;

    return SearchDialog(
      name: 'image',
      title: 'Pick an image',
      countText: found.length == 1 ? '1 image' : '${found.length} images',
      showHeader: true,
      filters: filters,
      width: 820,
      height: 680,
      searchLabel: 'Search images',
      noneFound: 'No image found.',
      onSearch: (text) => setState(() => _query = text),
      // Only when it is clear which one is meant.
      onSubmitted: () {
        if (found.length == 1) pick(found.single);
      },
      onDown: found.isEmpty ? null : _toList,
      rows: [
        if (local.isNotEmpty) header('On this host', local.length),
        for (var i = 0; i < local.length; i++) tile(i),
        // Named only beside the host's own.
        if (server.isNotEmpty && widget.local.isNotEmpty)
          header('Image server', server.length),
        for (var i = local.length; i < found.length; i++) tile(i),
      ],
    );
  }
}
