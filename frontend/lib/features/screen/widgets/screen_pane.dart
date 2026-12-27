import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/api.dart';
import '../../../core/tokens.dart';
import '../../instances/data/instance_view.dart';
import '../../shell_layout/widgets/shell_layout.dart';
import '../../terminal/data/shell_connection.dart';
import '../../terminal/data/shell_target.dart';
import '../../terminal/data/sticky_keys.dart' show StickyState;
import '../../terminal/providers/screen_awake.dart';
import '../../terminal/widgets/extra_keys.dart';
import '../data/scan_codes.dart';
import '../data/screen_input.dart';
import '../data/screen_messages.dart';
import '../data/screen_picture.dart';
import 'screen_view.dart';

/// The screen of a VM, a bar that says how it is doing, and the keys that a
/// phone or a browser keeps for itself. It is connected as long as this lives.
class ScreenPane extends ConsumerStatefulWidget {
  const ScreenPane({super.key, required this.instance});

  final InstanceRef instance;

  @override
  ConsumerState<ScreenPane> createState() => _ScreenPaneState();
}

class _ScreenPaneState extends ConsumerState<ScreenPane> {
  ShellOpening? _opening;
  ShellConnection? _connection;
  bool _connecting = false;

  /// Why it isn't connected.
  String _text = '';
  String? _code;

  var _picture = ScreenPicture();
  late final _input = ScreenInput((bytes) => _connection?.sendBytes(bytes));
  final _focus = FocusNode(debugLabel: 'screen');
  final _view = GlobalKey<ScreenViewState>();
  bool _keysAsked = false;

  /// Whether this isn't behind another tab. Behind one, the agent isn't told
  /// that a frame was shown, and so soon sends no more.
  bool _visible = false;
  Completer<void>? _shownAgain;

  /// Read once: [dispose] needs it too.
  late final _awake = ref.read(screenAwakeProvider);

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) => _open());
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _visible = Visibility.of(context);
    _keepScreenOn();
    if (!_visible) return;
    _shownAgain?.complete();
    _shownAgain = null;
  }

  @override
  void dispose() {
    _opening?.cancel();
    _input.releaseAll();
    _connection?.close().ignore();
    _connection = null;
    _awake.ask(this, on: false);
    _shownAgain?.complete();
    _shownAgain = null;
    _picture.dispose();
    _input.dispose();
    _focus.dispose();
    super.dispose();
  }

  void _keepScreenOn() => _awake.ask(this, on: _visible && _connection != null);

  /// [force] takes it from whoever has it open.
  Future<void> _open({bool force = false}) async {
    if (!mounted || _connecting || _connection != null) return;
    setState(() {
      _connecting = true;
      _code = null;
    });
    final ShellConnection connection;
    try {
      connection = await ShellConnection.open(
        ref,
        ShellTarget.instance(
          widget.instance.hostId,
          widget.instance.name,
          project: widget.instance.queryProject,
          screen: true,
          force: force,
        ),
        1,
        1,
        opening: _opening = ShellOpening(),
      );
    } on Object catch (error) {
      if (mounted) _ended(errorMessage(error), errorCode(error));
      return;
    }
    if (!mounted) return connection.close().ignore();
    final old = _picture;
    setState(() {
      _connecting = false;
      _connection = connection;
      _picture = ScreenPicture();
    });
    // The view still paints it in this frame.
    WidgetsBinding.instance.addPostFrameCallback((_) => old.dispose());
    _keepScreenOn();
    if (_visible) _focus.requestFocus();
    unawaited(_receive(connection, _picture));
    connection.done.then((end) {
      if (!mounted) return;
      _connection = null;
      _input.releaseAll();
      _keepScreenOn();
      _ended(
        end.error != null
            ? errorMessage(end.error!)
            : end.lost
            ? connectionLost
            : 'Screen closed',
        end.error?.code,
      );
    });
  }

  void _ended(String text, String? code) => setState(() {
    _connecting = false;
    _text = text;
    _code = code;
  });

  /// Shows what comes, one frame after the other.
  Future<void> _receive(ShellConnection from, ScreenPicture picture) async {
    final decoder = ScreenDecoder();
    var pieces = <ScreenPiece>[];
    try {
      await for (final bytes in from.bytes) {
        for (final message in decoder.add(bytes)) {
          // Gone, or a later one has its place.
          if (!mounted || picture != _picture) return;
          switch (message) {
            case ScreenSize(:final width, :final height):
              pieces = [];
              picture.resize(width, height);
            case ScreenPiece():
              pieces.add(message);
            case ScreenFrameEnd():
              final frame = pieces;
              pieces = [];
              await picture.add(frame);
              if (!mounted) return;
              if (!_visible) await (_shownAgain ??= Completer()).future;
              if (!mounted) return;
              // A window that can't be seen has no frames either.
              await WidgetsBinding.instance.endOfFrame;
              from.sendBytes(shownMessage());
          }
        }
      }
    } on FormatException {
      await from.close();
    }
  }

  @override
  Widget build(BuildContext context) {
    final fills = terminalFillsScreen(context);
    final keysAlways = fills || defaultTargetPlatform == TargetPlatform.android;
    final open = _connection != null;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Expanded(
          child: ScreenView(
            key: _view,
            picture: _picture,
            input: _input,
            focusNode: _focus,
            title: widget.instance.name,
            enabled: open,
          ),
        ),
        // Alone on the screen, it is only there when it has something to say.
        if (!fills || !open) _bar(context, keysButton: !keysAlways),
        if (open && (keysAlways || _keysAsked)) _keys(context),
      ],
    );
  }

  Widget _keys(BuildContext context) => ExcludeFocus(
    child: Material(
      color: Theme.of(context).colorScheme.surfaceContainer,
      child: ListenableBuilder(
        listenable: _input,
        builder: (context, _) {
          ExtraKey key(String label, int code, {String? name}) =>
              ExtraKey(label, name: name, onTap: () => _input.tap(code));
          ExtraKey hold(String label, int code) => ExtraKey(
            label,
            state: _input.isHeld(code) ? StickyState.once : StickyState.off,
            onTap: () => _input.toggle(code),
          );
          return ExtraKeyRow([
            IconButton(
              key: const ValueKey('screen-keyboard'),
              tooltip: 'Keyboard',
              icon: const Icon(Icons.keyboard_outlined),
              onPressed: () => _view.currentState?.toggleKeyboard(),
            ),
            key('Esc', Scan.esc, name: 'Escape'),
            key('Tab', Scan.tab),
            hold('Ctrl', Scan.ctrl),
            hold('Alt', Scan.alt),
            hold('Win', Scan.win),
            key('←', Scan.left, name: 'Left'),
            key('↑', Scan.up, name: 'Up'),
            key('↓', Scan.down, name: 'Down'),
            key('→', Scan.right, name: 'Right'),
            ExtraKey(
              'C-A-Del',
              name: 'Ctrl Alt Delete',
              onTap: () =>
                  _input.chord(const [Scan.ctrl, Scan.alt, Scan.delete]),
            ),
          ]);
        },
      ),
    ),
  );

  Widget _bar(BuildContext context, {required bool keysButton}) {
    final open = _connection != null;
    return Material(
      color: Theme.of(context).colorScheme.surface,
      child: ConstrainedBox(
        constraints: const BoxConstraints(minHeight: 48),
        child: Row(
          children: [
            Expanded(
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: Space.lg),
                child: Wrap(
                  crossAxisAlignment: WrapCrossAlignment.center,
                  spacing: Space.md,
                  children: [
                    if (_connecting)
                      const Text('Connecting…')
                    else if (!open) ...[
                      if (_text.isNotEmpty)
                        Semantics(liveRegion: true, child: Text(_text)),
                      TextButton(
                        key: const ValueKey('screen-connect'),
                        onPressed: _open,
                        child: const Text('Reconnect'),
                      ),
                      if (_code == 'console_busy')
                        TextButton(
                          key: const ValueKey('screen-take-over'),
                          onPressed: () => _open(force: true),
                          child: const Text('Take over'),
                        ),
                    ],
                  ],
                ),
              ),
            ),
            if (keysButton)
              ExcludeFocus(
                child: IconButton(
                  key: const ValueKey('extra-keys'),
                  tooltip: _keysAsked ? 'Hide extra keys' : 'Show extra keys',
                  isSelected: _keysAsked,
                  icon: const Icon(Icons.keyboard_outlined),
                  selectedIcon: const Icon(Icons.keyboard),
                  onPressed: () => setState(() => _keysAsked = !_keysAsked),
                ),
              ),
          ],
        ),
      ),
    );
  }
}
