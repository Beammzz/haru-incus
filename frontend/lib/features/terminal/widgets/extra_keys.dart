import 'dart:async';
import 'dart:math';

import 'package:material_ui/material_ui.dart';

import '../../../core/tokens.dart';

import 'package:xterm_plus/xterm_plus.dart';

import '../data/sticky_keys.dart';

/// The keys that a phone's keyboard lacks, or that a browser keeps for itself.
/// Tapping them leaves the focus, and so the keyboard, where it is.
class ExtraKeys extends StatelessWidget {
  const ExtraKeys(this.terminal, {super.key, required this.onSent});

  final StickyTerminal terminal;

  /// Called after each key but Ctrl and Alt.
  final VoidCallback onSent;

  @override
  Widget build(BuildContext context) {
    final sticky = terminal.sticky;
    ExtraKey key(
      String label,
      TerminalKey key, {
      String? name,
      bool held = false,
    }) {
      void press() {
        terminal.keyInput(key);
        onSent();
      }

      return ExtraKey(
        label,
        name: name,
        onTap: press,
        onHeld: held ? press : null,
      );
    }

    ExtraKey text(String char, String name) => ExtraKey(
      char,
      name: name,
      onTap: () {
        terminal.textInput(char);
        onSent();
      },
    );

    return ExcludeFocus(
      child: Material(
        color: Theme.of(context).colorScheme.surfaceContainer,
        child: ListenableBuilder(
          listenable: sticky,
          builder: (context, _) {
            final keys = [
              key('Esc', TerminalKey.escape, name: 'Escape'),
              key('Tab', TerminalKey.tab),
              ExtraKey('Ctrl', state: sticky.ctrl, onTap: sticky.tapCtrl),
              ExtraKey('Alt', state: sticky.alt, onTap: sticky.tapAlt),
              key('←', TerminalKey.arrowLeft, name: 'Left', held: true),
              key('↑', TerminalKey.arrowUp, name: 'Up', held: true),
              key('↓', TerminalKey.arrowDown, name: 'Down', held: true),
              key('→', TerminalKey.arrowRight, name: 'Right', held: true),
              text('|', 'Pipe'),
              text('~', 'Tilde'),
              text('/', 'Slash'),
              text('-', 'Minus'),
            ];
            return ExtraKeyRow(keys);
          },
        ),
      ),
    );
  }
}

/// The [keys] side by side, over the whole width.
class ExtraKeyRow extends StatelessWidget {
  const ExtraKeyRow(this.keys, {super.key});

  final List<Widget> keys;

  static const _size = 44.0;

  /// How wide each of [count] is in a row of [width]: they fill it, or else
  /// the last one in sight is cut in half, which shows that there are more.
  static double _keyWidth(double width, int count) {
    if (width >= count * _size) return width / count;
    final whole = max(1, (width / _size - 0.5).floor());
    return max(_size, width / (whole + 0.5));
  }

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, box) => SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      child: Row(
        children: [
          for (final key in keys)
            ConstrainedBox(
              constraints: BoxConstraints(
                minHeight: _size,
                minWidth: _keyWidth(box.maxWidth, keys.length),
              ),
              child: key,
            ),
        ],
      ),
    ),
  );
}

/// One of them.
class ExtraKey extends StatefulWidget {
  ExtraKey(
    this.label, {
    String? name,
    required this.onTap,
    this.onHeld,
    this.state,
  }) : name = name ?? label,
       super(key: ValueKey('key:$label'));

  final String label;

  /// What a screen reader says.
  final String name;
  final VoidCallback onTap;

  /// Called again and again while it is held, for a key that repeats.
  final VoidCallback? onHeld;

  /// For Ctrl and Alt.
  final StickyState? state;

  @override
  State<ExtraKey> createState() => _ExtraKeyState();
}

class _ExtraKeyState extends State<ExtraKey> {
  static const _repeatEvery = Duration(milliseconds: 50);

  Timer? _repeat;

  /// Whether a finger is on it.
  bool _down = false;

  void _hold() {
    widget.onHeld?.call();
    // A screen reader's long press has no finger, so no end either.
    if (!_down) return;
    _repeat?.cancel();
    _repeat = Timer.periodic(_repeatEvery, (_) => widget.onHeld?.call());
  }

  void _release() {
    _down = false;
    _repeat?.cancel();
  }

  @override
  void dispose() {
    _release();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final state = widget.state;
    final (background, foreground) = switch (state) {
      StickyState.once => (
        scheme.secondaryContainer,
        scheme.onSecondaryContainer,
      ),
      StickyState.locked => (scheme.primary, scheme.onPrimary),
      _ => (Colors.transparent, scheme.onSurface),
    };
    return Semantics(
      container: true,
      button: true,
      label: widget.name,
      toggled: state == null ? null : state != StickyState.off,
      value: state == StickyState.locked ? 'Locked' : null,
      // Whatever ends the touch, a system gesture too, ends the repeating.
      child: Listener(
        onPointerDown: (_) => _down = true,
        onPointerUp: (_) => _release(),
        onPointerCancel: (_) => _release(),
        child: Ink(
          color: background,
          child: InkWell(
            onTap: widget.onTap,
            onLongPress: widget.onHeld == null ? null : _hold,
            child: Center(
              widthFactor: 1,
              heightFactor: 1,
              child: ExcludeSemantics(
                child: Text(
                  widget.label,
                  // This font has the arrows, which the web's other one may not.
                  style: codeStyle.copyWith(
                    fontSize: FontSizes.body,
                    color: foreground,
                    decoration: state == StickyState.locked
                        ? TextDecoration.underline
                        : null,
                    decorationColor: foreground,
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}
