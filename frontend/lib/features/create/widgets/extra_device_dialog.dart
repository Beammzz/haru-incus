import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/dropdown.dart';
import '../../../core/form_fields.dart';
import '../../../core/tokens.dart';
import '../../instances/data/gpus.dart';
import '../data/create_extras.dart';

/// Dialog to add or edit an [ExtraDeviceRow] while creating an instance.
class ExtraDeviceDialog extends StatefulWidget {
  const ExtraDeviceDialog({
    super.key,
    required this.kind,
    required this.options,
    required this.takenNames,
    required this.isVm,
    this.existing,
  });

  final ExtraDeviceKind kind;
  final HostOptions? options;
  final Set<String> takenNames;
  final bool isVm;
  final ExtraDeviceRow? existing;

  @override
  State<ExtraDeviceDialog> createState() => _ExtraDeviceDialogState();
}

class _ExtraDeviceDialogState extends State<ExtraDeviceDialog> {
  late final ExtraDeviceRow _row;
  bool _tried = false;

  @override
  void initState() {
    super.initState();
    final e = widget.existing;
    _row = e == null
        ? ExtraDeviceRow(
            kind: widget.kind,
            name: _suggestedName(widget.kind, widget.takenNames),
          )
        : ExtraDeviceRow(
            name: e.name,
            kind: e.kind,
            pool: e.pool,
            source: e.source,
            path: e.path,
            readonly: e.readonly,
            network: e.network,
            managed: e.managed,
            ipv4: e.ipv4,
            mac: e.mac,
            protocol: e.protocol,
            listenAddress: e.listenAddress,
            listenPort: e.listenPort,
            connectPort: e.connectPort,
            pci: e.pci,
          );
  }

  static String _suggestedName(ExtraDeviceKind kind, Set<String> taken) {
    final base = switch (kind) {
      ExtraDeviceKind.volume => 'data',
      ExtraDeviceKind.hostPath => 'shared',
      ExtraDeviceKind.nic => 'eth1',
      ExtraDeviceKind.portForward => 'port',
      ExtraDeviceKind.gpu => 'gpu',
    };
    if (!taken.contains(base)) return base;
    for (var i = 1; i < 100; i++) {
      final candidate = '$base$i';
      if (!taken.contains(candidate)) return candidate;
    }
    return base;
  }

  String get _title {
    final verb = widget.existing == null ? 'Add' : 'Edit';
    return switch (_row.kind) {
      ExtraDeviceKind.volume => '$verb volume',
      ExtraDeviceKind.hostPath => '$verb host folder',
      ExtraDeviceKind.nic => '$verb network card',
      ExtraDeviceKind.portForward => '$verb port forward',
      ExtraDeviceKind.gpu => '$verb GPU',
    };
  }

  GpuChoice get _gpus => gpuChoice(
    onPci: widget.options?.gpus ?? const [],
    builtIn: widget.options?.builtInGpus,
    isVm: widget.isVm,
  );

  void _save() {
    setState(() => _tried = true);
    final errors = validateSingleDevice(_row, takenNames: widget.takenNames);
    if (errors.isNotEmpty) return;
    Navigator.pop(context, _row);
  }

  @override
  Widget build(BuildContext context) {
    final errors = _tried
        ? validateSingleDevice(_row, takenNames: widget.takenNames)
        : const <String, String>{};
    final theme = Theme.of(context);
    final noteStyle = theme.textTheme.bodySmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );

    return AlertDialog(
      title: Text(_title),
      scrollable: true,
      content: SizedBox(
        width: Widths.dialog,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: MainAxisSize.min,
          spacing: Space.md,
          children: [
            TextFormField(
              key: const ValueKey('device-name'),
              initialValue: _row.name,
              decoration: fieldDecoration('Device name', errors['name']),
              autocorrect: false,
              onChanged: (text) => setState(() => _row.name = text),
            ),
            ...switch (_row.kind) {
              ExtraDeviceKind.volume => _volumeFields(errors),
              ExtraDeviceKind.hostPath => _hostPathFields(errors, noteStyle),
              ExtraDeviceKind.nic => _nicFields(errors),
              ExtraDeviceKind.portForward => _portFields(errors),
              ExtraDeviceKind.gpu => _gpuFields(errors, noteStyle),
            },
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const ValueKey('device-save'),
          onPressed: _row.kind != ExtraDeviceKind.gpu || _gpus.usable
              ? _save
              : null,
          child: Text(widget.existing == null ? 'Add' : 'Save'),
        ),
      ],
    );
  }

  List<Widget> _volumeFields(Map<String, String> errors) {
    String id(String pool, String name) => '$pool/$name';
    final volumes = {
      for (final v in widget.options?.volumes ?? const <VolumeOption>[])
        id(v.pool, v.name): v,
    };
    final picked = volumes[id(_row.pool ?? '', _row.source)];
    final usedBy = picked?.usedBy;
    return [
      Dropdown<String>(
        key: const ValueKey('device-volume'),
        value: picked == null ? null : id(picked.pool, picked.name),
        decoration: fieldDecoration('Volume', errors['source']).copyWith(
          helperText: volumes.isEmpty
              ? 'No custom filesystem volumes on this host.'
              : usedBy == null
              ? null
              : usedBy.isEmpty
              ? 'Not used'
              : 'Used by ${usedBy.join(', ')}',
          helperMaxLines: 3,
        ),
        items: [
          for (final MapEntry(:key, value: v) in volumes.entries)
            DropdownMenuItem(value: key, child: Text('${v.name} (${v.pool})')),
        ],
        onChanged: volumes.isEmpty
            ? null
            : (key) {
                final v = volumes[key]!;
                setState(() {
                  _row
                    ..pool = v.pool
                    ..source = v.name;
                });
              },
      ),
      TextFormField(
        key: const ValueKey('device-path'),
        initialValue: _row.path,
        decoration: fieldDecoration('Mount path', errors['path']),
        inputFormatters: const [NoEnter()],
        autocorrect: false,
        onChanged: (text) => setState(() => _row.path = text),
      ),
      SwitchListTile(
        key: const ValueKey('device-readonly'),
        contentPadding: EdgeInsets.zero,
        title: const Text('Read-only'),
        value: _row.readonly,
        onChanged: (v) => setState(() => _row.readonly = v),
      ),
    ];
  }

  List<Widget> _hostPathFields(
    Map<String, String> errors,
    TextStyle? noteStyle,
  ) => [
    TextFormField(
      key: const ValueKey('device-source'),
      initialValue: _row.source,
      decoration: fieldDecoration('Path on the host', errors['source']),
      inputFormatters: const [NoEnter()],
      autocorrect: false,
      onChanged: (text) => setState(() => _row.source = text),
    ),
    TextFormField(
      key: const ValueKey('device-path'),
      initialValue: _row.path,
      decoration: fieldDecoration('Mount path in instance', errors['path']),
      inputFormatters: const [NoEnter()],
      autocorrect: false,
      onChanged: (text) => setState(() => _row.path = text),
    ),
    SwitchListTile(
      key: const ValueKey('device-readonly'),
      contentPadding: EdgeInsets.zero,
      title: const Text('Read-only'),
      value: _row.readonly,
      onChanged: (v) => setState(() => _row.readonly = v),
    ),
    Text(
      'Mounting a host folder gives access to the host and asks for a fresh '
      '6-digit code when creating.',
      style: noteStyle,
    ),
  ];

  List<Widget> _nicFields(Map<String, String> errors) {
    final networks = widget.options?.networks ?? const <String>[];
    return [
      SwitchListTile(
        key: const ValueKey('device-managed'),
        contentPadding: EdgeInsets.zero,
        title: const Text('Incus-managed network'),
        subtitle: const Text('Turn off to attach to an unmanaged host bridge.'),
        value: _row.managed,
        onChanged: (v) => setState(() {
          _row
            ..managed = v
            ..network = ''
            ..ipv4 = '';
        }),
      ),
      if (_row.managed)
        Dropdown<String>(
          key: const ValueKey('device-network'),
          value: networks.contains(_row.network) ? _row.network : null,
          decoration: fieldDecoration('Network', errors['network']).copyWith(
            helperText: networks.isEmpty
                ? 'No managed networks on this host.'
                : null,
          ),
          items: [
            for (final n in networks)
              DropdownMenuItem(value: n, child: Text(n)),
          ],
          onChanged: networks.isEmpty
              ? null
              : (n) => setState(() => _row.network = n!),
        )
      else
        TextFormField(
          key: const ValueKey('device-network'),
          initialValue: _row.network,
          decoration: fieldDecoration('Host bridge name', errors['network']),
          autocorrect: false,
          onChanged: (text) => setState(() => _row.network = text),
        ),
      if (_row.managed)
        TextFormField(
          key: const ValueKey('device-ipv4'),
          initialValue: _row.ipv4,
          decoration: fieldDecoration('Static IPv4 (optional)', errors['ipv4']),
          autocorrect: false,
          onChanged: (text) => setState(() => _row.ipv4 = text),
        ),
      TextFormField(
        key: const ValueKey('device-mac'),
        initialValue: _row.mac,
        decoration: fieldDecoration('MAC address (optional)', errors['mac']),
        autocorrect: false,
        onChanged: (text) => setState(() => _row.mac = text),
      ),
    ];
  }

  List<Widget> _portFields(Map<String, String> errors) => [
    Dropdown<PortProtocol>(
      key: const ValueKey('device-protocol'),
      value: _row.protocol,
      decoration: fieldDecoration('Protocol', null),
      items: const [
        DropdownMenuItem(value: PortProtocol.tcp, child: Text('TCP')),
        DropdownMenuItem(value: PortProtocol.udp, child: Text('UDP')),
      ],
      onChanged: (p) => setState(() => _row.protocol = p!),
    ),
    TextFormField(
      key: const ValueKey('device-listen-addr'),
      initialValue: _row.listenAddress,
      decoration: fieldDecoration(
        'Host listen address',
        errors['listen_address'],
      ),
      autocorrect: false,
      onChanged: (text) => setState(() => _row.listenAddress = text),
    ),
    Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: Space.sm,
      children: [
        Expanded(
          child: TextFormField(
            key: const ValueKey('device-listen-port'),
            initialValue: _row.listenPort,
            decoration: fieldDecoration('Host port', errors['listen_port']),
            keyboardType: TextInputType.number,
            inputFormatters: [FilteringTextInputFormatter.digitsOnly],
            onChanged: (text) => setState(() => _row.listenPort = text),
          ),
        ),
        Expanded(
          child: TextFormField(
            key: const ValueKey('device-connect-port'),
            initialValue: _row.connectPort,
            decoration: fieldDecoration(
              'Instance port',
              errors['connect_port'],
            ),
            keyboardType: TextInputType.number,
            inputFormatters: [FilteringTextInputFormatter.digitsOnly],
            onChanged: (text) => setState(() => _row.connectPort = text),
          ),
        ),
      ],
    ),
  ];

  List<Widget> _gpuFields(Map<String, String> errors, TextStyle? noteStyle) {
    final gpus = widget.options?.gpus ?? const <Gpu>[];
    final choice = _gpus;
    final knownPcis = {for (final g in gpus) g.pci};
    final initial = _row.pci == null || knownPcis.contains(_row.pci)
        ? _row.pci
        : null;
    if (!choice.usable) return [Text(choice.note!)];
    return [
      if (gpus.isNotEmpty || choice.known)
        Dropdown<String?>(
          key: const ValueKey('device-gpu'),
          value: initial,
          decoration: fieldDecoration('Graphics card', errors['pci']),
          items: [
            DropdownMenuItem(child: Text(choice.all)),
            for (final g in gpus)
              DropdownMenuItem(
                value: g.pci,
                child: Text('${g.name} (${g.pci})'),
              ),
          ],
          onChanged: (pci) => setState(() => _row.pci = pci),
        )
      else
        TextFormField(
          key: const ValueKey('device-gpu'),
          initialValue: _row.pci ?? '',
          decoration: fieldDecoration(
            'PCI address (optional)',
            errors['pci'],
          ).copyWith(helperText: 'Leave empty to pass through all GPUs.'),
          autocorrect: false,
          onChanged: (text) => setState(
            () => _row.pci = text.trim().isEmpty ? null : text.trim(),
          ),
        ),
      if (choice.note case final note?) Text(note, style: noteStyle),
      Text(
        'Passing through a GPU gives access to the host and asks for a fresh '
        '6-digit code when creating.',
        style: noteStyle,
      ),
    ];
  }
}
