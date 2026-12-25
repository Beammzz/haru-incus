import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/form_fields.dart';
import '../../../core/format.dart';
import '../../../core/tokens.dart';
import '../../storage/data/storage_view.dart' show s3Host;
import '../../storage/providers/storage_provider.dart';
import '../../storage/providers/volume_actions.dart';
import '../../storage/widgets/job_dialog.dart';
import '../providers/networks_provider.dart';

/// Why nothing is said about S3 on a bridge, while [storage] isn't there.
String s3Unknown(AsyncValue<Object?> storage) => storage.hasError
    ? "S3's state couldn't be read. If S3 is on this bridge, this affects it."
    : "S3's state is still being read. If S3 is on this bridge, this affects "
          'it.';

/// Creates a bridge on one of some hosts, or edits one. An edit sends only what
/// was changed.
class NetworkDialog extends ConsumerStatefulWidget {
  const NetworkDialog.create(this.hosts, {super.key}) : network = null;

  NetworkDialog.edit(HostSummary host, Network this.network, {super.key})
    : hosts = [host];

  final List<HostSummary> hosts;

  /// As it was when this was opened; null for a new one.
  final Network? network;

  @override
  ConsumerState<NetworkDialog> createState() => _NetworkDialogState();
}

class _NetworkDialogState extends ConsumerState<NetworkDialog> {
  late String _host = widget.hosts.first.id;
  final _name = TextEditingController();
  late final _description = TextEditingController(
    text: widget.network?.description,
  );
  late final _v4 = _Family('ipv4', 'IPv4', widget.network?.ipv4);
  late final _v6 = _Family('ipv6', 'IPv6', widget.network?.ipv6);
  bool _tried = false;
  String? _stale;

  bool get _new => widget.network == null;

  @override
  void dispose() {
    _name.dispose();
    _description.dispose();
    _v4.dispose();
    _v6.dispose();
    super.dispose();
  }

  String? get _nameError => _bridgeName.hasMatch(_name.text.trim())
      ? null
      : "2 to 15 letters, digits, '.', '_' or '-', starting with a letter.";

  /// The network as the host has it now, if the list has been read.
  Network? _now(List<Network> list) =>
      list.where((n) => n.name == widget.network!.name).firstOrNull;

  VolumeCall? _start() {
    setState(() {
      _tried = true;
      _stale = null;
    });
    final families = [_v4, _v6];
    final sent = [for (final f in families) _new || f.changed];
    if (_new && _nameError != null) return null;
    for (final (i, f) in families.indexed) {
      if (sent[i] && (f.addressError != null || f.rangesError != null)) {
        return null;
      }
    }
    final api = ref.read(apiProvider).networks;
    final host = _host;
    final description = _description.text.trim();
    if (_new) {
      final body = CreateNetwork(
        name: _name.text.trim(),
        description: description.isEmpty ? null : description,
        ipv4: _v4.request(),
        ipv6: _v6.request(),
      );
      return (_) => api.createNetwork(host: host, body: body);
    }
    final was = widget.network!;
    final described = description != was.description.trim();
    if (!described && !sent[0] && !sent[1]) {
      Navigator.pop(context);
      return null;
    }
    // A family is sent whole: over a change made meanwhile, it would take it
    // back.
    final list = ref.read(networksProvider(host)).value;
    if (list != null) {
      final now = _now(list);
      if (now == null ||
          described && now.description != was.description ||
          sent[0] && !_same(now.ipv4, was.ipv4) ||
          sent[1] && !_same(now.ipv6, was.ipv6)) {
        setState(
          () => _stale =
              'This network changed meanwhile. Close this and open it again.',
        );
        return null;
      }
    }
    final body = UpdateNetwork(
      description: described ? description : null,
      ipv4: sent[0] ? _v4.request() : null,
      ipv6: sent[1] ? _v6.request() : null,
    );
    return (_) => api.updateNetwork(host: host, name: was.name, body: body);
  }

  @override
  Widget build(BuildContext context) {
    final was = widget.network;
    // Kept read while open, to see a change made meanwhile.
    final list = ref.watch(networksProvider(_host)).value;
    final now = was == null ? null : (list == null ? null : _now(list)) ?? was;
    final storage = was == null ? null : ref.watch(storageProvider(_host));
    final s3 = storage?.value?.s3;
    return JobDialog(
      title: was == null ? 'Create network' : 'Edit ${was.name}',
      action: was == null ? 'Create' : 'Save',
      hostId: _host,
      start: _start,
      children: (enabled) => [
        if (now != null &&
            (now.instances.isNotEmpty || now.profiles.isNotEmpty))
          Text(
            'Used by ${usedBy(now.instances, now.profiles)}. They can lose '
            'their connection; one of them may be the way in from outside.',
            style: const TextStyle(fontWeight: Weights.strong),
          ),
        if (was == null) ...[
          DropdownButtonFormField<String>(
            key: const ValueKey('network-host'),
            initialValue: _host,
            isExpanded: true,
            decoration: fieldDecoration('Host', null),
            items: [
              for (final host in widget.hosts)
                DropdownMenuItem(
                  value: host.id,
                  child: Text(host.name, overflow: TextOverflow.ellipsis),
                ),
            ],
            onChanged: enabled ? (id) => setState(() => _host = id!) : null,
          ),
          TextField(
            key: const ValueKey('network-name'),
            controller: _name,
            enabled: enabled,
            autocorrect: false,
            enableSuggestions: false,
            decoration: fieldDecoration('Name', _tried ? _nameError : null),
            onChanged: (_) => setState(() {}),
          ),
        ],
        TextField(
          key: const ValueKey('network-description'),
          controller: _description,
          enabled: enabled,
          decoration: fieldDecoration('Description', null),
          onChanged: (_) => setState(() {}),
        ),
        ..._fields(_v4, enabled),
        ..._fields(_v6, enabled),
        if (s3 != null && s3.mode == S3Mode.bridge && s3.network == was!.name)
          ?_s3Note(s3.address ?? '')
        else if (storage != null &&
            !storage.hasValue &&
            (_v4.addressChanged || _v6.addressChanged))
          Text(s3Unknown(storage)),
        if (was != null && was.other.isNotEmpty) ...[
          const Text('Other settings, not changed here'),
          for (final MapEntry(:key, :value) in was.other.entries)
            Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(key, style: Theme.of(context).textTheme.bodySmall),
                Text(value, style: codeStyle),
              ],
            ),
        ],
        if (_stale case final stale?)
          Text(
            stale,
            style: TextStyle(color: Theme.of(context).colorScheme.error),
          ),
      ],
    );
  }

  /// What the edit does to S3 at [address], on this bridge.
  Widget? _s3Note(String address) {
    final ip = s3Host(address);
    final family = ip.contains(':') ? _v6 : _v4;
    if (!family.addressChanged) return null;
    final own = family.mode == _Mode.own;
    final noHost = own && family.hasNoHostPart;
    // Another prefix only: S3 is back where it was.
    if (own && !noHost && family.sameHost(ip)) return null;
    return Text(
      family.mode == _Mode.off
          ? 'S3 is on this bridge. Without this address S3 is turned off, and '
                'stays off.'
          : noHost
          ? 'S3 is on this bridge. This address has no host part for it, so S3 '
                'is turned off, and stays off.'
          : 'S3 moves to the new address of this bridge: its clients need the '
                'new one.',
      style: const TextStyle(fontWeight: Weights.strong),
    );
  }

  List<Widget> _fields(_Family f, bool enabled) {
    void changed([VoidCallback? change]) => setState(() => change?.call());
    return [
      DropdownButtonFormField<_Mode>(
        key: ValueKey('${f.key}-mode'),
        initialValue: f.mode,
        isExpanded: true,
        decoration: fieldDecoration(f.label, null),
        items: const [
          DropdownMenuItem(
            value: _Mode.auto,
            child: Text('Automatic (a new subnet)'),
          ),
          DropdownMenuItem(value: _Mode.own, child: Text('Own address')),
          DropdownMenuItem(value: _Mode.off, child: Text('Off')),
        ],
        onChanged: enabled ? (mode) => changed(() => f.mode = mode!) : null,
      ),
      if (f.mode == _Mode.auto && !_new)
        const Text(
          'Incus picks a new subnet: the bridge gets another address.',
        ),
      if (f.mode == _Mode.own)
        TextField(
          key: ValueKey('${f.key}-address'),
          controller: f.address,
          enabled: enabled,
          autocorrect: false,
          enableSuggestions: false,
          decoration: fieldDecoration(
            '${f.label} address with prefix length',
            _tried && (_new || f.changed) ? f.addressError : null,
          ).copyWith(hintText: f.example),
          onChanged: (_) => changed(),
        ),
      if (f.mode != _Mode.off) ...[
        SwitchListTile(
          key: ValueKey('${f.key}-nat'),
          contentPadding: EdgeInsets.zero,
          title: Text('${f.label} NAT'),
          value: f.nat,
          onChanged: enabled ? (on) => changed(() => f.nat = on) : null,
        ),
        SwitchListTile(
          key: ValueKey('${f.key}-dhcp'),
          contentPadding: EdgeInsets.zero,
          title: Text('${f.label} DHCP'),
          value: f.dhcp,
          onChanged: enabled ? (on) => changed(() => f.dhcp = on) : null,
        ),
      ],
      if (f.mode == _Mode.own)
        TextField(
          key: ValueKey('${f.key}-ranges'),
          controller: f.ranges,
          enabled: enabled,
          autocorrect: false,
          enableSuggestions: false,
          decoration:
              fieldDecoration(
                '${f.label} DHCP ranges',
                _tried && (_new || f.changed) ? f.rangesError : null,
              ).copyWith(
                helperText: 'FIRST-LAST. Empty is the whole subnet.',
                helperMaxLines: 2,
              ),
          onChanged: (_) => changed(),
        ),
    ];
  }
}

final _bridgeName = RegExp(r'^[A-Za-z][A-Za-z0-9._-]{1,14}$');

bool _same(IpSettings a, IpSettings b) =>
    a.address == b.address &&
    a.nat == b.nat &&
    a.dhcp == b.dhcp &&
    a.ranges == b.ranges;

enum _Mode { auto, own, off }

/// What is typed for IPv4 or IPv6.
class _Family {
  _Family(this.key, this.label, this.was)
    : mode = was == null
          ? _Mode.auto
          : was.address == null
          ? _Mode.off
          : _Mode.own,
      // One that is off has no NAT: turned on, it gets Incus's own choice.
      nat = was?.address == null || was!.nat,
      dhcp = was?.address == null || was!.dhcp,
      address = TextEditingController(text: was?.address),
      ranges = TextEditingController(text: was?.ranges);

  final String key;
  final String label;

  /// Null for a new network.
  final IpSettings? was;

  _Mode mode;
  bool nat;
  bool dhcp;
  final TextEditingController address;
  final TextEditingController ranges;

  String get example => key == 'ipv4' ? '192.0.2.1/24' : '2001:db8::1/64';

  _Mode get _wasMode => was?.address == null ? _Mode.off : _Mode.own;

  /// Whether the bridge gets another address, or none.
  bool get addressChanged =>
      mode != _wasMode ||
      mode == _Mode.own && address.text.trim() != was?.address;

  bool get _rangesChanged => ranges.text.trim() != (was?.ranges ?? '');

  /// Of an edit: whether this family is sent.
  bool get changed =>
      addressChanged ||
      mode == _Mode.own &&
          (nat != was!.nat || dhcp != was!.dhcp || _rangesChanged);

  String get _typedHost => address.text.trim().split('/').first;

  /// Whether the typed address has the IP [ip], however an IPv6 is written.
  bool sameHost(String ip) {
    if (key == 'ipv4') return _typedHost == ip;
    final typed = _ipv6Bytes(_typedHost);
    return typed != null && '$typed' == '${_ipv6Bytes(ip)}';
  }

  /// An IPv6 subnet's own address: Incus picks the bridge's, and S3 can't be
  /// put on it.
  bool get hasNoHostPart {
    if (key == 'ipv4') return false;
    final bytes = _ipv6Bytes(_typedHost);
    final parts = address.text.trim().split('/');
    final prefix = parts.length == 2 ? int.tryParse(parts[1]) : null;
    if (bytes == null || prefix == null) return false;
    for (var i = 0; i < bytes.length; i++) {
      // Of this byte, the low bits that are the host's.
      final host = ((i + 1) * 8 - prefix).clamp(0, 8);
      if (bytes[i] % (1 << host) != 0) return false;
    }
    return true;
  }

  /// Only plain mistakes; the hub decides. What the bridge has isn't looked at.
  String? get addressError {
    if (mode != _Mode.own || !addressChanged) return null;
    final parts = address.text.trim().split('/');
    final prefix = parts.length == 2 ? int.tryParse(parts[1]) : null;
    final v4 = key == 'ipv4';
    final good =
        prefix != null &&
        prefix >= 0 &&
        prefix <= (v4 ? 30 : 128) &&
        (v4 ? _isIpv4(parts[0]) : _ipv6.hasMatch(parts[0]));
    if (good) return null;
    return 'An $label address with its prefix length'
        '${v4 ? ', up to /30' : ''}, such as $example.';
  }

  String? get rangesError {
    final typed = ranges.text.trim();
    if (mode != _Mode.own || typed.isEmpty) return null;
    if (!addressChanged && !_rangesChanged) return null;
    return typed.split(',').every((r) => r.contains('-'))
        ? null
        : "Each range is FIRST-LAST, more than one with ','.";
  }

  IpRequest request() {
    final typed = ranges.text.trim();
    return IpRequest(
      address: switch (mode) {
        _Mode.auto => 'auto',
        _Mode.off => 'none',
        _Mode.own => address.text.trim(),
      },
      nat: nat,
      dhcp: dhcp,
      ranges: mode == _Mode.own && typed.isNotEmpty ? typed : null,
    );
  }

  void dispose() {
    address.dispose();
    ranges.dispose();
  }
}

final _ipv6 = RegExp(r'^(?=.*:)[0-9A-Fa-f:.]+$');

/// The 16 bytes of an IPv6 [address]; null if it isn't one.
List<int>? _ipv6Bytes(String address) {
  try {
    return Uri.parseIPv6Address(address);
  } on FormatException {
    return null;
  }
}

bool _isIpv4(String text) {
  final parts = text.split('.');
  return parts.length == 4 &&
      parts.every((p) {
        final n = int.tryParse(p);
        return n != null && n >= 0 && n <= 255;
      });
}
