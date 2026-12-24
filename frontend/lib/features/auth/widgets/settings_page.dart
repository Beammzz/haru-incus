import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/session.dart';
import '../../../core/version.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../providers/auth_controller.dart';

/// Sign out and app info. Registries and sessions come later.
class SettingsPage extends ConsumerWidget {
  const SettingsPage({super.key});

  Future<void> _signOut(BuildContext context, WidgetRef ref) async {
    final messenger = ScaffoldMessenger.of(context);
    try {
      await ref.read(authProvider.notifier).logout();
    } on Object catch (error) {
      messenger.showSnackBar(
        SnackBar(content: Text('Still signed in: ${errorMessage(error)}')),
      );
    }
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final auth = ref.watch(authProvider).value;
    final user = auth is SignedIn ? auth.user.username : null;
    final server = ref.watch(sessionProvider).serverUrl;
    return ListView(
      children: [
        const PageHeader(title: 'Settings'),
        _Section(
          title: 'Account',
          children: [
            ListTile(
              leading: const Icon(Icons.person_outline),
              title: Text(user ?? '—'),
              subtitle: const Text('Signed in'),
            ),
            if (server != null)
              ListTile(
                leading: const Icon(Icons.dns_outlined),
                title: Text(server),
                subtitle: const Text('Server'),
              ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 8, 16, 16),
              child: Align(
                alignment: Alignment.centerLeft,
                child: OutlinedButton.icon(
                  onPressed: () => _signOut(context, ref),
                  icon: const Icon(Icons.logout),
                  label: const Text('Sign out'),
                ),
              ),
            ),
          ],
        ),
        _Section(
          title: 'Cloud-init',
          children: [
            ListTile(
              key: const ValueKey('snippets'),
              leading: const Icon(Icons.description_outlined),
              title: const Text('Snippets'),
              subtitle: const Text('Saved cloud-init texts, for every host'),
              trailing: const Icon(Icons.chevron_right),
              onTap: () => context.go('/settings/snippets'),
            ),
          ],
        ),
        _Section(
          title: 'Access',
          children: [
            ListTile(
              key: const ValueKey('api-keys'),
              leading: const Icon(Icons.key_outlined),
              title: const Text('API keys'),
              subtitle: const Text('Keys for scripts and AI agents'),
              trailing: const Icon(Icons.chevron_right),
              onTap: () => context.go('/settings/keys'),
            ),
          ],
        ),
        const _Section(
          title: 'About',
          children: [
            ListTile(
              leading: Icon(Icons.info_outline),
              title: Text('incus-ui $appVersion'),
              subtitle: Text('API ${IncusUiApi.apiVersion}'),
            ),
          ],
        ),
      ],
    );
  }
}

class _Section extends StatelessWidget {
  const _Section({required this.title, required this.children});

  final String title;
  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(24, 0, 24, 24),
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 640),
        child: Card(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 16, 16, 4),
                child: Text(title, style: theme.textTheme.titleSmall),
              ),
              ...children,
            ],
          ),
        ),
      ),
    );
  }
}
