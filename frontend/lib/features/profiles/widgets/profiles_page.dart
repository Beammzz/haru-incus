import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/format.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../instances/data/instance_view.dart';
import '../../shell_layout/widgets/host_list_page.dart';
import '../../storage/data/storage_view.dart' show nameInProject;
import '../data/profile_target.dart';
import '../providers/profiles_provider.dart';
import 'profile_dialogs.dart';

/// The profiles of every host: `/profiles?host=`.
class ProfilesPage extends ConsumerWidget {
  const ProfilesPage({super.key, this.hostId});

  /// The `host` of the URL.
  final String? hostId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final hosts = ref.watch(hostsProvider);
    final picked = pickHosts(hosts.value ?? const [], hostId);
    final reads = [
      for (final host in picked.online)
        (host: host, state: ref.watch(profilesProvider(host.id))),
    ];
    final profiles = [
      for (final (:host, :state) in reads)
        for (final p in state.value ?? const <ProfileSummary>[]) (host, p),
    ];
    // Where one can be made: asked, and answered.
    final answered = [
      for (final (:host, :state) in reads)
        if (state.hasValue) host,
    ];
    final projects = profiles.any((p) => p.$2.project != defaultProject);
    String orDash(String text) => text.isEmpty ? '—' : text;
    return HostListPage<List<ProfileSummary>>(
      title: 'Profiles',
      actions: [
        if (answered.isNotEmpty)
          FilledButton(
            key: const ValueKey('create-profile'),
            onPressed: () => showDialog<void>(
              context: context,
              builder: (_) => CreateProfileDialog(answered),
            ),
            child: const Text('Create profile'),
          ),
      ],
      hosts: hosts,
      wanted: hostId,
      reads: reads,
      onHost: (host) => context.go(profilesPath(host: host)),
      onRetry: (host) => ref.invalidate(profilesProvider(host)),
      onRetryHosts: () => ref.invalidate(hostsProvider),
      list: profiles.isEmpty
          ? null
          : ListedRows(
              columns: [
                const ListedColumn('Name', mono: true),
                const ListedColumn('Host'),
                if (projects) const ListedColumn('Project', mono: true),
                const ListedColumn('Description'),
                const ListedColumn('Devices', mono: true),
                const ListedColumn('Used by', mono: true),
              ],
              rows: [
                for (final (host, p) in profiles)
                  (
                    id: 'profile:${host.id}/${p.project}/${p.name}',
                    cells: [
                      p.name,
                      host.name,
                      if (projects) p.project,
                      orDash(p.description),
                      orDash(p.devices.join(', ')),
                      usedBy([
                        for (final user in p.usedBy)
                          nameInProject(user.project, user.name),
                      ], const []),
                    ],
                  ),
              ],
              onOpen: (i) {
                final (host, p) = profiles[i];
                context.go(
                  profilePath((
                    hostId: host.id,
                    project: p.project,
                    profile: p.name,
                  )),
                );
              },
            ),
      empty: 'No profiles yet.',
    );
  }
}
