import 'package:collection/collection.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/section.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../editor/providers/editor_provider.dart';
import '../../editor/widgets/editor_sections.dart';
import '../../hosts/data/host_view.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../instances/data/instance_view.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../../shell_layout/widgets/route_tabs.dart';
import '../../storage/data/storage_view.dart' show nameInProject;
import '../data/profile_target.dart';
import '../providers/profiles_provider.dart';
import 'profile_dialogs.dart';

/// One profile: what uses it, and what it sets. `/hosts/:h/profiles/:p`.
class ProfilePage extends ConsumerWidget {
  const ProfilePage({super.key, required this.profile});

  final ProfileRef profile;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final target = ProfileTarget(ref.watch(apiProvider).profiles, profile);
    final online =
        ref.watch(hostsByIdProvider)[profile.hostId]?.isOnline != false;
    final read = ref.watch(editorProvider(target));
    final gone = read.hasError && errorCode(read.error!) == 'not_found';
    final list = ref.watch(profilesProvider(profile.hostId));
    final users = list.value
        ?.firstWhereOrNull(
          (p) => p.project == profile.project && p.name == profile.profile,
        )
        ?.usedBy;
    final back = profilesPath(host: profile.hostId);
    final edge = pageEdge(context);
    return PageBack(
      toFirstTab: null,
      list: back,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          PageHeader(
            title: profile.profile,
            mono: true,
            back: IconButton(
              key: const ValueKey('back'),
              tooltip: 'Back',
              icon: const Icon(Icons.arrow_back),
              onPressed: () => context.go(back),
            ),
            actions: [
              if (!gone)
                ProfileMenu(
                  profile: profile,
                  enabled: online,
                  users: users ?? const [],
                ),
            ],
          ),
          Expanded(
            child: gone
                ? const Center(child: Text('This profile no longer exists.'))
                : ListView(
                    padding: EdgeInsets.fromLTRB(edge, 0, edge, edge),
                    children: [
                      Center(
                        child: ConstrainedBox(
                          constraints: const BoxConstraints(
                            maxWidth: Widths.pageWide,
                          ),
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.stretch,
                            spacing: Space.lg,
                            children: [
                              if (users != null)
                                _UsedBy(hostId: profile.hostId, users: users)
                              else if (online && list.hasError)
                                Text(
                                  "Couldn't read what uses it: "
                                  '${errorMessage(list.error!)}',
                                  style: TextStyle(
                                    color: Theme.of(context).colorScheme.error,
                                  ),
                                ),
                              EditorSections(target: target),
                            ],
                          ),
                        ),
                      ),
                    ],
                  ),
          ),
        ],
      ),
    );
  }
}

/// The instances of every project that have it, each leading to its page.
class _UsedBy extends StatelessWidget {
  const _UsedBy({required this.hostId, required this.users});

  final String hostId;
  final List<ProfileUser> users;

  @override
  Widget build(BuildContext context) => Section(
    title: 'Used by',
    rows: true,
    children: [
      if (users.isEmpty)
        const Padding(
          padding: EdgeInsets.all(Space.lg),
          child: Text('No instance uses it.'),
        ),
      for (final user in users)
        InkWell(
          key: ValueKey('user:${nameInProject(user.project, user.name)}'),
          onTap: () => context.go(
            instancePath((
              hostId: hostId,
              project: user.project,
              name: user.name,
            )),
          ),
          child: ConstrainedBox(
            constraints: BoxConstraints(
              minHeight: isDense(context) ? Sizes.rowDense : Sizes.row,
            ),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: Space.lg),
              child: Row(
                spacing: Space.md,
                children: [
                  Expanded(
                    child: Text(
                      nameInProject(user.project, user.name),
                      style: codeStyle,
                    ),
                  ),
                  const Icon(Icons.chevron_right, size: Sizes.icon),
                ],
              ),
            ),
          ),
        ),
    ],
  );
}
