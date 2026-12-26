import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart' show ConfigEntry, InstanceDetail;
import '../../../../core/section.dart';
import '../../../../core/theme.dart';
import '../../../../core/tokens.dart';

/// Keys whose values often hold passwords.
bool isSecretKey(String key) =>
    key.startsWith('environment.') ||
    key.startsWith('cloud-init.') ||
    key == 'user.user-data' ||
    key == 'user.vendor-data';

/// The config and devices, profiles included. Read-only.
class ConfigTab extends StatefulWidget {
  const ConfigTab({super.key, required this.detail});

  final InstanceDetail detail;

  @override
  State<ConfigTab> createState() => _ConfigTabState();
}

class _ConfigTabState extends State<ConfigTab> {
  final _shown = <String>{};

  @override
  Widget build(BuildContext context) {
    final InstanceDetail(:config, :devices) = widget.detail;
    return ListView(
      padding: EdgeInsets.all(pageEdge(context)),
      children: [
        Section(
          title: 'Config',
          rows: true,
          children: [
            if (config.isEmpty) const _Entry('Nothing set.', SizedBox.shrink()),
            for (final entry in config) _entry(entry),
          ],
        ),
        for (final device in devices) ...[
          const SizedBox(height: Space.lg),
          Section(
            title: 'Device ${device.name}',
            rows: true,
            children: [
              for (final prop in device.props)
                _Entry(prop.key, Text(prop.value)),
            ],
          ),
        ],
      ],
    );
  }

  Widget _entry(ConfigEntry entry) {
    final ConfigEntry(:key, :value) = entry;
    if (!isSecretKey(key)) return _Entry(key, Text(value));
    final shown = _shown.contains(key);
    return _Entry(
      key,
      InkWell(
        key: ValueKey('reveal:$key'),
        onTap: () =>
            setState(() => shown ? _shown.remove(key) : _shown.add(key)),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: Space.sm,
          children: [
            Flexible(child: Text(shown ? value : '••••••')),
            Icon(
              shown ? Icons.visibility_off : Icons.visibility,
              size: Sizes.iconSmall,
              semanticLabel: shown ? 'Hide' : 'Show',
            ),
          ],
        ),
      ),
    );
  }
}

class _Entry extends StatelessWidget {
  const _Entry(this.name, this.value);

  final String name;
  final Widget value;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.symmetric(
      horizontal: Space.lg,
      vertical: Space.sm,
    ),
    child: DefaultTextStyle.merge(
      style: codeStyle,
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: Space.md,
        children: [
          Expanded(
            flex: 2,
            child: Text(
              name,
              style: TextStyle(
                color: Theme.of(context).colorScheme.onSurfaceVariant,
              ),
            ),
          ),
          Expanded(flex: 3, child: value),
        ],
      ),
    ),
  );
}
