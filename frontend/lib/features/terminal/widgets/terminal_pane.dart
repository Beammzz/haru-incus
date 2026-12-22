import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';
import 'package:xterm_plus/xterm_plus.dart';

import '../../../core/api.dart';
import '../data/shell_connection.dart';
import '../data/shell_target.dart';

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

/// A terminal with one shell in it, and a bar that says how it is doing.
///
/// The shell lives as long as this widget. Another [target] needs another key.
class TerminalPane extends ConsumerStatefulWidget {
  const TerminalPane({
    super.key,
    required this.target,
    required this.autoStart,
    this.guard,
    this.onOpened,
    this.actions = const [],
  });

  final ShellTarget target;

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

  final _focus = FocusNode(debugLabel: 'terminal');
  late final _terminal = Terminal(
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

  @override
  void initState() {
    super.initState();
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
    if (!_visible || was || _touch) return;
    // Back from another tab, which took the focus. On a phone that would bring
    // up the keyboard over half the output: there, a tap does it.
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && _status.phase == _Phase.open) _takeFocus();
    });
  }

  @override
  void dispose() {
    _terminal.onOutput = null;
    // Not open yet, so nobody was asked: it must not open after all.
    _opening?.cancel();
    _connection?.close().ignore();
    _connection = null;
    _focus.dispose();
    super.dispose();
  }

  /// Opens the shell, below what an earlier one left. [target] is used just
  /// this once, in place of the widget's.
  Future<void> connect([ShellTarget? target]) async {
    if (!mounted || !_status.canOpen) return;
    final before = _status;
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
      if (mounted) setState(() => _status = _Status.failed(error));
      return;
    }
    final connection = opened;
    if (!mounted) {
      connection?.close().ignore();
    } else if (connection == null) {
      // The guard said no: as if nothing had been asked.
      setState(() => _status = ifRefused);
    } else {
      _attach(connection);
    }
  }

  void _attach(ShellConnection connection) {
    _startBelow();
    _connection = connection;
    // It may have changed while the shell was opening.
    connection.resize(_terminal.viewWidth, _terminal.viewHeight);
    connection.output.listen((text) {
      if (mounted) _terminal.write(text);
    });
    connection.done.then((end) {
      if (!mounted) return;
      _connection = null;
      setState(() => _status = _ended(end));
    });
    setState(() => _status = const _Status(_Phase.open));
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

  static _Status _ended(ShellEnd end) {
    if (end.error case final error?) return _Status.failed(error);
    if (end.lost) return const _Status(_Phase.ended, text: connectionLost);
    return _Status(
      _Phase.ended,
      text: end.code == null ? 'Shell ended' : 'Shell ended (code ${end.code})',
    );
  }

  /// Goes to a new line below everything on the screen. The last shell may have
  /// been cut off inside a full-screen program, so its modes are undone too.
  void _startBelow() {
    _terminal
      ..write('\x18') // ends an escape sequence that was cut off
      ..useMainBuffer()
      ..softResetTerminal();
    final buffer = _terminal.buffer;
    var last = buffer.height - 1;
    while (last >= 0 && buffer.lines[last].getTrimmedLength() == 0) {
      last--;
    }
    if (last < 0) return; // nothing there yet
    final row = last - buffer.scrollBack + 1;
    _terminal.write(row < 1 ? '\x1b[H' : '\x1b[$row;1H\r\n');
  }

  /// What was typed or pasted, and what the terminal answers by itself.
  void _onInput(String text) {
    final connection = _connection;
    if (connection == null) return;
    // A character is at least one byte, so most text needs no counting.
    if (text.length > _maxInput ||
        text.length * 3 > _maxInput && utf8.encode(text).length > _maxInput) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(
          content: Text('That is more than 256 KiB. Nothing was sent.'),
        ),
      );
      return;
    }
    connection.input(text);
  }

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      Expanded(
        child: TerminalView(
          _terminal,
          focusNode: _focus,
          // Dark in both themes of the app: that is what programs expect.
          theme: TerminalThemes.defaultTheme,
          textStyle: const TerminalStyle(
            fontFamily: 'JetBrainsMono',
            fontSize: 14,
          ),
          padding: const EdgeInsets.all(8),
          // No autocorrection, suggestions or learning on phone keyboards.
          keyboardType: TextInputType.visiblePassword,
          enableSuggestions: false,
          deleteDetection: defaultTargetPlatform == TargetPlatform.android,
        ),
      ),
      _bar(context),
    ],
  );

  /// Always there, so that the terminal keeps its size when a shell opens.
  Widget _bar(BuildContext context) {
    final status = _status;
    return Container(
      constraints: const BoxConstraints(minHeight: 48),
      alignment: Alignment.centerLeft,
      padding: const EdgeInsets.symmetric(horizontal: 16),
      child: Wrap(
        crossAxisAlignment: WrapCrossAlignment.center,
        spacing: 12,
        children: [
          if (status.text.isNotEmpty)
            Semantics(liveRegion: true, child: Text(status.text)),
          if (status.canOpen)
            TextButton(
              key: const ValueKey('shell-connect'),
              onPressed: connect,
              child: Text(
                status.phase == _Phase.idle ? 'Open shell' : 'Reconnect',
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
    );
  }
}
