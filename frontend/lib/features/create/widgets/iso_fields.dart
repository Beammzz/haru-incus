import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/form_fields.dart';
import '../../../core/tokens.dart';
import '../../storage/providers/storage_provider.dart';
import '../../storage/widgets/add_iso_dialog.dart';
import '../data/iso_form.dart';
import 'rows.dart';

/// The ISO of [host] that the VM installs from. [storage] is null without a
/// host.
class IsoPicker extends ConsumerWidget {
  const IsoPicker({
    super.key,
    required this.form,
    required this.host,
    required this.storage,
    required this.error,
    required this.onChanged,
  });

  final IsoForm form;
  final HostSummary? host;
  final AsyncValue<HostStorage>? storage;
  final String? error;
  final VoidCallback onChanged;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final read = storage?.value;
    final isos = [
      for (final v in read?.volumes ?? const <Volume>[])
        if (v.kind == StoredKind.iso) v,
    ];
    final pools = {for (final v in isos) v.pool};
    final picked = form.iso == null ? null : (form.pool!, form.iso!);
    final on = isos.isNotEmpty;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (storage?.error case final error? when !storage!.isLoading)
          LoadFailed(
            "Couldn't read the host's ISOs",
            error,
            retryKey: 'retry-isos',
            onRetry: () => ref.invalidate(storageProvider(host!.id)),
          ),
        DropdownButtonFormField<(String, String)>(
          key: const ValueKey('iso'),
          initialValue: on ? picked : null,
          isExpanded: true,
          decoration: fieldDecoration('ISO', error).copyWith(
            helperText: host == null
                ? 'Pick a host first.'
                : read == null
                ? (storage!.isLoading ? 'Reading the ISOs…' : null)
                : on
                ? null
                : 'No ISO on this host yet.',
          ),
          items: [
            for (final v in isos)
              DropdownMenuItem(
                value: (v.pool, v.name),
                child: Text(
                  pools.length > 1 ? '${v.name} · ${v.pool}' : v.name,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
          ],
          onChanged: on
              ? (iso) {
                  form.pool = iso!.$1;
                  form.iso = iso.$2;
                  onChanged();
                }
              : null,
        ),
        if (read != null && !on)
          _AddButton(
            buttonKey: const ValueKey('add-iso-create'),
            label: 'Add an ISO',
            host: host!,
            storage: read,
          ),
      ],
    );
  }
}

/// Windows and Secure Boot.
class IsoOptions extends StatelessWidget {
  const IsoOptions({
    super.key,
    required this.form,
    required this.host,
    required this.storage,
    required this.onChanged,
  });

  final IsoForm form;
  final HostSummary? host;
  final HostStorage? storage;
  final VoidCallback onChanged;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      SwitchListTile(
        key: const ValueKey('secure-boot'),
        contentPadding: EdgeInsets.zero,
        title: const Text('Secure Boot'),
        subtitle: const Text('Off for an installer that is not signed.'),
        value: form.secureBoot,
        onChanged: (on) {
          form.secureBoot = on;
          onChanged();
        },
      ),
      SwitchListTile(
        key: const ValueKey('windows'),
        contentPadding: EdgeInsets.zero,
        title: const Text('Windows'),
        subtitle: const Text(
          'Tells Incus that it is Windows, and adds a TPM, which Windows 11 '
          'asks for.',
        ),
        value: form.windows,
        onChanged: (on) {
          form.windows = on;
          onChanged();
        },
      ),
      if (form.windows) ...[
        const Text(
          "Windows has no driver for the VM's disk. Add the virtio driver ISO "
          'and, once the VM is made, attach it under Storage, ISOs. Or use an '
          'ISO that has the driver.',
        ),
        const SizedBox(height: Space.sm),
        if (host case final host?)
          if (storage case final storage?)
            _AddButton(
              buttonKey: const ValueKey('add-driver-iso'),
              label: 'Add the driver ISO',
              name: 'virtio-win',
              host: host,
              storage: storage,
            ),
      ],
    ],
  );
}

/// Opens the dialog that puts an ISO on [host], over the form.
class _AddButton extends StatelessWidget {
  const _AddButton({
    required this.buttonKey,
    required this.label,
    required this.host,
    required this.storage,
    this.name = '',
  });

  /// On the button itself, not on its row.
  final Key buttonKey;
  final String label;
  final HostSummary host;
  final HostStorage storage;
  final String name;

  @override
  Widget build(BuildContext context) => Align(
    alignment: Alignment.centerLeft,
    child: TextButton.icon(
      key: buttonKey,
      icon: const Icon(Icons.add),
      label: Text(label),
      onPressed: storage.pools.isEmpty
          ? null
          : () => showDialog<void>(
              context: context,
              builder: (_) => AddIsoDialog([(host, storage)], name: name),
            ),
    ),
  );
}
