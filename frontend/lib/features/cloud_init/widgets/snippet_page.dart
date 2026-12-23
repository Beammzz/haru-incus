import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/confirm.dart';
import '../../../core/unload.dart';
import '../../auth/providers/auth_controller.dart';
import '../../create/widgets/rows.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../../shell_layout/widgets/shell_layout.dart' show isWide;
import '../data/cloud_config.dart';
import '../providers/snippets_provider.dart';
import 'cloud_init_editor.dart';
import 'save_snippet.dart';

const _list = '/settings/snippets';

/// Whether the open snippet page has changes that aren't saved.
class UnsavedSnippet {
  bool changed = false;

  /// The question of [mayExitSnippetPage], while it is on screen.
  Future<bool>? question;
}

final unsavedSnippetProvider = Provider((ref) => UnsavedSnippet());

/// The `onExit` of the snippet page: covers Back and the menu. Nothing is
/// asked without changes, or once signed out.
FutureOr<bool> mayExitSnippetPage(BuildContext context, GoRouterState _) {
  final container = ProviderScope.containerOf(context, listen: false);
  final unsaved = container.read(unsavedSnippetProvider);
  if (!unsaved.changed || container.read(authProvider).value is! SignedIn) {
    return true;
  }
  // A second way out while the question is open waits for the same answer.
  return unsaved.question ??= confirm(
    context,
    title: 'Leave without saving?',
    text: 'Your changes to this snippet are lost.',
    action: 'Leave',
  ).whenComplete(() => unsaved.question = null);
}

/// `/settings/snippets/new` and `/settings/snippets/:id`: one snippet's name
/// and text.
class SnippetPage extends ConsumerWidget {
  const SnippetPage({super.key, this.id});

  /// Null for a new one.
  final int? id;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final id = this.id;
    final snippet = id == null ? null : ref.watch(snippetProvider(id));
    // Read once: what is typed is never replaced by a later read.
    if (snippet == null || snippet.hasValue) {
      return _Editor(snippet?.value);
    }
    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (popped, _) {
        if (!popped) context.go(_list);
      },
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          PageHeader(title: 'Snippet', back: _back(context)),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 24),
            child: snippet.error != null && !snippet.isLoading
                ? LoadFailed(
                    "Couldn't load the snippet",
                    snippet.error!,
                    retryKey: 'retry-snippet',
                    onRetry: () => ref.invalidate(snippetProvider(id!)),
                  )
                : const Center(child: CircularProgressIndicator()),
          ),
        ],
      ),
    );
  }
}

Widget _back(BuildContext context) => IconButton(
  key: const ValueKey('back'),
  tooltip: 'All snippets',
  icon: const Icon(Icons.arrow_back),
  onPressed: () => context.go(_list),
);

class _Editor extends ConsumerStatefulWidget {
  const _Editor(this.snippet);

  final Snippet? snippet;

  @override
  ConsumerState<_Editor> createState() => _EditorState();
}

class _EditorState extends ConsumerState<_Editor> {
  late int? _id = widget.snippet?.id;

  /// As the hub has it, to know what would be lost.
  late String _savedName = widget.snippet?.name ?? '';
  late String _savedText = widget.snippet?.text ?? emptyCloudConfig;

  late final _name = TextEditingController(text: _savedName);
  late String _text = _savedText;

  // Read at the start, as dispose needs them and has no ref.
  late final UnsavedSnippet _unsaved;
  late final void Function(bool) _askBeforeUnload;

  /// A save or a delete is under way.
  bool _busy = false;
  String? _failure;

  @override
  void initState() {
    super.initState();
    _unsaved = ref.read(unsavedSnippetProvider);
    _askBeforeUnload = ref.read(askBeforeUnloadProvider);
  }

  @override
  void dispose() {
    _setUnsaved(false);
    _name.dispose();
    super.dispose();
  }

  /// Leaving the app's page asks, and closing or reloading the browser's.
  void _setUnsaved(bool changed) {
    if (changed != _unsaved.changed) {
      _askBeforeUnload(_unsaved.changed = changed);
    }
  }

  void _changed() =>
      _setUnsaved(_name.text != _savedName || _text != _savedText);

  /// Runs [body], unless one is running, and shows why it failed.
  Future<void> _run(Future<void> Function() body) async {
    if (_busy) return;
    final messenger = ScaffoldMessenger.of(context);
    setState(() {
      _busy = true;
      _failure = null;
    });
    try {
      await body();
    } on Object catch (error) {
      final why = errorMessage(error);
      if (mounted) {
        setState(() => _failure = why);
      } else {
        messenger.showSnackBar(SnackBar(content: Text('Snippet: $why')));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _save() => _run(() async {
    final (name, text) = (_name.text, _text);
    // Still there if the page is left meanwhile.
    final container = ProviderScope.containerOf(context, listen: false);
    final messenger = ScaffoldMessenger.of(context);
    final saved = await saveSnippet(
      context,
      container.read(apiProvider).cloudInit,
      id: _id,
      name: name,
      text: text,
    );
    if (saved == null) return;
    container.invalidate(snippetsProvider);
    messenger.showSnackBar(
      SnackBar(content: Text('Saved snippet “${saved.name}”.')),
    );
    if (!mounted) return;
    _id = saved.id;
    _savedName = name;
    _savedText = text;
    // What was typed since is still unsaved, so this then asks.
    _changed();
    context.go(_list);
  });

  Future<void> _delete() => _run(() async {
    final sure = await confirm(
      context,
      title: 'Delete “$_savedName”?',
      text: _unsaved.changed
          ? "It is removed from the hub, and your changes are lost. This can't "
                'be undone.'
          : "It is removed from the hub. This can't be undone.",
      action: 'Delete',
    );
    if (!sure || !mounted) return;
    // Still there if the page is left meanwhile.
    final container = ProviderScope.containerOf(context, listen: false);
    await container.read(apiProvider).cloudInit.deleteSnippet(id: _id!);
    container.invalidate(snippetsProvider);
    if (!mounted) return;
    _setUnsaved(false);
    context.go(_list);
  });

  @override
  Widget build(BuildContext context) {
    final side = isWide(context) ? 24.0 : 16.0;
    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (popped, _) {
        if (!popped) context.go(_list);
      },
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          PageHeader(
            title: widget.snippet == null ? 'New snippet' : 'Snippet',
            back: _back(context),
            actions: [
              if (_id != null)
                IconButton(
                  key: const ValueKey('delete'),
                  tooltip: 'Delete snippet',
                  icon: const Icon(Icons.delete_outline),
                  onPressed: _busy ? null : _delete,
                ),
            ],
          ),
          Expanded(
            child: SingleChildScrollView(
              padding: EdgeInsets.fromLTRB(side, 8, side, 24),
              child: Align(
                alignment: Alignment.topLeft,
                child: ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 1080),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      TextField(
                        key: const ValueKey('snippet-name'),
                        controller: _name,
                        autofocus: widget.snippet == null,
                        autocorrect: false,
                        decoration: const InputDecoration(labelText: 'Name'),
                        onChanged: (_) => _changed(),
                      ),
                      const SizedBox(height: 12),
                      const Text(snippetsReadable),
                      const SizedBox(height: 12),
                      if (_failure case final failure?) ...[
                        Semantics(
                          liveRegion: true,
                          child: Text(
                            failure,
                            style: TextStyle(
                              color: Theme.of(context).colorScheme.error,
                            ),
                          ),
                        ),
                        const SizedBox(height: 12),
                      ],
                      Align(
                        alignment: Alignment.centerLeft,
                        child: FilledButton(
                          key: const ValueKey('save'),
                          onPressed: _busy ? null : _save,
                          child: const Text('Save'),
                        ),
                      ),
                      const SizedBox(height: 16),
                      CloudInitEditor(
                        text: _text,
                        onChanged: (text) {
                          _text = text;
                          _changed();
                        },
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}
