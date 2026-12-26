import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/app_messenger.dart';
import '../../../core/confirm.dart';
import '../../../core/form_fields.dart';
import '../../../core/section.dart';
import '../../../core/status_label.dart';
import '../../../core/tokens.dart';
import '../../networks/providers/networks_provider.dart';
import '../../updates/widgets/start_from_dialog.dart' show Problem;
import '../data/storage_view.dart';
import '../providers/storage_provider.dart';
import '../providers/volume_actions.dart';
import 'job_dialog.dart';

/// Puts [text] on the clipboard as it is, and says so.
Future<void> copyText(BuildContext context, String text) async {
  final messenger = ScaffoldMessenger.of(context);
  await Clipboard.setData(ClipboardData(text: text));
  messenger.showSnackBar(const SnackBar(content: Text('Copied')));
}

const _toBridge = "This host's instances";
const _toAll = 'Also LAN and NetBird';

/// Who can reach the S3 of each host, and what a client and the host's firewall
/// need for that.
class S3Cards extends StatelessWidget {
  const S3Cards(this.said, {super.key});

  final List<(HostSummary, HostStorage)> said;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    spacing: Space.md,
    children: [
      for (final (host, storage) in said)
        _S3Card(host, storage.s3, key: ValueKey('s3:${host.id}')),
    ],
  );
}

class _S3Card extends ConsumerStatefulWidget {
  const _S3Card(this.host, this.s3, {super.key});

  final HostSummary host;
  final S3Status s3;

  @override
  ConsumerState<_S3Card> createState() => _S3CardState();
}

class _S3CardState extends ConsumerState<_S3Card> {
  /// Its job runs: no other one meanwhile.
  bool _turningOff = false;

  HostSummary get host => widget.host;
  S3Status get s3 => widget.s3;

  @override
  Widget build(BuildContext context) {
    final address = s3.address ?? '';
    final port = s3Port(address);
    final mode = s3.mode;
    // Which bridges there are only matters when every address is open.
    final networks = mode == S3Mode.everywhere
        ? ref.watch(networksProvider(host.id))
        : null;
    final bridges = s3Bridges(networks?.value ?? const []);
    final firewall = switch (mode) {
      S3Mode.bridge when s3.network != null => firewallLine(s3.network!, port),
      S3Mode.everywhere => [
        for (final bridge in bridges) firewallLine(bridge.name, port),
        '# One more line per LAN or NetBird interface:',
        '# networking.firewall.interfaces.<interface>.allowedTCPPorts = '
            '[ $port ];',
      ].join('\n'),
      _ => null,
    };
    final everywhere = mode == S3Mode.everywhere;
    // Put together here: an address may have no port, or be a bare IPv6.
    final ip = s3Host(address);
    final url = 'https://${ip.contains(':') ? '[$ip]' : ip}:$port';
    final hostsLine =
        (mode == S3Mode.bridge || everywhere) && s3.serverName.isNotEmpty
        ? '${everywhere ? "<the host's address>" : ip} '
              '${s3.serverName}'
        : null;
    final certificate = mode == S3Mode.bridge || everywhere
        ? s3.certificate
        : null;
    void set() => showDialog<void>(
      context: context,
      builder: (_) => S3Dialog(host: host, s3: s3),
    );
    return Section(
      title: 'S3 on ${host.name}',
      children: [
        switch (mode) {
          S3Mode.off => const Text(
            'Off: nobody can reach the buckets. They can still be made.',
          ),
          S3Mode.bridge => Text(
            '$_toBridge, at $url on the bridge ${s3.network}.',
          ),
          S3Mode.everywhere => Text(
            "$_toAll: whatever the host's firewall lets in, at port $port.",
          ),
          _ => Row(
            spacing: Space.sm,
            children: [
              const StatusMark(StatusTone.error),
              Expanded(
                child: Text(
                  'No managed bridge has the address $address. Incus may not '
                  'start again with this address.',
                  style: TextStyle(color: Theme.of(context).colorScheme.error),
                ),
              ),
            ],
          ),
        },
        if (firewall != null) ...[
          const Text("Firewall, in the host's flake:"),
          _CopyBox(firewall, id: 'copy-firewall:${host.id}'),
        ],
        if (networks != null && !networks.hasValue)
          if (networks.hasError) ...[
            Text(
              "The networks couldn't be read, so the lines for the host's "
              'bridges are missing.',
              style: TextStyle(color: Theme.of(context).colorScheme.error),
            ),
            Align(
              alignment: Alignment.centerLeft,
              child: TextButton(
                onPressed: () => ref.invalidate(networksProvider(host.id)),
                child: const Text('Try again'),
              ),
            ),
          ] else
            const Text("Reading the networks for the bridges' lines…"),
        if (hostsLine != null) ...[
          Text(
            "S3 is HTTPS with Incus's own certificate, which names the host: a "
            'client has to trust it, and to reach S3 by that name, with this '
            'line in its /etc/hosts'
            '${everywhere ? ". Put the host's address on your LAN or NetBird "
                      'there; its instances can use the bridge\'s' : ''}:',
          ),
          _CopyBox(hostsLine, id: 'copy-hosts:${host.id}'),
        ],
        Wrap(
          spacing: Space.sm,
          runSpacing: Space.sm,
          children: [
            if (mode == S3Mode.off)
              OutlinedButton(
                key: ValueKey('s3-on:${host.id}'),
                onPressed: set,
                child: const Text('Turn on'),
              ),
            if (mode == S3Mode.bridge || everywhere)
              OutlinedButton(
                key: ValueKey('s3-change:${host.id}'),
                onPressed: _turningOff ? null : set,
                child: const Text('Change'),
              ),
            if (mode != S3Mode.off)
              OutlinedButton(
                key: ValueKey('s3-off:${host.id}'),
                onPressed: _turningOff ? null : _turnOff,
                child: Text(_turningOff ? 'Turning off…' : 'Turn off'),
              ),
            if (certificate != null)
              TextButton(
                key: ValueKey('copy-cert:${host.id}'),
                onPressed: () => copyText(context, certificate),
                child: const Text('Copy certificate'),
              ),
          ],
        ),
      ],
    );
  }

  Future<void> _turnOff() async {
    // The card may be gone before the job ends.
    final container = ProviderScope.containerOf(context, listen: false);
    final actions = ref.read(volumeActionsProvider);
    final messenger = ScaffoldMessenger.of(context);
    final say = failureSayer(context);
    final (id, name, asked) = (host.id, host.name, s3);
    final sure = await confirm(
      context,
      title: 'Turn off S3 on $name?',
      text: 'Nothing reaches the buckets until S3 is on again. They stay.',
      action: 'Turn off',
    );
    if (!sure) return;
    final now = container.read(storageProvider(id)).value?.s3;
    if (now != null &&
        (now.mode != asked.mode || now.address != asked.address)) {
      messenger.showSnackBar(
        SnackBar(
          content: Text('S3 on $name changed meanwhile. Nothing was done.'),
        ),
      );
      return;
    }
    if (mounted) setState(() => _turningOff = true);
    try {
      await actions.run(
        id,
        (storage) => storage.setS3(
          host: id,
          body: const SetS3(mode: NewS3Mode.off),
        ),
      );
    } on Object catch (error) {
      say("Couldn't turn off S3 on $name: ${errorMessage(error)}");
    } finally {
      if (mounted) setState(() => _turningOff = false);
    }
  }
}

/// Lines to take elsewhere, with a button that copies them.
class _CopyBox extends StatelessWidget {
  const _CopyBox(this.text, {required this.id});

  final String text;
  final String id;

  @override
  Widget build(BuildContext context) => Container(
    decoration: BoxDecoration(
      color: Theme.of(context).colorScheme.surfaceContainerHighest,
      borderRadius: BorderRadius.circular(Corner.md),
    ),
    padding: const EdgeInsets.fromLTRB(Space.md, Space.xs, Space.xs, Space.xs),
    child: Row(
      spacing: Space.sm,
      children: [
        Expanded(child: SelectableText(text, style: codeStyle)),
        IconButton(
          key: ValueKey(id),
          tooltip: 'Copy',
          icon: const Icon(Icons.copy),
          onPressed: () => copyText(context, text),
        ),
      ],
    ),
  );
}

/// Turns S3 on, or changes who can reach it.
class S3Dialog extends ConsumerStatefulWidget {
  const S3Dialog({super.key, required this.host, required this.s3});

  final HostSummary host;

  /// As it was when this was opened.
  final S3Status s3;

  @override
  ConsumerState<S3Dialog> createState() => _S3DialogState();
}

class _S3DialogState extends ConsumerState<S3Dialog> {
  NewS3Mode? _picked;
  String? _network;
  bool _tried = false;

  @override
  Widget build(BuildContext context) {
    final host = widget.host;
    final on = widget.s3.mode != S3Mode.off;
    final networks = ref.watch(networksProvider(host.id));
    final bridges = networks.hasValue
        ? [for (final n in s3Bridges(networks.requireValue)) n.name]
        : null;
    final none = bridges != null && bridges.isEmpty;
    // For the instances only, unless every address is open already.
    final mode =
        _picked ??
        (widget.s3.mode == S3Mode.everywhere
            ? NewS3Mode.everywhere
            : none
            ? null
            : NewS3Mode.bridge);
    final network = bridges == null
        ? null
        : bridges.contains(_network ?? widget.s3.network)
        ? _network ?? widget.s3.network
        : bridges.length == 1
        ? bridges.single
        : null;
    return JobDialog(
      title: on
          ? 'Change S3 access on ${host.name}'
          : 'Turn on S3 on ${host.name}',
      action: on ? 'Change' : 'Turn on',
      hostId: host.id,
      codeReason:
          'S3 would be reachable on every address of ${host.name}. Enter a '
          'new code to allow it.',
      start: () {
        setState(() => _tried = true);
        if (mode == null || mode == NewS3Mode.bridge && network == null) {
          return null;
        }
        final id = host.id;
        final body = SetS3(
          mode: mode,
          network: mode == NewS3Mode.bridge ? network : null,
        );
        return (storage) => storage.setS3(host: id, body: body);
      },
      children: (enabled) => [
        if (none)
          Text(
            "S3 can't be for this host's instances only: no managed bridge of "
            '${host.name} has an IPv4 address.',
          ),
        RadioGroup<NewS3Mode>(
          groupValue: mode,
          onChanged: (picked) => setState(() => _picked = picked),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (!none)
                RadioListTile(
                  value: NewS3Mode.bridge,
                  enabled: enabled,
                  contentPadding: EdgeInsets.zero,
                  title: const Text(_toBridge),
                  subtitle: Text(
                    bridges != null && bridges.length == 1
                        ? 'On the bridge ${bridges.single}.'
                        : 'On one of its bridges.',
                  ),
                ),
              RadioListTile(
                value: NewS3Mode.everywhere,
                enabled: enabled,
                contentPadding: EdgeInsets.zero,
                title: const Text(_toAll),
                subtitle: const Text(
                  "Whatever the host's firewall lets in: its instances, and "
                  'other devices on the LAN or NetBird. Asks for a code.',
                ),
              ),
            ],
          ),
        ),
        if (mode == NewS3Mode.bridge && bridges != null && bridges.length > 1)
          DropdownButtonFormField<String>(
            key: const ValueKey('s3-network'),
            initialValue: network,
            isExpanded: true,
            decoration: fieldDecoration(
              'Bridge',
              _tried && network == null ? 'Pick a bridge.' : null,
            ),
            items: [
              for (final name in bridges)
                DropdownMenuItem(value: name, child: Text(name)),
            ],
            onChanged: enabled
                ? (name) => setState(() => _network = name)
                : null,
          ),
        if (_tried && mode == null) const Text('Pick who can connect.'),
        if (mode == NewS3Mode.bridge && bridges == null)
          if (networks.hasError) ...[
            Problem(networks.error!),
            TextButton(
              onPressed: () => ref.invalidate(networksProvider(host.id)),
              child: const Text('Try again'),
            ),
          ] else
            const Text('Reading the networks…'),
      ],
    );
  }
}
