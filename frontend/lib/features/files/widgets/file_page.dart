import 'dart:async';

import 'package:collection/collection.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/api.dart';
import '../../../core/confirm.dart';
import '../../../core/format.dart';
import '../../../core/reauth.dart';
import '../../../core/session.dart';
import '../../auth/providers/auth_controller.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../../shell_layout/widgets/shell_layout.dart' show isWide;
import '../data/file_paths.dart';
import '../data/hub_files.dart';
import '../data/text_file.dart';
import '../providers/files_providers.dart';
import 'files_tab.dart';

/// The question while it is on screen: a second way out waits for the same
/// answer.
Future<bool>? _question;

/// The editor that says whether there are unsaved changes. Going from one file
/// to the other, the new one starts before the old one ends.
_FilePageState? _current;

/// The `onExit` of the editor: covers Back and the menu. Nothing is asked
/// without changes, or once signed out.
FutureOr<bool> mayExitFilePage(BuildContext context, GoRouterState _) {
  final container = ProviderScope.containerOf(context, listen: false);
  if (!container.read(unsavedFileProvider).value ||
      container.read(authProvider).value is! SignedIn) {
    return true;
  }
  final page = _current;
  return _question ??=
      confirm(
            context,
            title: 'Leave without saving?',
            text: 'Your changes to this file are lost.',
            action: 'Leave',
          )
          .then((leave) {
            page?._givenUp = leave;
            return leave;
          })
          .whenComplete(() => _question = null);
}

/// A text file: `…/edit?tab=files&path=<folder>&file=<name>`.
class FilePage extends ConsumerStatefulWidget {
  const FilePage({
    super.key,
    required this.owner,
    required this.folder,
    required this.name,
  });

  final FileOwner owner;
  final String folder;
  final String name;

  @override
  ConsumerState<FilePage> createState() => _FilePageState();
}

class _FilePageState extends ConsumerState<FilePage> {
  final _text = TextEditingController();

  /// As the hub had it when it was opened or last saved.
  Uint8List? _saved;
  late TextFile _file;

  /// The text of [_saved], as the field has it.
  String _savedText = '';

  /// Whether the changes were given up when leaving.
  bool _givenUp = false;

  bool _busy = false;

  /// Why there is nothing to edit.
  Object? _loadError;

  /// Why it can't be edited, though it can be downloaded.
  String? _notText;
  String? _failure;

  // Read at the start, as dispose needs them and has no ref.
  late final ProviderContainer _container;
  late final ValueNotifier<bool> _unsaved;

  /// Null when the page starts as the session ends: then nothing is kept.
  FileDraftKey? _draftKey;

  String get _path => joinPath(widget.folder, widget.name);

  HubFiles get _files => _container.read(hubFilesProvider(widget.owner));

  /// What the owner is called: a host by its name, if it is known.
  String get _ownerName =>
      widget.owner.instance ??
      ref.read(hostsByIdProvider)[widget.owner.hostId]?.name ??
      'the host';

  @override
  void initState() {
    super.initState();
    _current = this;
    _container = ProviderScope.containerOf(context, listen: false);
    _unsaved = ref.read(unsavedFileProvider);
    final auth = ref.read(authProvider).value;
    if (auth is SignedIn) {
      _draftKey = (
        server: ref.read(sessionProvider).serverUrl,
        user: auth.user.username,
        owner: widget.owner,
        path: _path,
      );
    }
    final draft = _container.read(fileDraftsProvider)[_draftKey];
    if (draft == null) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        _changed();
        _load();
      });
    } else {
      _saved = draft.saved;
      _file = draft.file;
      _savedText = draft.file.text;
      _text.text = draft.text;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) _changed();
      });
    }
  }

  @override
  void dispose() {
    if (_draftKey case final key?) {
      final drafts = _container.read(fileDraftsProvider);
      final saved = _saved;
      // Gone with the session, or by a way out that doesn't ask, such as the
      // browser's Back to another file: kept for when the file is open again.
      if (saved != null &&
          _text.text != _savedText &&
          (!_givenUp || _container.read(authProvider).value is! SignedIn)) {
        drafts[key] = (saved: saved, file: _file, text: _text.text);
      } else {
        drafts.remove(key);
      }
    }
    if (_current == this) {
      _current = null;
      _unsaved.value = false;
      // A question that went with the page may never be answered.
      _question = null;
    }
    _text.dispose();
    super.dispose();
  }

  void _changed() => _unsaved.value = _text.text != _savedText;

  void _leave() => context.go(folderPath(widget.owner, widget.folder));

  Future<bool> _withCode(Future<void> Function() body) => withFreshCode(
    context,
    ref,
    body,
    reason: codeReason(widget.owner, _ownerName),
  );

  Future<void> _load() async {
    if (!mounted) return;
    if (nameProblem(widget.name) != null) {
      return setState(() => _loadError = "There's no such file.");
    }
    setState(() {
      _busy = true;
      _loadError = _notText = null;
    });
    try {
      Uint8List? bytes;
      final asked = await _withCode(
        () async => bytes = await _files.read(_path, limit: maxTextBytes),
      );
      if (!mounted) return;
      if (!asked) {
        _loadError = 'This file needs a new code.';
      } else if (bytes == null) {
        _notText =
            'The editor opens files up to ${formatBytes(maxTextBytes)}. '
            'This one is larger.';
      } else if (TextFile.decode(bytes!) case final file?) {
        _saved = bytes;
        _file = file;
        _text.text = _savedText = file.text;
      } else {
        _notText =
            "This isn't a text file, or not one that can be edited here.";
      }
    } on Object catch (error) {
      _loadError = fileError(error);
    }
    if (mounted) setState(() => _busy = false);
  }

  Future<void> _save() async {
    if (_busy) return;
    final messenger = ScaffoldMessenger.of(context);
    setState(() {
      _busy = true;
      _failure = null;
    });
    final text = _text.text;
    final bytes = _file.encode(text);
    try {
      var saved = false;
      await _withCode(() async {
        if (!await _mayOverwrite(bytes)) return;
        await _files.write(_path, bytes);
        saved = true;
      });
      if (saved) {
        messenger.showSnackBar(
          SnackBar(content: Text('Saved ${widget.name}.')),
        );
        _container.invalidate(
          folderProvider((owner: widget.owner, path: widget.folder)),
        );
      }
      if (saved && mounted) {
        _saved = bytes;
        // What was typed since is still unsaved.
        _savedText = text;
        _changed();
      }
    } on Object catch (error) {
      final why = "Couldn't save: ${fileError(error)}";
      if (mounted) {
        _failure = why;
      } else {
        messenger.showSnackBar(SnackBar(content: Text(why)));
      }
    }
    if (mounted) setState(() => _busy = false);
  }

  /// Whether the file is as it was, or may be replaced all the same.
  Future<bool> _mayOverwrite(Uint8List bytes) async {
    Uint8List? now;
    var gone = false;
    try {
      now = await _files.read(_path, limit: maxTextBytes);
    } on Object catch (error) {
      if (errorCode(error) != 'not_found') rethrow;
      gone = true;
    }
    const same = ListEquality<int>();
    // Also if it was saved before, but the answer got lost.
    if (now != null && (same.equals(now, _saved) || same.equals(now, bytes))) {
      return true;
    }
    if (!mounted) return false;
    return confirm(
      context,
      title: gone ? 'Save it again?' : 'Overwrite ${widget.name}?',
      text: gone
          ? '${widget.name} was deleted since you opened it.'
          : 'It was changed by something else since you opened it. Saving '
                'replaces those changes with yours.',
      action: gone ? 'Save' : 'Overwrite',
    );
  }

  @override
  Widget build(BuildContext context) {
    final side = isWide(context) ? 24.0 : 12.0;
    final ready = _saved != null;
    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (popped, _) {
        if (!popped) _leave();
      },
      child: Material(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            PageHeader(
              title: widget.name,
              back: IconButton(
                key: const ValueKey('back'),
                tooltip: 'Back to the folder',
                icon: const Icon(Icons.arrow_back),
                onPressed: _leave,
              ),
              actions: [
                if (ready)
                  ListenableBuilder(
                    listenable: _unsaved,
                    builder: (context, _) => FilledButton(
                      key: const ValueKey('save'),
                      onPressed: _busy || !_unsaved.value ? null : _save,
                      child: const Text('Save'),
                    ),
                  ),
              ],
            ),
            Padding(
              padding: EdgeInsets.symmetric(horizontal: side),
              child: Text(
                '$_ownerName · $_path',
                style: TextStyle(
                  color: Theme.of(context).colorScheme.onSurfaceVariant,
                ),
              ),
            ),
            const SizedBox(height: 8),
            if (_failure case final failure?)
              Padding(
                padding: EdgeInsets.fromLTRB(side, 0, side, 8),
                child: Semantics(
                  liveRegion: true,
                  child: Text(
                    failure,
                    style: TextStyle(
                      color: Theme.of(context).colorScheme.error,
                    ),
                  ),
                ),
              ),
            Expanded(
              child: ready
                  ? Padding(
                      padding: EdgeInsets.fromLTRB(side, 0, side, side),
                      child: TextField(
                        key: const ValueKey('file-text'),
                        controller: _text,
                        // On a phone the keyboard would cover half of it.
                        autofocus:
                            defaultTargetPlatform != TargetPlatform.android &&
                            defaultTargetPlatform != TargetPlatform.iOS,
                        expands: true,
                        maxLines: null,
                        textAlignVertical: TextAlignVertical.top,
                        // As it is: these are config files and scripts.
                        autocorrect: false,
                        enableSuggestions: false,
                        smartDashesType: SmartDashesType.disabled,
                        smartQuotesType: SmartQuotesType.disabled,
                        style: const TextStyle(
                          fontFamily: 'JetBrainsMono',
                          fontSize: 14,
                        ),
                        decoration: const InputDecoration(
                          border: OutlineInputBorder(),
                          contentPadding: EdgeInsets.all(12),
                        ),
                        onChanged: (_) => _changed(),
                      ),
                    )
                  : _instead(),
            ),
          ],
        ),
      ),
    );
  }

  /// What is there without a text to edit.
  Widget _instead() {
    final notText = _notText;
    final error = _loadError;
    if (notText == null && error == null) {
      return const Center(child: CircularProgressIndicator());
    }
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(24),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          spacing: 12,
          children: [
            Text(notText ?? '$error', textAlign: TextAlign.center),
            FilledButton.tonal(
              key: ValueKey(notText != null ? 'download' : 'retry-file'),
              onPressed: notText != null
                  ? () => downloadFile(
                      context,
                      ref,
                      owner: widget.owner,
                      ownerName: _ownerName,
                      folder: widget.folder,
                      name: widget.name,
                    )
                  : _load,
              child: Text(notText != null ? 'Download' : 'Try again'),
            ),
          ],
        ),
      ),
    );
  }
}
