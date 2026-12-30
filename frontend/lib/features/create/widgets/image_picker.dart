import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/form_fields.dart';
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
            selectedLocal?.name ?? selected?.title ?? '',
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

  /// Of the picked row, or the first one if that isn't shown. With no row at
  /// all it must not be used.
  final _start = FocusNode();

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
    Scrollable.ensureVisible(_start.context!);
  }

  void _toList() {
    _start.requestFocus();
    _showStart();
  }

  @override
  Widget build(BuildContext context) {
    final local = [
      for (final image in widget.local)
        if (image.matches(_query)) image,
    ];
    final server = [
      for (final image in widget.images)
        if (image.matches(_query)) image,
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
    final heading = Theme.of(context).textTheme.titleSmall;
    Widget header(String text) => Padding(
      padding: const EdgeInsets.fromLTRB(Space.lg, Space.md, Space.lg, 0),
      child: Align(
        alignment: Alignment.centerLeft,
        child: Semantics(header: true, child: Text(text, style: heading)),
      ),
    );
    Widget tile(int i) {
      final image = found[i];
      final about = image is LocalImage ? image.description : '';
      return ListTile(
        focusNode: i == start ? _start : null,
        title: Text(switch (image) {
          LocalImage() => image.name,
          LinuxImage() => image.title,
          _ => '',
        }),
        subtitle: about.isEmpty ? null : Text(about),
        selected: i == picked,
        onTap: () => pick(image),
      );
    }

    return SearchDialog(
      name: 'image',
      title: 'Pick an image',
      searchLabel: 'Search images',
      noneFound: 'No image found.',
      onSearch: (text) => setState(() => _query = text),
      // Only when it is clear which one is meant.
      onSubmitted: () {
        if (found.length == 1) pick(found.single);
      },
      onDown: found.isEmpty ? null : _toList,
      rows: [
        if (local.isNotEmpty) header('On this host'),
        for (var i = 0; i < local.length; i++) tile(i),
        // Named only beside the host's own.
        if (server.isNotEmpty && widget.local.isNotEmpty)
          header('Image server'),
        for (var i = local.length; i < found.length; i++) tile(i),
      ],
    );
  }
}
