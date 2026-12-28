import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/app_messenger.dart';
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
import 'reach_question.dart';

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

/// From this width on, what it is now stands beside the typed text, not under.
const _sideBySideWidth = 720.0;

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

  /// What it is now, while the typed text is kept to be saved over it.
  String? _current;

  bool _busy = false;

  /// Who a save changes is read or asked about.
  bool _asking = false;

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
      _current = null;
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

  /// Takes what it is now, and its version, and leaves the typed text: the
  /// next Save replaces the one with the other.
  Future<void> _keepText() async {
    setState(() => _busy = true);
    try {
      final now = await widget.target.readYaml();
      if (!mounted) return;
      _read = now;
      _saved = _current = now.yaml;
      _failure = null;
      _old = false;
      _changed();
    } on Object catch (error) {
      if (!mounted) return;
      _failure = "Couldn't read it again: ${errorMessage(error)}";
      // What stood beside the text is older than what may be saved now.
      _current = null;
    }
    setState(() => _busy = false);
  }

  Future<void> _save() async {
    if (_busy || _asking) return;
    final messenger = ScaffoldMessenger.of(context);
    final actions = ref.read(editorActionsProvider);
    final target = widget.target;
    final title = widget.title;
    final document = YamlDocument(version: _read!.version, yaml: _text.text);
    setState(() {
      _asking = true;
      _failure = null;
      _old = false;
    });
    try {
      final affected = await mayWrite(context, target);
      if (!mounted) return;
      setState(() => _asking = false);
      if (affected == null) return;
      setState(() => _busy = true);
      final saved = await withFreshCode(
        context,
        ref,
        () => actions.run(
          target,
          () => target.writeYaml(document, usedByDigest: affected.usedByDigest),
        ),
        reason: target.codeReason,
      );
      if (saved) {
        messenger.showSnackBar(SnackBar(content: Text('Saved $title.')));
        if (mounted) {
          _saved = document.yaml;
          _current = null;
          _changed();
          // As Incus has it now, and its new version.
          await _load();
          return;
        }
      }
    } on Object catch (error) {
      final why = errorMessage(error);
      final saved = savedAnyway(error);
      final perhaps = maybeSaved(error);
      if (!mounted) {
        messenger.showSnackBar(
          SnackBar(
            content: LongMessage(
              saved || perhaps ? '$title: $why' : "Couldn't save $title: $why",
            ),
          ),
        );
      } else if (perhaps) {
        // The typed text may be all there is of the change.
        await _keepText();
        if (!mounted) return;
        _failure = [why, ?_failure].join('\n\n');
      } else if (saved) {
        _saved = document.yaml;
        _current = null;
        _changed();
        await _load();
        if (!mounted) return;
        // Under it, why it couldn't be read, if it couldn't.
        _failure = [why, ?_failure].join('\n\n');
      } else {
        _asking = false;
        _failure = "Couldn't save: $why";
        _old = why.startsWith(_changedMeanwhile);
        // What stands beside the text is from before that change.
        if (_old) _current = null;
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
                      onPressed: online && !_busy && !_asking && _unsaved.value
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
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Semantics(
                      liveRegion: true,
                      child: LongMessage(
                        failure,
                        style: TextStyle(color: theme.colorScheme.error),
                      ),
                    ),
                    if (_old)
                      Wrap(
                        alignment: WrapAlignment.end,
                        children: [
                          TextButton(
                            key: const ValueKey('keep-text'),
                            onPressed: _busy ? null : _keepText,
                            child: const Text('Keep my text'),
                          ),
                          TextButton(
                            key: const ValueKey('read-again'),
                            onPressed: _busy ? null : _readAgain,
                            child: const Text('Read again'),
                          ),
                        ],
                      ),
                  ],
                ),
              ),
            Expanded(
              child: _read == null
                  ? _instead()
                  : Padding(
                      padding: EdgeInsets.fromLTRB(side, 0, side, side),
                      child: LayoutBuilder(
                        builder: (context, box) => Flex(
                          direction: box.maxWidth >= _sideBySideWidth
                              ? Axis.horizontal
                              : Axis.vertical,
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          spacing: Space.sm,
                          children: [
                            Expanded(child: _field()),
                            if (_current case final current?)
                              Expanded(child: _now(current)),
                          ],
                        ),
                      ),
                    ),
            ),
          ],
        ),
      ),
    );
  }

  TextStyle get _textStyle => codeStyle.copyWith(
    fontSize: isDense(context) ? FontSizes.bodyDense : FontSizes.input,
  );

  Widget _field() => TextField(
    key: const ValueKey('yaml-text'),
    controller: _text,
    readOnly: _busy || _asking,
    expands: true,
    maxLines: null,
    textAlignVertical: TextAlignVertical.top,
    // Often with secrets: keep them out of the keyboard's dictionary.
    autocorrect: false,
    enableSuggestions: false,
    smartDashesType: SmartDashesType.disabled,
    smartQuotesType: SmartQuotesType.disabled,
    style: _textStyle,
    decoration: const InputDecoration(
      border: OutlineInputBorder(),
      contentPadding: EdgeInsets.all(Space.md),
    ),
    onChanged: (_) => _changed(),
  );

  /// What the save would replace, to read and to copy from.
  Widget _now(String current) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    spacing: Space.xs,
    children: [
      const Text('As it is now. Save replaces all of it with your text.'),
      Expanded(
        child: SingleChildScrollView(
          child: SelectableText(
            current,
            key: const ValueKey('yaml-now'),
            style: _textStyle,
          ),
        ),
      ),
    ],
  );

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
