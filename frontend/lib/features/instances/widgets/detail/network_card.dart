import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart'
    show Address, InstanceDetail, NetworkRole;
import '../../../../core/section.dart';
import '../../../../core/tag.dart';
import '../../../../core/tokens.dart';

/// Its addresses, each with its interface, the main one first. Those of bridges inside it, which
/// nothing outside can reach, are folded.
class NetworkCard extends StatefulWidget {
  const NetworkCard(this.detail, {super.key});

  final InstanceDetail detail;

  @override
  State<NetworkCard> createState() => _NetworkCardState();
}

class _NetworkCardState extends State<NetworkCard> {
  bool _open = false;

  @override
  Widget build(BuildContext context) {
    final all = widget.detail.addresses;
    final internal = all.where((a) => a.role == NetworkRole.internal).toList();
    final reachable = all.where((a) => a.role != NetworkRole.internal);
    final bridges = {for (final a in internal) a.nic}.length;
    return Section(
      title: 'Network',
      rows: true,
      children: [
        for (final address in reachable)
          if (address.role == NetworkRole.main) _AddressRow(address),
        for (final address in reachable)
          if (address.role != NetworkRole.main) _AddressRow(address),
        if (all.isEmpty)
          _Padded(
            Text(
              widget.detail.running == null
                  ? 'Addresses show while it runs.'
                  : 'No addresses.',
            ),
          ),
        if (internal.isNotEmpty)
          Semantics(
            expanded: _open,
            button: true,
            child: InkWell(
              key: const ValueKey('internal-bridges'),
              onTap: () => setState(() => _open = !_open),
              child: _Padded(
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        bridges == 1
                            ? '1 internal bridge'
                            : '$bridges internal bridges',
                        style: _muted(context),
                      ),
                    ),
                    Icon(
                      _open ? Icons.expand_less : Icons.expand_more,
                      size: Sizes.icon,
                    ),
                  ],
                ),
              ),
            ),
          ),
        if (_open)
          for (final address in internal) _AddressRow(address),
      ],
    );
  }
}

TextStyle _muted(BuildContext context) =>
    TextStyle(color: Theme.of(context).colorScheme.onSurfaceVariant);

class _Padded extends StatelessWidget {
  const _Padded(this.child);

  final Widget child;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.symmetric(
      horizontal: Space.lg,
      vertical: Space.md,
    ),
    child: child,
  );
}

class _AddressRow extends StatelessWidget {
  const _AddressRow(this.address);

  final Address address;

  Future<void> _copy(BuildContext context) async {
    final messenger = ScaffoldMessenger.of(context);
    await Clipboard.setData(ClipboardData(text: address.address));
    messenger.showSnackBar(
      SnackBar(content: Text('Copied ${address.address}')),
    );
  }

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.fromLTRB(Space.lg, Space.xs, Space.xs, Space.xs),
    child: Row(
      spacing: Space.md,
      children: [
        Expanded(child: Text(address.address, style: codeStyle)),
        Text(address.nic, style: codeStyle.merge(_muted(context))),
        ?switch (address.role) {
          NetworkRole.main => const Tag('Main', tone: TagTone.accent),
          NetworkRole.nic => const Tag('NIC'),
          NetworkRole.vpn => const Tag('VPN'),
          _ => null,
        },
        IconButton(
          key: ValueKey('copy:${address.address}'),
          tooltip: 'Copy ${address.address}',
          iconSize: Sizes.iconSmall,
          icon: const Icon(Icons.copy),
          onPressed: () => _copy(context),
        ),
      ],
    ),
  );
}
