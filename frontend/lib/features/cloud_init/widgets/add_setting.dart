import 'package:material_ui/material_ui.dart';

import '../../../core/tokens.dart';
import '../../shell_layout/widgets/search_dialog.dart';
import '../data/settings.dart';

/// The list of settings. Pops with the picked one.
class AddSettingDialog extends StatefulWidget {
  const AddSettingDialog({super.key, required this.os, required this.used});

  /// Of the image: settings that don't work there are left out. Without an
  /// image, or with one of an unknown system, they say where they work.
  final String? os;

  /// The keys that can't be added again.
  final Set<String> used;

  @override
  State<AddSettingDialog> createState() => _AddSettingDialogState();
}

class _AddSettingDialogState extends State<AddSettingDialog> {
  String _query = '';

  /// Of the first row that can be picked.
  final _first = FocusNode();

  @override
  void dispose() {
    _first.dispose();
    super.dispose();
  }

  bool _isFound(Setting setting) {
    final Setting(:key, :label) = setting;
    if (!setting.fits(widget.os)) return false;
    final text = '$label $key'.toLowerCase();
    return _query.toLowerCase().split(RegExp(r'\s+')).every(text.contains);
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final found = settings.where(_isFound).toList();
    final free = [
      for (final setting in found)
        if (!widget.used.contains(setting.key)) setting,
    ];
    void pick(Setting setting) => Navigator.pop(context, setting);

    return SearchDialog(
      name: 'setting',
      title: 'Add a setting',
      searchLabel: 'Search settings',
      noneFound: 'No setting found.',
      onSearch: (text) => setState(() => _query = text),
      // Only when it is clear which one is meant.
      onSubmitted: () {
        if (free.length == 1) pick(free.single);
      },
      onDown: free.isEmpty ? null : _first.requestFocus,
      rows: [
        for (final group in SettingGroup.values)
          if (found.any((setting) => setting.group == group)) ...[
            Padding(
              padding: const EdgeInsets.fromLTRB(
                Space.lg,
                Space.lg,
                Space.lg,
                Space.xs,
              ),
              child: Align(
                alignment: Alignment.centerLeft,
                child: Semantics(
                  header: true,
                  child: Text(
                    group.title,
                    style: theme.textTheme.titleSmall?.copyWith(
                      color: theme.colorScheme.primary,
                    ),
                  ),
                ),
              ),
            ),
            for (final setting in found)
              if (setting.group == group)
                ListTile(
                  key: ValueKey('setting-${setting.key}'),
                  focusNode: setting == free.firstOrNull ? _first : null,
                  enabled: !widget.used.contains(setting.key),
                  title: Text(setting.label),
                  subtitle: Text(_about(setting)),
                  onTap: () => pick(setting),
                ),
          ],
      ],
    );
  }

  String _about(Setting setting) {
    final Setting(:key, :help) = setting;
    return [
      '$key: $help',
      ?setting.limit(widget.os),
      if (widget.used.contains(key)) 'Already added.',
    ].join(' ');
  }
}
