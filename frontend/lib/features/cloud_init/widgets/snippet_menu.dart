import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/confirm.dart';
import '../../create/widgets/rows.dart';
import '../data/cloud_config.dart';
import '../providers/snippets_provider.dart';

const snippetsReadable =
    "Snippets are stored readable on the hub. Don't put passwords in them.";

/// Saves [text] as [name]: as the snippet [id], or as a new one. If the hub
/// says that the name is taken, asks whether to replace that snippet, which
/// then stands in for [id]. Null if not.
Future<Snippet?> saveSnippet(
  BuildContext context,
  CloudInitClient client, {
  int? id,
  required String name,
  required String text,
}) async {
  // Trimmed as the hub does, so that a taken one is found in its list.
  final body = SnippetRequest(name: name.trim(), text: text);
  try {
    return id == null
        ? await client.createSnippet(body: body)
        : await client.updateSnippet(id: id, body: body);
  } on Object catch (error) {
    if (errorCode(error) != 'conflict') rethrow;
    final other = (await client.listSnippets())
        .where((snippet) => snippet.name == body.name)
        .firstOrNull;
    if (other == null || !context.mounted) rethrow;
    final replace = await confirm(
      context,
      title: 'Replace “${other.name}”?',
      text: id == null
          ? 'There is already a snippet with this name. Its text is '
                'overwritten.'
          : 'There is already a snippet with this name. It is overwritten, '
                'and the one you are editing takes its place.',
      action: 'Replace',
    );
    if (!replace) return null;
    final saved = await client.updateSnippet(id: other.id, body: body);
    // Only now: if this fails, both are still there.
    if (id != null) await client.deleteSnippet(id: id);
    return saved;
  }
}

/// "Load snippet" and "Save as snippet" for a cloud-init [text].
class SnippetMenu extends ConsumerStatefulWidget {
  const SnippetMenu({super.key, required this.text, required this.onLoad});

  final String text;

  /// Gets a snippet's text, once it may take the place of [text].
  final ValueChanged<String> onLoad;

  @override
  ConsumerState<SnippetMenu> createState() => _SnippetMenuState();
}

class _SnippetMenuState extends ConsumerState<SnippetMenu> {
  bool _busy = false;
  String? _error;

  Future<void> _load() async {
    final picked = await showDialog<SnippetSummary>(
      context: context,
      builder: (_) => const _LoadDialog(),
    );
    if (picked == null || !mounted) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final client = ref.read(apiProvider).cloudInit;
      final snippet = await client.getSnippet(id: picked.id);
      if (!mounted) return;
      final last = ref.read(lastSnippetProvider);
      // As it is now: it may have been typed in while the snippet was read.
      if (widget.text != emptyCloudConfig && widget.text != last.value) {
        final replace = await confirm(
          context,
          title: 'Replace what you typed?',
          text: 'The snippet “${snippet.name}” takes the place of the text.',
          action: 'Replace',
        );
        if (!replace || !mounted) return;
      }
      last.value = snippet.text;
      widget.onLoad(snippet.text);
    } on Object catch (error) {
      if (mounted) {
        setState(
          () => _error = "Couldn't load the snippet: ${errorMessage(error)}",
        );
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _saveAs() async {
    setState(() => _error = null);
    final text = widget.text;
    final last = ref.read(lastSnippetProvider);
    final messenger = ScaffoldMessenger.of(context);
    final saved = await showDialog<Snippet>(
      context: context,
      builder: (_) => _SaveDialog(text),
    );
    if (saved == null) return;
    last.value = text;
    messenger.showSnackBar(
      SnackBar(content: Text('Saved snippet “${saved.name}”.')),
    );
  }

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      Wrap(
        spacing: 8,
        runSpacing: 8,
        children: [
          OutlinedButton.icon(
            key: const ValueKey('snippet-load'),
            onPressed: _busy ? null : _load,
            icon: const Icon(Icons.file_open_outlined),
            label: const Text('Load snippet'),
          ),
          OutlinedButton.icon(
            key: const ValueKey('snippet-save-as'),
            onPressed: _busy ? null : _saveAs,
            icon: const Icon(Icons.save_outlined),
            label: const Text('Save as snippet'),
          ),
        ],
      ),
      if (_error case final error?) ...[
        const SizedBox(height: 8),
        Semantics(
          liveRegion: true,
          child: Text(
            error,
            style: TextStyle(color: Theme.of(context).colorScheme.error),
          ),
        ),
      ],
    ],
  );
}

/// Pops the picked snippet.
class _LoadDialog extends ConsumerWidget {
  const _LoadDialog();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final snippets = ref.watch(snippetsProvider);
    return AlertDialog(
      title: const Text('Load snippet'),
      scrollable: true,
      content: SizedBox(
        width: 400,
        child: switch (snippets) {
          AsyncValue(isLoading: true) => const LinearProgressIndicator(),
          AsyncValue(:final error?) => LoadFailed(
            "Couldn't load the snippets",
            error,
            retryKey: 'retry-snippets',
            onRetry: () => ref.invalidate(snippetsProvider),
          ),
          AsyncValue(value: final list?) when list.isNotEmpty => Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              for (final snippet in list)
                ListTile(
                  contentPadding: EdgeInsets.zero,
                  title: Text(snippet.name),
                  onTap: () => Navigator.pop(context, snippet),
                ),
            ],
          ),
          _ => const Text('No snippets yet.'),
        },
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('Cancel'),
        ),
      ],
    );
  }
}

/// Asks for a name until [text] is saved under it (pops the snippet) or it is
/// closed.
class _SaveDialog extends ConsumerStatefulWidget {
  const _SaveDialog(this.text);

  final String text;

  @override
  ConsumerState<_SaveDialog> createState() => _SaveDialogState();
}

class _SaveDialogState extends ConsumerState<_SaveDialog> {
  final _name = TextEditingController();
  bool _busy = false;
  String? _error;

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final saved = await saveSnippet(
        context,
        ref.read(apiProvider).cloudInit,
        name: _name.text,
        text: widget.text,
      );
      if (!mounted) return;
      if (saved != null) return Navigator.pop(context, saved);
    } on Object catch (error) {
      if (!mounted) return;
      _error = errorMessage(error);
    }
    setState(() => _busy = false);
  }

  @override
  Widget build(BuildContext context) => PopScope(
    // Else a failure would be told to nobody.
    canPop: !_busy,
    child: AlertDialog(
      title: const Text('Save as snippet'),
      scrollable: true,
      content: SizedBox(
        width: 400,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            TextField(
              key: const ValueKey('snippet-name'),
              controller: _name,
              autofocus: true,
              autocorrect: false,
              decoration: const InputDecoration(labelText: 'Name'),
              onSubmitted: (_) => _save(),
            ),
            if (_error case final error?) ...[
              const SizedBox(height: 8),
              Semantics(
                liveRegion: true,
                child: Text(
                  error,
                  style: TextStyle(color: Theme.of(context).colorScheme.error),
                ),
              ),
            ],
            const SizedBox(height: 16),
            const Text(snippetsReadable),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: _busy ? null : () => Navigator.pop(context),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const ValueKey('snippet-save'),
          onPressed: _busy ? null : _save,
          child: const Text('Save'),
        ),
      ],
    ),
  );
}
