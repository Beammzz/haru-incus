import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import 'core/api.dart';
import 'core/session.dart';
import 'core/tokens.dart';
import 'features/auth/providers/auth_controller.dart';
import 'features/auth/widgets/login_page.dart';
import 'features/auth/widgets/settings_page.dart';
import 'features/cloud_init/widgets/snippet_page.dart';
import 'features/cloud_init/widgets/snippets_page.dart';
import 'features/create/widgets/create_page.dart';
import 'features/hosts/widgets/host_page.dart';
import 'features/hosts/widgets/hosts_page.dart';
import 'features/images/data/image_view.dart';
import 'features/images/widgets/images_page.dart';
import 'features/instances/data/instance_view.dart';
import 'features/instances/widgets/detail/instance_detail_page.dart';
import 'features/instances/widgets/instances_page.dart';
import 'features/networks/widgets/networks_page.dart';
import 'features/profiles/data/profile_target.dart';
import 'features/profiles/widgets/profile_page.dart';
import 'features/profiles/widgets/profiles_page.dart';
import 'features/projects/widgets/projects_page.dart';
import 'features/storage/widgets/storage_page.dart';
import 'features/keys/widgets/key_page.dart';
import 'features/keys/widgets/keys_page.dart';
import 'features/dashboard/widgets/dashboard_page.dart';
import 'features/editor/data/editor_target.dart';
import 'features/editor/widgets/yaml_page.dart';
import 'features/files/data/file_paths.dart';
import 'features/files/widgets/file_page.dart';
import 'features/shell_layout/widgets/route_tabs.dart';
import 'features/shell_layout/widgets/shell_layout.dart';
import 'features/terminal/providers/open_shells.dart';
import 'features/terminal/widgets/popout_page.dart';
import 'features/updates/widgets/updates_page.dart';

const _home = '/instances';

/// `/login`, `/instances`, `/create`, `/hosts`, `/storage`, `/networks`, `/profiles`, `/images`,
/// `/hosts/:h/profiles/:p` (with `/yaml`), `/projects`, `/hosts/:h`,
/// `/hosts/:h/instances/:n` (`?project=` outside of `default`), both with `/edit` for a file, `/dashboard`, `/updates`, `/settings`, `/settings/snippets` with
/// `/new` and `/:id`, and `/popout/hosts/:h/shell` + `/popout/hosts/:h/instances/:n`.
/// Signed out, everything goes to `/login` (remembering where it was
/// going); `/splash` while auth loads, and while the hub can't be asked.
final routerProvider = Provider<GoRouter>((ref) {
  final authChanged = ValueNotifier<int>(0);
  ref.listen(authProvider, (_, _) => authChanged.value++);
  ref.onDispose(authChanged.dispose);

  final router = GoRouter(
    initialLocation: _home,
    refreshListenable: authChanged,
    redirect: (context, state) => _redirect(ref.read(authProvider), state),
    routes: [
      GoRoute(path: '/', redirect: (_, _) => _home),
      GoRoute(path: '/splash', builder: (_, _) => const _Splash()),
      GoRoute(path: '/login', builder: (_, _) => const LoginPage()),
      GoRoute(
        path: '/popout/hosts/:h/shell',
        onExit: mayExitShellPage,
        pageBuilder: (_, state) {
          final hostId = state.pathParameters['h']!;
          return NoTransitionPage(
            key: ValueKey('popout:host:$hostId'),
            child: HostPopoutPage(hostId: hostId),
          );
        },
      ),
      GoRoute(
        path: '/popout/hosts/:h/instances/:n',
        onExit: mayExitShellPage,
        pageBuilder: (_, state) {
          final instance = (
            hostId: state.pathParameters['h']!,
            project: _project(state) ?? defaultProject,
            name: state.pathParameters['n']!,
          );
          return NoTransitionPage(
            key: ValueKey('popout:instance:${instance.key}'),
            child: InstancePopoutPage(
              instance: instance,
              initialView: state.uri.queryParameters['view'],
            ),
          );
        },
      ),
      ShellRoute(
        builder: (context, state, child) => ShellLayout(
          location: state.matchedLocation,
          project: state.uri.queryParameters['project'],
          terminal: _hasTerminal(state),
          child: child,
        ),
        routes: [
          GoRoute(
            path: '/instances',
            pageBuilder: (_, _) =>
                const NoTransitionPage(child: InstancesPage()),
          ),
          GoRoute(
            path: '/create',
            pageBuilder: (_, state) => NoTransitionPage(
              child: CreatePage(preset: imagePreset(state.uri.queryParameters)),
            ),
          ),
          GoRoute(
            path: '/hosts',
            pageBuilder: (_, _) => const NoTransitionPage(child: HostsPage()),
          ),
          GoRoute(
            path: '/hosts/:h',
            onExit: mayExitShellPage,
            pageBuilder: (_, state) {
              final hostId = state.pathParameters['h']!;
              return NoTransitionPage(
                // One page per host; changing its tab keeps the state.
                key: ValueKey('host:$hostId'),
                child: HostPage(
                  hostId: hostId,
                  tab: state.uri.queryParameters['tab'],
                  folder: state.uri.queryParameters['path'],
                ),
              );
            },
            routes: [_editor],
          ),
          GoRoute(
            path: '/hosts/:h/instances/:n',
            onExit: mayExitShellPage,
            pageBuilder: (_, state) {
              final instance = (
                hostId: state.pathParameters['h']!,
                project: _project(state) ?? defaultProject,
                name: state.pathParameters['n']!,
              );
              // The YAML editor lies on the Config tab, to which it goes back:
              // tabs can't be changed under a page that covers them.
              final underYaml = switch (state.uri.pathSegments) {
                [_, _, _, _, 'yaml'] => true,
                _ => false,
              };
              return NoTransitionPage(
                // One page per instance; changing its tab keeps the state.
                key: ValueKey('instance:${instance.key}'),
                child: InstanceDetailPage(
                  instance: instance,
                  tab: underYaml ? 'config' : state.uri.queryParameters['tab'],
                  view: state.uri.queryParameters['view'],
                  folder: state.uri.queryParameters['path'],
                ),
              );
            },
            routes: [_editor, _yaml],
          ),
          GoRoute(
            path: '/storage',
            pageBuilder: (_, state) => NoTransitionPage(
              child: StoragePage(
                tab: state.uri.queryParameters['tab'],
                hostId: state.uri.queryParameters['host'],
              ),
            ),
          ),
          GoRoute(
            path: '/networks',
            pageBuilder: (_, state) => NoTransitionPage(
              child: NetworksPage(hostId: state.uri.queryParameters['host']),
            ),
          ),
          GoRoute(
            path: '/profiles',
            pageBuilder: (_, state) => NoTransitionPage(
              child: ProfilesPage(hostId: state.uri.queryParameters['host']),
            ),
          ),
          GoRoute(
            path: '/hosts/:h/profiles/:p',
            pageBuilder: (_, state) {
              final profile = _profile(state);
              return NoTransitionPage(
                key: ValueKey('profile:$profile'),
                child: ProfilePage(profile: profile),
              );
            },
            routes: [_profileYaml],
          ),
          GoRoute(
            path: '/images',
            pageBuilder: (_, state) => NoTransitionPage(
              child: ImagesPage(hostId: state.uri.queryParameters['host']),
            ),
          ),
          GoRoute(
            path: '/projects',
            pageBuilder: (_, state) => NoTransitionPage(
              child: ProjectsPage(hostId: state.uri.queryParameters['host']),
            ),
          ),
          GoRoute(
            path: '/dashboard',
            pageBuilder: (_, _) =>
                const NoTransitionPage(child: DashboardPage()),
          ),
          GoRoute(
            path: '/updates',
            pageBuilder: (_, _) => const NoTransitionPage(child: UpdatesPage()),
          ),
          GoRoute(
            path: '/settings',
            pageBuilder: (_, _) =>
                const NoTransitionPage(child: SettingsPage()),
          ),
          GoRoute(
            path: '/settings/keys',
            pageBuilder: (_, _) => const NoTransitionPage(child: KeysPage()),
          ),
          GoRoute(
            path: '/settings/keys/:id',
            pageBuilder: (_, state) {
              // No key has the id 0: the page says it no longer exists.
              final id = int.tryParse(state.pathParameters['id']!) ?? 0;
              return NoTransitionPage(
                key: ValueKey('key:$id'),
                child: KeyPage(id: id),
              );
            },
          ),
          GoRoute(
            path: '/settings/snippets',
            pageBuilder: (_, _) =>
                const NoTransitionPage(child: SnippetsPage()),
          ),
          GoRoute(
            path: '/settings/snippets/new',
            onExit: mayExitSnippetPage,
            pageBuilder: (_, _) => const NoTransitionPage(
              key: ValueKey('snippet:new'),
              child: SnippetPage(),
            ),
          ),
          GoRoute(
            path: '/settings/snippets/:id',
            onExit: mayExitSnippetPage,
            pageBuilder: (_, state) {
              // No snippet has the id 0: the hub says so.
              final id = int.tryParse(state.pathParameters['id']!) ?? 0;
              return NoTransitionPage(
                key: ValueKey('snippet:$id'),
                child: SnippetPage(id: id),
              );
            },
          ),
        ],
      ),
    ],
  );
  ref.onDispose(router.dispose);
  return router;
});

/// The editor of a file, above the page of its instance or host: that stays
/// there, with its shell.
final _editor = GoRoute(
  path: 'edit',
  onExit: mayExitFilePage,
  pageBuilder: (_, state) {
    final query = state.uri.queryParameters;
    final owner = (
      hostId: state.pathParameters['h']!,
      project: _project(state),
      instance: state.pathParameters['n'],
    );
    final folder = cleanFolder(query['path']);
    final file = query['file'] ?? '';
    return NoTransitionPage(
      key: ValueKey('file:$owner:${joinPath(folder, file)}'),
      child: FilePage(owner: owner, folder: folder, name: file),
    );
  },
);

/// The YAML editor of an instance, above its page.
final _yaml = GoRoute(
  path: 'yaml',
  onExit: mayExitYamlPage,
  pageBuilder: (_, state) {
    final instance = (
      hostId: state.pathParameters['h']!,
      project: _project(state) ?? defaultProject,
      name: state.pathParameters['n']!,
    );
    return NoTransitionPage(
      key: ValueKey('yaml:${instance.key}'),
      child: Consumer(
        builder: (_, ref, _) => YamlPage(
          target: InstanceTarget(ref.watch(apiProvider).instances, instance),
          title: instance.name,
          backPath: instancePath(instance, tab: 'config'),
        ),
      ),
    );
  },
);

/// The YAML editor of a profile, above its page.
final _profileYaml = GoRoute(
  path: 'yaml',
  onExit: mayExitYamlPage,
  pageBuilder: (_, state) {
    final profile = _profile(state);
    return NoTransitionPage(
      key: ValueKey('yaml:$profile'),
      child: Consumer(
        builder: (_, ref, _) => YamlPage(
          target: ProfileTarget(ref.watch(apiProvider).profiles, profile),
          title: profile.profile,
          backPath: profilePath(profile),
        ),
      ),
    );
  },
);

ProfileRef _profile(GoRouterState state) => (
  hostId: state.pathParameters['h']!,
  project: switch (state.uri.queryParameters['project']) {
    null || '' => defaultProject,
    final name => name,
  },
  profile: state.pathParameters['p']!,
);

/// The project of an instance's page, null for `default`.
String? _project(GoRouterState state) {
  if (!state.pathParameters.containsKey('n')) return null;
  return switch (state.uri.queryParameters['project']) {
    '' || defaultProject => null,
    final name => name,
  };
}

/// Whether the page is at its tab with a terminal.
bool _hasTerminal(GoRouterState state) {
  if (state.matchedLocation.endsWith('/edit') &&
      state.uri.queryParameters.containsKey('file')) {
    return false;
  }
  if (state.pathParameters.containsKey('p')) return false;
  final List<PageTab> tabs;
  if (state.pathParameters.containsKey('n')) {
    tabs = DetailTab.values;
  } else if (state.pathParameters.containsKey('h')) {
    tabs = HostTab.values;
  } else {
    return false;
  }
  return pageTab(tabs, state.uri.queryParameters['tab']).isTerminal;
}

String? _redirect(AsyncValue<AuthState> auth, GoRouterState state) {
  final at = state.matchedLocation;
  final from = state.uri.queryParameters['from'];
  // Where to go after signing in: the page asked for, if it's one of ours.
  final target = at == '/splash' || at == '/login'
      ? (from != null && from.startsWith('/') && !from.startsWith('//')
            ? from
            : _home)
      : state.uri.toString();
  final carry = target == _home ? '' : '?from=${Uri.encodeComponent(target)}';

  if (auth.isLoading && !auth.hasValue || auth.value is Unreachable) {
    return at == '/splash' ? null : '/splash$carry';
  }
  if (auth.value is! SignedIn) {
    return at == '/login' ? null : '/login$carry';
  }
  return at == '/splash' || at == '/login' ? target : null;
}

class _Splash extends ConsumerWidget {
  const _Splash();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final auth = ref.watch(authProvider);
    return Scaffold(
      body: Center(
        child: switch (auth.value) {
          Unreachable(:final error) when !auth.isLoading => Padding(
            padding: const EdgeInsets.all(Space.xl),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              spacing: Space.lg,
              children: [
                Text(errorMessage(error), textAlign: TextAlign.center),
                FilledButton(
                  key: const ValueKey('retry'),
                  onPressed: () => ref.invalidate(authProvider),
                  child: const Text('Try again'),
                ),
                if (ref.watch(authModeProvider) == AuthMode.bearer)
                  TextButton(
                    key: const ValueKey('to-sign-in'),
                    onPressed: ref.read(authProvider.notifier).toSignIn,
                    child: const Text('Sign in again or change the server'),
                  ),
              ],
            ),
          ),
          _ => const CircularProgressIndicator(),
        },
      ),
    );
  }
}
