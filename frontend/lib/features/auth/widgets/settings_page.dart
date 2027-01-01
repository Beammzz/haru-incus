import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/app_name.dart';
import '../../../core/section.dart';
import '../../../core/session.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../../core/version.dart';
import '../../dashboard/widgets/metrics_settings.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../providers/auth_controller.dart';

/// The account, and what goes for the whole hub.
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
              padding: const EdgeInsets.all(Space.lg),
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
        const _Section(title: 'Metrics', children: [MetricsSettingsRows()]),
        const _Section(
          title: 'About',
          children: [
            ListTile(
              leading: Icon(Icons.info_outline),
              title: Text('$appName $appVersion'),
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
    final edge = pageEdge(context);
    return Padding(
      padding: EdgeInsets.fromLTRB(edge, 0, edge, Space.lg),
      child: Align(
        alignment: Alignment.topLeft,
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: Widths.page),
          child: Section(title: title, rows: true, children: children),
        ),
      ),
    );
  }
}
