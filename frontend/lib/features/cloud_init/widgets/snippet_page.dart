import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/confirm.dart';
import '../../../core/session.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../../core/unload.dart';
import '../../auth/providers/auth_controller.dart';
import '../../create/widgets/rows.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../data/cloud_config.dart';
import '../providers/snippets_provider.dart';
import 'cloud_init_editor.dart';
import 'save_snippet.dart';

const _list = '/settings/snippets';

/// Where the draft of the page [page] is kept. Null when signed out.
DraftKey? _draftKey(WidgetRef ref, int? page) {
  final auth = ref.read(authProvider).value;
  if (auth is! SignedIn) return null;
  final server = ref.read(sessionProvider).serverUrl;
  return (server: server, user: auth.user.username, page: page);
}

/// The open snippet page's changes that aren't saved.
class UnsavedSnippet {
  /// The page that has some. An old one can outlive the next one's start.
  Object? page;

  /// The question of [mayExitSnippetPage], while it is on screen.
  Future<bool>? question;
  Route<Object?>? dialog;

  /// Answers an open question with "Leave". False when none is open.
  bool letGo() {
    final open = dialog;
    // Not one that was answered: it rebuilds while it fades out.
    if (open == null || !open.isActive) return false;
    open.navigator!.removeRoute(open, true);
    return true;
  }
}

final unsavedSnippetProvider = Provider((ref) => UnsavedSnippet());

/// The `onExit` of the snippet page: covers Back and the menu. Nothing is
/// asked without changes, or once signed out.
FutureOr<bool> mayExitSnippetPage(BuildContext context, GoRouterState _) {
  final container = ProviderScope.containerOf(context, listen: false);
  final unsaved = container.read(unsavedSnippetProvider);
  if (unsaved.page == null || container.read(authProvider).value is! SignedIn) {
    return true;
  }
  // A second way out while the question is open waits for the same answer.
  return unsaved.question ??= confirm(
    context,
    title: 'Leave without saving?',
    text: 'Your changes to this snippet are lost.',
    action: 'Leave',
    onRoute: (route) => unsaved.dialog = route,
  ).whenComplete(() => unsaved.question = unsaved.dialog = null);
}

/// `/settings/snippets/new` and `/settings/snippets/:id`: one snippet's name
/// and text.
class SnippetPage extends ConsumerStatefulWidget {
  const SnippetPage({super.key, this.id});

  /// Null for a new one.
  final int? id;

  @override
  ConsumerState<SnippetPage> createState() => _SnippetPageState();
}

class _SnippetPageState extends ConsumerState<SnippetPage> {
  /// Decided once: the draft can be dropped while the page shows it.
  late final bool _fromDraft;

  @override
  void initState() {
    super.initState();
    final key = _draftKey(ref, widget.id);
    _fromDraft = ref.read(snippetDraftsProvider)[key] != null;
  }

  @override
  Widget build(BuildContext context) {
    final id = widget.id;
    // A draft is shown without a read: the snippet may be gone by now.
    final snippet = id == null || _fromDraft
        ? null
        : ref.watch(snippetProvider(id));
    // Read once: what is typed is never replaced by a later read.
    if (snippet == null || snippet.hasValue) {
      return _Editor(id, snippet?.value);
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
            padding: const EdgeInsets.symmetric(horizontal: Space.xl),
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
  const _Editor(this.page, this.snippet);

  /// The id in the route, null for a new one.
  final int? page;
  final Snippet? snippet;

  @override
  ConsumerState<_Editor> createState() => _EditorState();
}

class _EditorState extends ConsumerState<_Editor> {
  /// Null while the hub has no such snippet.
  int? _id;

  /// As the hub has it, to know what would be lost.
  late String _savedName;
  late String _savedText;

  late final TextEditingController _name;
  late String _text;
  bool _dirty = false;

  // Read at the start, as dispose needs them and has no ref.
  late final ProviderContainer _container;
  late final UnsavedSnippet _unsaved;
  late final void Function(bool) _askBeforeUnload;
  late final Map<DraftKey, SnippetDraft> _drafts;

  /// Null when the page starts as the session ends: then nothing is kept.
  late final DraftKey? _key;

  /// A save or a delete is under way.
  bool _busy = false;
  String? _failure;

  @override
  void initState() {
    super.initState();
    _container = ProviderScope.containerOf(context, listen: false);
    _unsaved = ref.read(unsavedSnippetProvider);
    _askBeforeUnload = ref.read(askBeforeUnloadProvider);
    _drafts = ref.read(snippetDraftsProvider);
    _key = _draftKey(ref, widget.page);
    final kept = _drafts[_key];
    _id = kept == null ? widget.snippet?.id : kept.id;
    _savedName = kept?.savedName ?? widget.snippet?.name ?? '';
    _savedText = kept?.savedText ?? widget.snippet?.text ?? emptyCloudConfig;
    _name = TextEditingController(text: kept?.name ?? _savedName);
    _text = kept?.text ?? _savedText;
    _changed();
  }

  @override
  void dispose() {
    // Gone with the session: kept for after sign-in. Else saved, or left on
    // purpose.
    if (_key case final key?) {
      if (_dirty && _container.read(authProvider).value is! SignedIn) {
        _drafts[key] = (
          id: _id,
          name: _name.text,
          text: _text,
          savedName: _savedName,
          savedText: _savedText,
        );
      } else {
        _drafts.remove(key);
      }
    }
    // A question that went with the page may never be answered.
    if (_unsaved.page == this) _unsaved.question = _unsaved.dialog = null;
    _setDirty(false);
    _name.dispose();
    super.dispose();
  }

  /// Leaving the app's page asks, and closing or reloading the browser's.
  void _setDirty(bool dirty) {
    _dirty = dirty;
    if (dirty == (_unsaved.page == this)) return;
    _unsaved.page = dirty ? this : null;
    _askBeforeUnload(dirty);
  }

  void _changed() => _setDirty(_name.text != _savedName || _text != _savedText);

  /// Goes to the list after a save or a delete. An open leave question has
  /// another way to go: it is left to that, and answered if nothing is unsaved.
  void _done() {
    if (_unsaved.question == null) return context.go(_list);
    if (!_dirty) _unsaved.letGo();
  }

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
    final Snippet? saved;
    try {
      saved = await saveSnippet(
        context,
        container.read(apiProvider).cloudInit,
        id: _id,
        name: name,
        text: text,
      );
    } on Object catch (error) {
      if (errorCode(error) == 'gone' && mounted) {
        // Only this page has it now.
        _id = null;
        _savedName = '';
        _savedText = emptyCloudConfig;
        _changed();
        container.invalidate(snippetsProvider);
      }
      rethrow;
    }
    if (saved == null) return;
    container.invalidate(snippetsProvider);
    messenger.showSnackBar(
      SnackBar(content: Text('Saved snippet “${saved.name}”.')),
    );
    if (!mounted) {
      // The session ended meanwhile, and what was kept is saved.
      final kept = _drafts[_key];
      if (kept?.name == name && kept?.text == text) _drafts.remove(_key);
      return;
    }
    _id = saved.id;
    _savedName = name;
    _savedText = text;
    // What was typed since is still unsaved, so this then asks.
    _changed();
    _done();
  });

  Future<void> _delete() => _run(() async {
    final sure = await confirm(
      context,
      title: 'Delete “$_savedName”?',
      text: _dirty
          ? "It is removed from the hub, and your changes are lost. This can't "
                'be undone.'
          : "It is removed from the hub. This can't be undone.",
      action: 'Delete',
    );
    if (!sure || !mounted) return;
    // Still there if the page is left meanwhile.
    final container = ProviderScope.containerOf(context, listen: false);
    try {
      await container.read(apiProvider).cloudInit.deleteSnippet(id: _id!);
    } on Object catch (error) {
      if (errorCode(error) != 'not_found') rethrow;
    }
    container.invalidate(snippetsProvider);
    if (!mounted) return;
    _setDirty(false);
    _done();
  });

  @override
  Widget build(BuildContext context) {
    final side = pageEdge(context);
    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (popped, _) {
        if (!popped) context.go(_list);
      },
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          PageHeader(
            title: _id == null ? 'New snippet' : 'Snippet',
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
              padding: EdgeInsets.fromLTRB(side, Space.sm, side, Space.xl),
              child: Align(
                alignment: Alignment.topLeft,
                child: ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: Widths.pageWide),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      TextField(
                        key: const ValueKey('snippet-name'),
                        controller: _name,
                        autofocus: widget.page == null,
                        autocorrect: false,
                        decoration: const InputDecoration(labelText: 'Name'),
                        onChanged: (_) => _changed(),
                      ),
                      const SizedBox(height: Space.md),
                      const Text(snippetsReadable),
                      const SizedBox(height: Space.md),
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
                        const SizedBox(height: Space.md),
                      ],
                      Align(
                        alignment: Alignment.centerLeft,
                        child: FilledButton(
                          key: const ValueKey('save'),
                          onPressed: _busy ? null : _save,
                          child: const Text('Save'),
                        ),
                      ),
                      const SizedBox(height: Space.lg),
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
