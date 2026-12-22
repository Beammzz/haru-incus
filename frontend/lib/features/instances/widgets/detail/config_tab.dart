import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart' show ConfigEntry, InstanceDetail;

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
      padding: const EdgeInsets.fromLTRB(16, 8, 16, 24),
      children: [
        _Group('Config', [
          if (config.isEmpty) const Text('Nothing set.'),
          for (final entry in config) _entry(entry),
        ]),
        for (final device in devices) ...[
          const SizedBox(height: 12),
          _Group('Device ${device.name}', [
            for (final prop in device.props) _Entry(prop.key, Text(prop.value)),
          ]),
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
          children: [
            Flexible(child: Text(shown ? value : '••••••')),
            const SizedBox(width: 8),
            Icon(
              shown ? Icons.visibility_off : Icons.visibility,
              size: 18,
              semanticLabel: shown ? 'Hide' : 'Show',
            ),
          ],
        ),
      ),
    );
  }
}

class _Group extends StatelessWidget {
  const _Group(this.title, this.children);

  final String title;
  final List<Widget> children;

  @override
  Widget build(BuildContext context) => Card(
    child: Padding(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 10,
        children: [
          Text(title, style: Theme.of(context).textTheme.titleMedium),
          ...children,
        ],
      ),
    ),
  );
}

class _Entry extends StatelessWidget {
  const _Entry(this.name, this.value);

  final String name;
  final Widget value;

  @override
  Widget build(BuildContext context) => Row(
    crossAxisAlignment: CrossAxisAlignment.start,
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
      const SizedBox(width: 12),
      Expanded(flex: 3, child: value),
    ],
  );
}
