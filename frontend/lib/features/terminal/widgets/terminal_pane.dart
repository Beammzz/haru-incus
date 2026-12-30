import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';
import 'package:xterm_plus/xterm_plus.dart';

import '../../../core/api.dart';
import '../../../core/tokens.dart';
import '../../shell_layout/widgets/shell_layout.dart';
import '../data/browser_paste.dart';
import '../data/shell_connection.dart';
import '../data/shell_target.dart';
import '../data/sticky_keys.dart';
import '../providers/screen_awake.dart';
import 'extra_keys.dart';
import 'pinch_font.dart';

/// A button next to Reconnect, for a shell that ended with the error [code].
class ShellAction {
  const ShellAction({
    required this.code,
    required this.label,
    required this.onTap,
  });

  final String code;
  final String label;
  final VoidCallback onTap;
}

/// A terminal with one shell in it, a bar that says how it is doing, and the
/// keys that a phone's keyboard lacks.
///
/// The shell lives as long as this widget. Another [target] needs another key.
class TerminalPane extends ConsumerStatefulWidget {
  const TerminalPane({
    super.key,
    required this.target,
    required this.title,
    required this.autoStart,
    this.guard,
    this.onOpened,
    this.actions = const [],
  });

  final ShellTarget target;

  /// The name of the instance or host, for a screen reader.
  final String title;

  /// Open the shell at once; otherwise a button does.
  final bool autoStart;

  /// Runs what opens the shell, and says whether it did: `withFreshCode`.
  final Future<bool> Function(Future<void> Function() open)? guard;

  /// Called each time a shell has opened.
  final VoidCallback? onOpened;
  final List<ShellAction> actions;

  @override
  ConsumerState<TerminalPane> createState() => TerminalPaneState();
}

enum _Phase { idle, connecting, open, ended }

class _Status {
  const _Status(this.phase, {this.text = '', this.code});

  _Status.failed(Object error)
    : this(_Phase.ended, text: errorMessage(error), code: errorCode(error));

  final _Phase phase;

  /// What the bar says.
  final String text;

  /// The error's code, if it ended with one.
  final String? code;

  bool get canOpen => phase == _Phase.idle || phase == _Phase.ended;
}

class TerminalPaneState extends ConsumerState<TerminalPane> {
  /// One paste or key sends at most this many bytes.
  static const _maxInput = 256 * 1024;

  /// Someone who types on without looking doesn't pause for this long.
  static const _typingPause = Duration(milliseconds: 700);

  final _focus = FocusNode(debugLabel: 'terminal');
  final _selection = TerminalController();

  /// The whole bar, and its first button.
  late final _barFocus = FocusNode(
    debugLabel: 'terminal bar',
    canRequestFocus: false,
    skipTraversal: true,
    onKeyEvent: _onBarKey,
  );
  final _button = FocusNode(debugLabel: 'shell-connect');

  /// Runs while a key on the bar may still have been meant for the shell.
  Timer? _typing;

  /// Whether the shell ended while the window wasn't in front. Nothing has the
  /// focus then, so where it goes is seen to on the way back.
  bool _endedAway = false;
  late final AppLifecycleListener _app;
  final _viewKey = GlobalKey<TerminalViewState>();
  final _scroll = ScrollController();
  final _sticky = StickyKeys();
  late final _terminal = StickyTerminal(
    _sticky,
    maxLines: 5000,
    platform: TerminalTargetPlatform.values.byName(
      defaultTargetPlatform.name.toLowerCase(),
    ),
    onOutput: _onInput,
    onResize: (cols, rows, _, _) => _connection?.resize(cols, rows),
  );

  static const _idle = _Status(_Phase.idle);
  static const _connecting = _Status(_Phase.connecting, text: 'Connecting…');

  _Status _status = _idle;

  /// The attempt to open one, until it is open or given up.
  ShellOpening? _opening;

  /// The open shell.
  ShellConnection? _connection;

  /// Whether this isn't behind another tab.
  bool _visible = false;

  /// Whether the extra keys were asked for, where they aren't always there.
  bool _keysAsked = false;

  /// Read once: [dispose] needs it too.
  late final _screen = ref.read(screenAwakeProvider);

  /// Removes the browser's `paste` listener, when on the web.
  VoidCallback? _unlistenPaste;

  bool get _hasBrowserPaste => _unlistenPaste != null;

  @override
  void initState() {
    super.initState();
    _unlistenPaste = ref.read(browserPasteProvider)?.call(_onBrowserPaste);
    _app = AppLifecycleListener(
      onResume: () {
        if (_endedAway) _toButton();
        _endedAway = false;
      },
    );
    if (widget.autoStart) {
      _status = _connecting;
      // After the first layout, which gives the terminal its size.
      WidgetsBinding.instance.addPostFrameCallback(
        (_) => _open(widget.target, ifRefused: _idle),
      );
    }
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final was = _visible;
    _visible = Visibility.of(context);
    _keepScreenOn();
    if (!_visible || was || _touch) return;
    // Back from another tab, which took the focus. On a phone that would bring
    // up the keyboard over half the output: there, a tap does it.
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && _status.phase == _Phase.open) _takeFocus();
    });
  }

  @override
  void dispose() {
    _unlistenPaste?.call();
    _terminal.onOutput = null;
    // Not open yet, so nobody was asked: it must not open after all.
    _opening?.cancel();
    _connection?.close().ignore();
    _connection = null;
    _screen.ask(this, on: false);
    _sticky.dispose();
    _scroll.dispose();
    _app.dispose();
    _typing?.cancel();
    _button.dispose();
    _barFocus.dispose();
    _selection.dispose();
    _focus.dispose();
    super.dispose();
  }

  /// Opens the shell, below what an earlier one left. [target] is used just
  /// this once, in place of the widget's.
  Future<void> connect([ShellTarget? target]) async {
    if (!mounted || !_status.canOpen) return;
    final before = _status;
    // The button that was pressed goes away now.
    if (!_touch && _barFocus.hasFocus) _takeFocus();
    setState(() => _status = _connecting);
    await _open(target ?? widget.target, ifRefused: before);
  }

  /// [ifRefused] is what to go back to when the guard says no.
  Future<void> _open(ShellTarget target, {required _Status ifRefused}) async {
    ShellConnection? opened;
    Future<void> open() async {
      if (!mounted) return;
      opened = await ShellConnection.open(
        ref,
        target,
        _terminal.viewWidth,
        _terminal.viewHeight,
        opening: _opening = ShellOpening(),
      );
    }

    try {
      final guard = widget.guard;
      if (guard == null) {
        await open();
      } else {
        await guard(open);
      }
    } on Object catch (error) {
      // Cancelled only in [dispose], so it is never shown.
      if (mounted) _noShell(_Status.failed(error));
      return;
    }
    final connection = opened;
    if (!mounted) {
      connection?.close().ignore();
    } else if (connection == null) {
      // The guard said no: as if nothing had been asked.
      _noShell(ifRefused);
    } else {
      _attach(connection, console: target.console);
    }
  }

  /// While the shell can be seen, and no longer.
  void _keepScreenOn() =>
      _screen.ask(this, on: _visible && _status.phase == _Phase.open);

  void _attach(ShellConnection connection, {required bool console}) {
    _startBelow(console: console);
    _sticky.reset();
    _connection = connection;
    // It may have changed while the shell was opening.
    connection.resize(_terminal.viewWidth, _terminal.viewHeight);
    connection.output.listen((text) {
      if (mounted) _terminal.write(text);
    });
    connection.done.then((end) {
      if (!mounted) return;
      _connection = null;
      _noShell(_ended(end, console: console));
      _keepScreenOn();
    });
    setState(() => _status = const _Status(_Phase.open));
    _keepScreenOn();
    widget.onOpened?.call();
    _takeFocus();
  }

  static bool get _touch =>
      defaultTargetPlatform == TargetPlatform.android ||
      defaultTargetPlatform == TargetPlatform.iOS;

  /// Unless the user is elsewhere: behind another tab, or in a dialog, where
  /// what is typed next would go to the shell instead.
  void _takeFocus() {
    if (_visible && _onTop) _focus.requestFocus();
  }

  /// There is no shell (any more), and [status] says why.
  void _noShell(_Status status) {
    setState(() => _status = status);
    final app = WidgetsBinding.instance.lifecycleState;
    _endedAway = app != null && app != AppLifecycleState.resumed;
    if (!_endedAway) _toButton();
  }

  /// The terminal keeps every key to itself, so without a shell the focus goes
  /// on to the bar's first button. Not on a phone: there a finger does it.
  void _toButton() {
    if (_touch) return;
    // Once the button is there, and the window has its focus back.
    WidgetsBinding.instance
      ..addPostFrameCallback((_) {
        if (!mounted || !_status.canOpen || !_focus.hasFocus) return;
        if (!_visible || !_onTop) return;
        // What is selected can only be copied from here. Tab goes on.
        if (_selection.selection?.isCollapsed ?? true) _button.requestFocus();
        _waitForPause();
      })
      ..ensureVisualUpdate();
  }

  void _waitForPause() {
    _typing?.cancel();
    _typing = Timer(_typingPause, () {});
  }

  /// Someone may be typing when the shell ends: what is left of that must not
  /// press a button. So keys count only after a pause, and only when pressed
  /// anew: the Enter of `exit` may still be down.
  KeyEventResult _onBarKey(FocusNode _, KeyEvent event) {
    if (event is! KeyRepeatEvent && !(_typing?.isActive ?? false)) {
      return KeyEventResult.ignored;
    }
    _waitForPause();
    return KeyEventResult.handled;
  }

  /// Whether [event] is a paste shortcut that the browser turns into a `paste`
  /// event when left unhandled.
  static bool _isPasteKey(KeyEvent event) {
    if (event is! KeyDownEvent && event is! KeyRepeatEvent) return false;
    final keys = HardwareKeyboard.instance;
    final apple =
        defaultTargetPlatform == TargetPlatform.macOS ||
        defaultTargetPlatform == TargetPlatform.iOS;
    if (apple) {
      return event.logicalKey == LogicalKeyboardKey.keyV &&
          keys.isMetaPressed &&
          !keys.isControlPressed &&
          !keys.isAltPressed;
    }
    if (event.logicalKey == LogicalKeyboardKey.keyV) {
      return keys.isControlPressed && !keys.isAltPressed && !keys.isMetaPressed;
    }
    return event.logicalKey == LogicalKeyboardKey.insert &&
        keys.isShiftPressed &&
        !keys.isControlPressed &&
        !keys.isAltPressed &&
        !keys.isMetaPressed;
  }

  /// On the web, paste keys are left to the browser so its `paste` event
  /// supplies the clipboard without prompting (Firefox and Safari otherwise
  /// show a "Paste" button for every `navigator.clipboard.readText`).
  /// Tab leaves a terminal without a shell, unless it was still meant for the
  /// shell. An open one gets every key.
  KeyEventResult _onKey(FocusNode _, KeyEvent event) {
    if (_hasBrowserPaste && _isPasteKey(event)) {
      return KeyEventResult.skipRemainingHandlers;
    }
    if (!_status.canOpen) return KeyEventResult.ignored;
    final typing = _typing?.isActive ?? false;
    if (typing) _waitForPause();
    final keys = HardwareKeyboard.instance;
    if (typing ||
        event is! KeyDownEvent ||
        event.logicalKey != LogicalKeyboardKey.tab ||
        keys.isControlPressed ||
        keys.isAltPressed ||
        keys.isMetaPressed) {
      return KeyEventResult.ignored;
    }
    keys.isShiftPressed ? _focus.previousFocus() : _focus.nextFocus();
    return KeyEventResult.handled;
  }

  /// Whether nothing covers the page. It is in a navigator of its own, and
  /// dialogs are in the one around that, so every one is looked at.
  bool get _onTop {
    var route = ModalRoute.of(context);
    while (route != null) {
      if (!route.isCurrent) return false;
      final navigator = route.navigator;
      route = navigator == null ? null : ModalRoute.of(navigator.context);
    }
    return true;
  }

  static _Status _ended(ShellEnd end, {required bool console}) {
    if (end.error case final error?) return _Status.failed(error);
    if (end.lost) return const _Status(_Phase.ended, text: connectionLost);
    // It is only looked at: nothing in the instance ended with it.
    if (console) return const _Status(_Phase.ended, text: 'Console closed');
    return _Status(
      _Phase.ended,
      text: end.code == null ? 'Shell ended' : 'Shell ended (code ${end.code})',
    );
  }

  /// Goes to a new line below everything on the screen, and says there that what
  /// follows is a new shell. The last one may have been cut off inside a
  /// full-screen program, so its modes and colours are undone too.
  void _startBelow({required bool console}) {
    _terminal
      ..write('\x18') // ends an escape sequence that was cut off
      ..useMainBuffer()
      ..softResetTerminal()
      // The palette, the text, the background and the cursor.
      ..write('\x1b]104\x07\x1b]110\x07\x1b]111\x07\x1b]112\x07');
    final buffer = _terminal.buffer;
    var last = buffer.height - 1;
    while (last >= 0 && buffer.lines[last].getTrimmedLength() == 0) {
      last--;
    }
    if (last < 0) return; // nothing there yet
    final row = last - buffer.scrollBack + 1;
    _terminal.write(row < 1 ? '\x1b[H' : '\x1b[$row;1H\r\n');
    // A console is the same one again: what runs in the instance went on.
    if (!console) _terminal.write('\x1b[2m── New shell ──\x1b[0m\r\n');
  }

  /// What was typed or pasted, and what the terminal answers by itself.
  void _onInput(String text) {
    final connection = _connection;
    if (connection == null) return;
    // A character is at least one byte, so most text needs no counting.
    if (text.length > _maxInput ||
        text.length * 3 > _maxInput && utf8.encode(text).length > _maxInput) {
      return _say('That is more than 256 KiB. Nothing was sent.');
    }
    connection.input(text);
  }

  void _say(String text) =>
      ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(text)));

  bool _onBrowserPaste(String text) {
    if (!mounted || !_visible || !_onTop || !_focus.hasFocus) return false;
    _pasteText(text);
    return true;
  }

  void _pasteText(String text) {
    if (text.isEmpty) return;
    _terminal.paste(text);
    _selection.clearSelection();
  }

  /// As the view does it by itself, which says nothing when it can't.
  Future<void> _paste() async {
    final ClipboardData? data;
    try {
      data = await Clipboard.getData(Clipboard.kTextPlain);
    } on PlatformException {
      if (mounted) _say("The browser didn't allow reading the clipboard.");
      return;
    }
    final text = data?.text ?? '';
    if (!mounted) return;
    _pasteText(text);
  }

  /// The view does this itself for what is typed, but not for the extra keys.
  void _toBottom() {
    final view = _viewKey.currentState?.laidOutRenderTerminal;
    if (view != null && _scroll.hasClients) _scroll.jumpTo(view.followOffset);
  }

  @override
  Widget build(BuildContext context) {
    final fontSize = ref.watch(terminalFontSizeProvider);
    final fills = terminalFillsScreen(context);
    final keysAlways = fills || defaultTargetPlatform == TargetPlatform.android;
    // With the whole screen, the bar isn't there while a shell is open. Before
    // that it covers the last lines, so that opening doesn't change the size;
    // once the shell has ended they are worth reading, so it goes below them.
    final covers = fills && _status.phase != _Phase.ended;
    return LayoutBuilder(
      builder: (context, box) {
        final bar = ConstrainedBox(
          // On a phone's side, a long error leaves some of the terminal.
          constraints: BoxConstraints(maxHeight: box.maxHeight / 2),
          child: _bar(context, keysButton: !keysAlways),
        );
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Expanded(
              child: Stack(
                fit: StackFit.expand,
                children: [
                  PinchFont(child: _view(fontSize, padding: fills ? 4 : 8)),
                  if (covers && _status.phase != _Phase.open)
                    Align(alignment: Alignment.bottomCenter, child: bar),
                ],
              ),
            ),
            if (!covers) bar,
            if (keysAlways || _keysAsked)
              ExtraKeys(_terminal, onSent: _toBottom),
          ],
        );
      },
    );
  }

  /// To a screen reader it is one thing, which brings up the keyboard. The
  /// view's own tap would select a line instead. It isn't said to be a text
  /// field. On the web, Flutter types only into those while a screen reader is
  /// on, so what is typed there probably doesn't arrive (not tried).
  Widget _view(double fontSize, {required double padding}) => ListenableBuilder(
    listenable: _focus,
    builder: (context, view) => Semantics(
      container: true,
      excludeSemantics: true,
      label: 'Terminal, ${widget.title}',
      focused: _focus.hasFocus,
      onFocus: _focus.requestFocus,
      onTap: () => _viewKey.currentState?.requestKeyboard(),
      child: view,
    ),
    child: Listener(
      // The view takes the focus only from a click, not from a drag that starts
      // at once, and what that selects couldn't be copied then.
      onPointerDown: _touch ? null : (_) => _focus.requestFocus(),
      child: TerminalView(
        _terminal,
        key: _viewKey,
        controller: _selection,
        scrollController: _scroll,
        focusNode: _focus,
        onKeyEvent: _onKey,
        onPaste: _paste,
        // Dark in both themes of the app: that is what programs expect.
        theme: TerminalThemes.defaultTheme,
        textStyle: TerminalStyle(fontFamily: monoFont, fontSize: fontSize),
        padding: EdgeInsets.all(padding),
        // No autocorrection, suggestions or learning on phone keyboards.
        keyboardType: TextInputType.visiblePassword,
        enableSuggestions: false,
        deleteDetection: defaultTargetPlatform == TargetPlatform.android,
      ),
    ),
  );

  /// How the shell is doing, with a button for the extra keys if they aren't
  /// always there. Next to other things on the page it is always there, so
  /// that the terminal keeps its size when a shell opens.
  Widget _bar(BuildContext context, {required bool keysButton}) {
    final status = _status;
    return Material(
      color: Theme.of(context).colorScheme.surface,
      child: Focus(
        focusNode: _barFocus,
        includeSemantics: false,
        child: Row(
          children: [
            Expanded(
              child: SingleChildScrollView(
                child: Container(
                  constraints: const BoxConstraints(minHeight: 48),
                  alignment: Alignment.centerLeft,
                  padding: const EdgeInsets.symmetric(horizontal: Space.lg),
                  child: Wrap(
                    crossAxisAlignment: WrapCrossAlignment.center,
                    spacing: Space.md,
                    children: [
                      if (status.text.isNotEmpty)
                        Semantics(liveRegion: true, child: Text(status.text)),
                      if (status.canOpen)
                        TextButton(
                          key: const ValueKey('shell-connect'),
                          focusNode: _button,
                          onPressed: connect,
                          child: Text(
                            status.phase == _Phase.idle
                                ? 'Open shell'
                                : 'Reconnect',
                          ),
                        ),
                      if (status.code case final code?)
                        for (final action in widget.actions)
                          if (action.code == code)
                            TextButton(
                              key: ValueKey('shell-action:$code'),
                              onPressed: action.onTap,
                              child: Text(action.label),
                            ),
                    ],
                  ),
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
