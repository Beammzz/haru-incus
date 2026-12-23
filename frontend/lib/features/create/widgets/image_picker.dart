import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/form_fields.dart';
import '../../shell_layout/widgets/shell_layout.dart' show isWide;
import '../data/create_form.dart';
import '../data/linux_form.dart';

/// A field that opens a searchable list of the [images] for [mode]. It is off
/// while they are null; [hint] can say why.
class ImagePicker extends StatefulWidget {
  const ImagePicker({
    super.key,
    required this.images,
    required this.mode,
    required this.selected,
    required this.onPicked,
    this.hint,
    this.error,
  });

  final List<LinuxImage>? images;
  final CreateMode mode;
  final LinuxImage? selected;
  final ValueChanged<LinuxImage> onPicked;
  final String? hint;
  final String? error;

  @override
  State<ImagePicker> createState() => _ImagePickerState();
}

class _ImagePickerState extends State<ImagePicker> {
  bool _focused = false;

  Future<void> _open(List<LinuxImage> images) async {
    final image = await showDialog<LinuxImage>(
      context: context,
      builder: (_) => _ImageDialog(images, widget.selected),
    );
    if (image != null && mounted) widget.onPicked(image);
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final ImagePicker(:images, :mode, :selected) = widget;
    final fitting = [...?images?.where((image) => image.fits(mode))];
    final on = fitting.isNotEmpty;
    final hint = images != null && !on
        ? 'No image fits this host and type.'
        : widget.hint;
    return Semantics(
      button: true,
      enabled: on,
      child: InkWell(
        borderRadius: BorderRadius.circular(4),
        onTap: on ? () => _open(fitting) : null,
        onFocusChange: (focused) => setState(() => _focused = focused),
        child: InputDecorator(
          isFocused: _focused,
          isEmpty: selected == null,
          // An error would hide the hint, and nothing can be picked anyway.
          decoration: fieldDecoration('Image', on ? widget.error : null)
              .copyWith(
                enabled: on,
                helperText: hint,
                helperMaxLines: 2,
                suffixIcon: const Icon(Icons.search),
              ),
          child: Text(
            selected?.title ?? '',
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

/// Pops with the picked image. On phones it fills the screen.
class _ImageDialog extends StatefulWidget {
  const _ImageDialog(this.images, this.selected);

  final List<LinuxImage> images;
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
    final found = [
      for (final image in widget.images)
        if (image.matches(_query)) image,
    ];
    final picked = found.indexWhere((i) => i.alias == widget.selected?.alias);
    final start = picked < 0 ? 0 : picked;
    void pick(LinuxImage image) => Navigator.pop(context, image);

    final content = Semantics(
      scopesRoute: true,
      explicitChildNodes: true,
      namesRoute: true,
      label: 'Pick an image',
      child: Column(
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(8, 12, 16, 8),
            child: Row(
              children: [
                IconButton(
                  key: const ValueKey('image-close'),
                  tooltip: 'Close',
                  icon: const Icon(Icons.close),
                  onPressed: () => Navigator.pop(context),
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: CallbackShortcuts(
                    bindings: {
                      // Without a row, the focus would jump to the next one
                      // that shows, in the middle of typing.
                      if (found.isNotEmpty)
                        const SingleActivator(LogicalKeyboardKey.arrowDown):
                            _toList,
                    },
                    child: TextField(
                      key: const ValueKey('image-search'),
                      autofocus: true,
                      decoration: const InputDecoration(
                        labelText: 'Search images',
                      ),
                      textInputAction: TextInputAction.search,
                      autocorrect: false,
                      enableSuggestions: false,
                      onChanged: (text) => setState(() => _query = text),
                      // Only when it is clear which one is meant.
                      onSubmitted: (_) {
                        if (found.length == 1) pick(found.single);
                      },
                    ),
                  ),
                ),
              ],
            ),
          ),
          Expanded(
            child: found.isEmpty
                ? Align(
                    alignment: Alignment.topCenter,
                    child: Padding(
                      padding: const EdgeInsets.all(16),
                      child: Semantics(
                        liveRegion: true,
                        child: const Text('No image found.'),
                      ),
                    ),
                  )
                // Not built lazily, so that it can open at the picked row.
                : SingleChildScrollView(
                    child: Column(
                      children: [
                        for (final (i, image) in found.indexed)
                          ListTile(
                            focusNode: i == start ? _start : null,
                            title: Text(image.title),
                            selected: i == picked,
                            onTap: () => pick(image),
                          ),
                      ],
                    ),
                  ),
          ),
        ],
      ),
    );
    // A phone on its side can be as wide as a desktop window.
    final phone =
        !isWide(context) || MediaQuery.sizeOf(context).shortestSide < 600;
    return phone
        ? Dialog.fullscreen(child: SafeArea(child: content))
        : Dialog(
            clipBehavior: Clip.antiAlias,
            child: SizedBox(width: 480, height: 560, child: content),
          );
  }
}
