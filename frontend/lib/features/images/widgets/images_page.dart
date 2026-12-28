import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/format.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../shell_layout/widgets/host_list_page.dart';
import '../data/image_view.dart';
import '../providers/images_provider.dart';
import 'image_dialogs.dart';
import 'upload_dialog.dart';

/// The images every host keeps: `/images?host=`.
class ImagesPage extends ConsumerWidget {
  const ImagesPage({super.key, this.hostId});

  /// The `host` of the URL.
  final String? hostId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final hosts = ref.watch(hostsProvider);
    final picked = pickHosts(hosts.value ?? const [], hostId);
    final reads = [
      for (final host in picked.online)
        (host: host, state: ref.watch(imagesProvider(host.id))),
    ];
    final images = [
      for (final (:host, :state) in reads)
        for (final image in state.value ?? const <LocalImage>[]) (host, image),
    ];
    // Where one can be put: asked, and answered.
    final answered = [
      for (final (:host, :state) in reads)
        if (state.hasValue) host,
    ];
    final projects = images.any((i) => i.$2.queryProject != null);
    String orDash(String text) => text.isEmpty ? '—' : text;
    return HostListPage<List<LocalImage>>(
      title: 'Images',
      actions: [
        if (answered.isNotEmpty)
          FilledButton(
            key: const ValueKey('upload-image'),
            onPressed: () => showDialog<void>(
              context: context,
              builder: (_) => UploadImageDialog(answered),
            ),
            child: const Text('Upload image'),
          ),
      ],
      hosts: hosts,
      wanted: hostId,
      reads: reads,
      onHost: (host) => context.go(imagesPath(host: host)),
      onRetry: (host) => ref.invalidate(imagesProvider(host)),
      onRetryHosts: () => ref.invalidate(hostsProvider),
      list: images.isEmpty
          ? null
          : ListedRows(
              columns: [
                const ListedColumn('Name', mono: true),
                const ListedColumn('Host'),
                if (projects) const ListedColumn('Project', mono: true),
                const ListedColumn('Description'),
                const ListedColumn('Type'),
                const ListedColumn('Architecture', mono: true),
                const ListedColumn('Size'),
                const ListedColumn('Created'),
              ],
              rows: [
                for (final (host, image) in images)
                  (
                    id:
                        'image:${host.id}/${image.project}/'
                        '${image.fingerprint}',
                    cells: [
                      image.name,
                      host.name,
                      if (projects) image.project,
                      orDash(image.description),
                      image.cached
                          ? '${image.kindText} · cached'
                          : image.kindText,
                      orDash(image.architecture),
                      formatBytes(image.size),
                      image.createdAt == null
                          ? '—'
                          : formatDate(image.createdAt!),
                    ],
                  ),
              ],
              menu: (i) => ImageMenu(host: images[i].$1, image: images[i].$2),
            ),
      empty: 'No images yet.',
    );
  }
}
