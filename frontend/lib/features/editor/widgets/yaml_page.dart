import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/confirm.dart';
import '../../../core/reauth.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../auth/providers/auth_controller.dart';
import '../../hosts/data/host_view.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../data/editor_target.dart';
import '../providers/editor_provider.dart';

/// The question while it is on screen: a second way out waits for the same
/// answer.
Future<bool>? _question;

/// The `onExit` of the page: covers Back and the menu. Nothing is asked without
/// changes, or once signed out.
FutureOr<bool> mayExitYamlPage(BuildContext context, GoRouterState _) {
  final container = ProviderScope.containerOf(context, listen: false);
  if (!container.read(unsavedYamlProvider).value ||
      container.read(authProvider).value is! SignedIn) {
    return true;
  }
  return _question ??= confirm(
    context,
    title: 'Leave without saving?',
    text: 'Your changes to the YAML are lost.',
    action: 'Leave',
  ).whenComplete(() => _question = null);
}

/// How the hub words a save for a version that is no longer the latest.
const _changedMeanwhile = 'it was changed meanwhile';

/// All of [target] as YAML. The text can hold passwords, so it is in memory
/// only, while the page is open.
class YamlPage extends ConsumerStatefulWidget {
  const YamlPage({
    super.key,
    required this.target,
    required this.title,
    required this.backPath,
  });

  final EditorTarget target;

  /// The name of what is edited.
  final String title;

  /// Where Back goes.
  final String backPath;

  @override
  ConsumerState<YamlPage> createState() => _YamlPageState();
}

class _YamlPageState extends ConsumerState<YamlPage> {
  final _text = TextEditingController();

  /// As the hub last gave it.
  YamlDocument? _read;

  /// The text that needs no saving.
  String _saved = '';

  bool _busy = false;

  /// Why there is nothing to edit.
  Object? _loadError;
  String? _failure;

  /// The save was refused as the text is for an old version.
  bool _old = false;

  // Read at the start, as dispose needs it and has no ref.
  late final ValueNotifier<bool> _unsaved;

  @override
  void initState() {
    super.initState();
    _unsaved = ref.read(unsavedYamlProvider);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      _changed();
      _load();
    });
  }

  @override
  void dispose() {
    _unsaved.value = false;
    // A question that went with the page may never be answered.
    _question = null;
    _text.dispose();
    super.dispose();
  }

  void _changed() => _unsaved.value = _text.text != _saved;

  void _leave() => context.go(widget.backPath);

  /// Reads the YAML; what is in the field is replaced.
  Future<void> _load() async {
    setState(() {
      _busy = true;
      _loadError = null;
    });
    try {
      final read = await widget.target.readYaml();
      if (!mounted) return;
      _read = read;
      _text.text = _saved = read.yaml;
      _failure = null;
      _old = false;
      _changed();
    } on Object catch (error) {
      if (!mounted) return;
      // With text on screen, say it above that.
      if (_read == null) {
        _loadError = error;
      } else {
        _failure = "Couldn't read it again: ${errorMessage(error)}";
        _old = true;
      }
    }
    if (mounted) setState(() => _busy = false);
  }

  Future<void> _readAgain() async {
    final sure = await confirm(
      context,
      title: 'Read ${widget.title} again?',
      text: 'What you typed is replaced by what it is now.',
      action: 'Read again',
    );
    if (sure && mounted) await _load();
  }

  Future<void> _save() async {
    if (_busy) return;
    final messenger = ScaffoldMessenger.of(context);
    final actions = ref.read(editorActionsProvider);
    final target = widget.target;
    final title = widget.title;
    final document = YamlDocument(version: _read!.version, yaml: _text.text);
    setState(() {
      _busy = true;
      _failure = null;
      _old = false;
    });
    try {
      final saved = await withFreshCode(
        context,
        ref,
        () => actions.run(target, () => target.writeYaml(document)),
        reason: 'This gives the instance more access to the host.',
      );
      if (saved) {
        messenger.showSnackBar(SnackBar(content: Text('Saved $title.')));
        if (mounted) {
          _saved = document.yaml;
          _changed();
          // As Incus has it now, and its new version.
          await _load();
          return;
        }
      }
    } on Object catch (error) {
      final why = errorMessage(error);
      if (mounted) {
        _failure = "Couldn't save: $why";
        _old = why.startsWith(_changedMeanwhile);
      } else {
        messenger.showSnackBar(
          SnackBar(content: Text("Couldn't save $title: $why")),
        );
      }
    }
    if (mounted) setState(() => _busy = false);
  }

  @override
  Widget build(BuildContext context) {
    final side = pageEdge(context);
    final theme = Theme.of(context);
    final online =
        ref.watch(hostsByIdProvider)[widget.target.hostId]?.isOnline != false;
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
              title: widget.title,
              mono: true,
              back: IconButton(
                key: const ValueKey('back'),
                tooltip: 'Back',
                icon: const Icon(Icons.arrow_back),
                onPressed: _leave,
              ),
              actions: [
                if (_read != null)
                  ListenableBuilder(
                    listenable: _unsaved,
                    builder: (context, _) => FilledButton(
                      key: const ValueKey('save'),
                      onPressed: online && !_busy && _unsaved.value
                          ? _save
                          : null,
                      child: const Text('Save'),
                    ),
                  ),
              ],
            ),
            Padding(
              padding: EdgeInsets.fromLTRB(side, 0, side, Space.sm),
              child: Text(
                online
                    ? 'As YAML. What Incus sets itself is left out and kept.'
                    : 'Saving needs the host online.',
                style: TextStyle(color: theme.colorScheme.onSurfaceVariant),
              ),
            ),
            if (_busy) const LinearProgressIndicator(),
            if (_failure case final failure?)
              Padding(
                padding: EdgeInsets.fromLTRB(side, 0, side, Space.sm),
                child: Row(
                  spacing: Space.sm,
                  children: [
                    Expanded(
                      child: Semantics(
                        liveRegion: true,
                        child: Text(
                          failure,
                          style: TextStyle(color: theme.colorScheme.error),
                        ),
                      ),
                    ),
                    if (_old)
                      TextButton(
                        key: const ValueKey('read-again'),
                        onPressed: _busy ? null : _readAgain,
                        child: const Text('Read again'),
                      ),
                  ],
                ),
              ),
            Expanded(
              child: _read == null
                  ? _instead()
                  : Padding(
                      padding: EdgeInsets.fromLTRB(side, 0, side, side),
                      child: TextField(
                        key: const ValueKey('yaml-text'),
                        controller: _text,
                        readOnly: _busy,
                        expands: true,
                        maxLines: null,
                        textAlignVertical: TextAlignVertical.top,
                        // Often with secrets: keep them out of the keyboard's
                        // dictionary.
                        autocorrect: false,
                        enableSuggestions: false,
                        smartDashesType: SmartDashesType.disabled,
                        smartQuotesType: SmartQuotesType.disabled,
                        style: codeStyle.copyWith(
                          fontSize: isDense(context)
                              ? FontSizes.bodyDense
                              : FontSizes.input,
                        ),
                        decoration: const InputDecoration(
                          border: OutlineInputBorder(),
                          contentPadding: EdgeInsets.all(Space.md),
                        ),
                        onChanged: (_) => _changed(),
                      ),
                    ),
            ),
          ],
        ),
      ),
    );
  }

  /// In place of the text while there is none.
  Widget _instead() {
    final error = _loadError;
    if (error == null) return const SizedBox.shrink();
    return Center(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        spacing: Space.sm,
        children: [
          Text(errorMessage(error), textAlign: TextAlign.center),
          OutlinedButton(
            onPressed: _busy ? null : _load,
            child: const Text('Try again'),
          ),
        ],
      ),
    );
  }
}
