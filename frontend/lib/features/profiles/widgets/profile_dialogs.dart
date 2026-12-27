import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/app_messenger.dart';
import '../../../core/confirm_name_dialog.dart';
import '../../../core/form_fields.dart';
import '../../../core/format.dart';
import '../../../core/reauth.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../instances/data/instance_view.dart';
import '../../shell_layout/widgets/host_list_page.dart';
import '../../storage/data/storage_view.dart' show nameInProject;
import '../../storage/providers/volume_actions.dart';
import '../../storage/widgets/job_dialog.dart';
import '../data/profile_target.dart';
import '../providers/profiles_provider.dart';

/// Goes to a page once something is done, unless another one than this is open
/// by then.
void Function(String path) _goFrom(BuildContext context) {
  final router = GoRouter.of(context);
  Uri now() => router.routerDelegate.currentConfiguration.uri;
  final from = now();
  return (path) {
    if (now() == from) router.go(path);
  };
}

/// What can be done with a profile as a whole. [users] are the instances that
/// have it, as far as they are known.
class ProfileMenu extends ConsumerWidget {
  const ProfileMenu({
    super.key,
    required this.profile,
    required this.enabled,
    required this.users,
  });

  final ProfileRef profile;
  final bool enabled;
  final List<ProfileUser> users;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    void name({required bool rename}) => showDialog<void>(
      context: context,
      builder: (_) => ProfileNameDialog(profile, rename: rename),
    );
    final names = [for (final u in users) nameInProject(u.project, u.name)];
    return PopupMenuButton<VoidCallback>(
      key: const ValueKey('profile-actions'),
      tooltip: 'Actions for ${profile.profile}',
      enabled: enabled,
      // Over the sidebar too: a press there closes it.
      useRootNavigator: true,
      onSelected: (run) => run(),
      itemBuilder: (_) => [
        rowAction(context, 'copy-profile', 'Copy', () => name(rename: false)),
        // Incus gives `default` to whatever names no profile.
        if (profile.profile != 'default') ...[
          rowAction(
            context,
            'rename-profile',
            'Rename',
            () => name(rename: true),
          ),
          rowAction(
            context,
            'delete-profile',
            'Delete',
            () => _delete(context, ref),
            off: users.isEmpty ? null : 'Used by ${usedBy(names, const [])}',
          ),
        ],
      ],
    );
  }

  Future<void> _delete(BuildContext context, WidgetRef ref) async {
    // This menu may be gone before the job ends.
    final actions = ref.read(volumeActionsProvider);
    final api = ref.read(apiProvider).profiles;
    final say = failureSayer(context);
    final go = _goFrom(context);
    final (:hostId, project: _, profile: name) = profile;
    final host = ref.read(hostsByIdProvider)[hostId]?.name ?? hostId;
    final sure = await showDialog<bool>(
      context: context,
      builder: (_) => ConfirmNameDialog(
        name: name,
        action: 'Delete',
        text: ["This deletes the profile $name on $host. It can't be undone."],
      ),
    );
    if (sure != true || !context.mounted) return;
    try {
      // The hub looks again whether an instance has it meanwhile.
      final done = await withFreshCode(
        context,
        ref,
        () => actions.run(
          hostId,
          (_) => api.deleteProfile(
            host: hostId,
            project: profile.queryProject,
            profile: name,
          ),
        ),
        reason:
            'The profile sets something, so deleting it needs a fresh code.',
      );
      if (done) go(profilesPath(host: hostId));
    } on Object catch (error) {
      say("Couldn't delete $name: ${errorMessage(error)}");
    }
  }
}

/// A new, empty profile on one of some hosts. Its page then fills it.
class CreateProfileDialog extends ConsumerStatefulWidget {
  const CreateProfileDialog(this.hosts, {super.key});

  final List<HostSummary> hosts;

  @override
  ConsumerState<CreateProfileDialog> createState() =>
      _CreateProfileDialogState();
}

class _CreateProfileDialogState extends ConsumerState<CreateProfileDialog> {
  late String _host = widget.hosts.first.id;
  String _project = defaultProject;
  String _name = '';
  String _description = '';

  /// Goes to the one that is made.
  VoidCallback? _open;

  @override
  Widget build(BuildContext context) {
    // A project with profiles of its own has a `default` one at least; what is
    // made for another lands in `default`.
    final projects = {
      defaultProject,
      for (final p
          in ref.watch(profilesProvider(_host)).value ??
              const <ProfileSummary>[])
        p.project,
    };
    final project = projects.contains(_project) ? _project : defaultProject;
    return JobDialog(
      title: 'Create profile',
      action: 'Create',
      hostId: _host,
      ready: _name.trim().isNotEmpty,
      start: () {
        final api = ref.read(apiProvider).profiles;
        final made = (hostId: _host, project: project, profile: _name.trim());
        final description = _description.trim();
        final body = NewProfile(
          name: made.profile,
          description: description.isEmpty ? null : description,
        );
        final go = _goFrom(context);
        _open = () => go(profilePath(made));
        return (_) => api.createProfile(
          host: made.hostId,
          project: made.queryProject,
          body: body,
        );
      },
      onDone: () => _open?.call(),
      children: (enabled) => [
        DropdownButtonFormField<String>(
          key: const ValueKey('profile-host'),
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
          onChanged: enabled
              ? (id) => setState(() {
                  _host = id!;
                  _project = defaultProject;
                })
              : null,
        ),
        if (projects.length > 1)
          DropdownButtonFormField<String>(
            key: const ValueKey('profile-project'),
            initialValue: project,
            isExpanded: true,
            decoration: fieldDecoration('Project', null),
            items: [
              for (final name in projects)
                DropdownMenuItem(
                  value: name,
                  child: Text(name, overflow: TextOverflow.ellipsis),
                ),
            ],
            onChanged: enabled
                ? (name) => setState(() => _project = name!)
                : null,
          ),
        TextFormField(
          key: const ValueKey('profile-name'),
          enabled: enabled,
          autocorrect: false,
          enableSuggestions: false,
          decoration: fieldDecoration('Name', null),
          onChanged: (text) => setState(() => _name = text),
        ),
        TextFormField(
          key: const ValueKey('profile-description'),
          enabled: enabled,
          decoration: fieldDecoration('Description', null),
          onChanged: (text) => setState(() => _description = text),
        ),
      ],
    );
  }
}

/// The new name of a copy of [profile], or of itself.
class ProfileNameDialog extends ConsumerStatefulWidget {
  const ProfileNameDialog(this.profile, {super.key, required this.rename});

  final ProfileRef profile;
  final bool rename;

  @override
  ConsumerState<ProfileNameDialog> createState() => _ProfileNameDialogState();
}

class _ProfileNameDialogState extends ConsumerState<ProfileNameDialog> {
  String _name = '';

  /// Goes to the one of the new name.
  VoidCallback? _open;

  @override
  Widget build(BuildContext context) {
    final ProfileNameDialog(:profile, :rename) = widget;
    final name = _name.trim();
    return JobDialog(
      title: '${rename ? 'Rename' : 'Copy'} ${profile.profile}',
      action: rename ? 'Rename' : 'Copy',
      hostId: profile.hostId,
      codeReason: rename
          ? 'The profile sets something, so renaming it needs a fresh code.'
          : 'This gives more access to the host.',
      ready: name.isNotEmpty && name != profile.profile,
      start: () {
        final api = ref.read(apiProvider).profiles;
        final body = ProfileName(name: name);
        final go = _goFrom(context);
        final made = (
          hostId: profile.hostId,
          project: profile.project,
          profile: name,
        );
        _open = () => go(profilePath(made));
        return (_) => rename
            ? api.renameProfile(
                host: profile.hostId,
                project: profile.queryProject,
                profile: profile.profile,
                body: body,
              )
            : api.copyProfile(
                host: profile.hostId,
                project: profile.queryProject,
                profile: profile.profile,
                body: body,
              );
      },
      onDone: () => _open?.call(),
      children: (enabled) => [
        TextFormField(
          key: const ValueKey('profile-name'),
          enabled: enabled,
          autocorrect: false,
          enableSuggestions: false,
          autofocus: true,
          decoration: fieldDecoration(
            rename ? 'New name' : 'Name of the copy',
            null,
          ),
          onChanged: (text) => setState(() => _name = text),
        ),
      ],
    );
  }
}
