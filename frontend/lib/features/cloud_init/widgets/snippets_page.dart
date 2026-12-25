import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/format.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../create/widgets/rows.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../providers/snippets_provider.dart';
import 'save_snippet.dart';

/// `/settings/snippets`: the saved cloud-init texts.
class SnippetsPage extends ConsumerWidget {
  const SnippetsPage({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final snippets = ref.watch(snippetsProvider);
    final side = pageEdge(context);
    return PopScope(
      // Android's Back: one level up, not out of the app.
      canPop: false,
      onPopInvokedWithResult: (popped, _) {
        if (!popped) context.go('/settings');
      },
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          PageHeader(
            title: 'Snippets',
            back: IconButton(
              key: const ValueKey('back'),
              tooltip: 'Settings',
              icon: const Icon(Icons.arrow_back),
              onPressed: () => context.go('/settings'),
            ),
            actions: [
              FilledButton.icon(
                key: const ValueKey('snippet-new'),
                onPressed: () => context.go('/settings/snippets/new'),
                icon: const Icon(Icons.add),
                label: const Text('New'),
              ),
            ],
          ),
          Expanded(
            child: ListView(
              padding: EdgeInsets.fromLTRB(side, 0, side, Space.xl),
              children: [
                Align(
                  alignment: Alignment.topLeft,
                  child: ConstrainedBox(
                    constraints: const BoxConstraints(maxWidth: Widths.page),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        const Text(snippetsReadable),
                        const SizedBox(height: Space.lg),
                        if (snippets.error case final error?
                            when !snippets.isLoading)
                          LoadFailed(
                            "Couldn't load the snippets",
                            error,
                            retryKey: 'retry-snippets',
                            onRetry: () => ref.invalidate(snippetsProvider),
                          )
                        else if (snippets.value case final list?)
                          if (list.isEmpty)
                            const Text(
                              'No snippets yet. Add one with New, or with '
                              '"Save as snippet" when you create.',
                            )
                          else
                            Card(
                              clipBehavior: Clip.antiAlias,
                              child: Column(
                                children: [
                                  for (final snippet in list)
                                    ListTile(
                                      title: Text(snippet.name),
                                      subtitle: Text(
                                        'Changed ${ago(snippet.updatedAt)}',
                                      ),
                                      trailing: const Icon(Icons.chevron_right),
                                      onTap: () => context.go(
                                        '/settings/snippets/${snippet.id}',
                                      ),
                                    ),
                                ],
                              ),
                            )
                        else
                          const Center(child: CircularProgressIndicator()),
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
