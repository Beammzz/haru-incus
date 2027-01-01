import 'dart:async';

import 'package:flutter/gestures.dart' show kDoubleTapTimeout;
import 'package:flutter/widgets.dart';
import 'package:xterm_plus/xterm_plus.dart';

/// [once] counts for the next key, [locked] until it is tapped again.
enum StickyState { off, once, locked }

/// Ctrl and Alt as keys to tap before another, for keyboards without them.
///
/// Put in front of the [defaultInputHandler], it adds them to a key. What the
/// terminal gets as text and not as a key goes through [applyToText].
class StickyKeys extends ChangeNotifier implements TerminalInputHandler {
  final _ctrl = _Sticky();
  final _alt = _Sticky();

  StickyState get ctrl => _ctrl.state;
  StickyState get alt => _alt.state;

  void tapCtrl() => _tap(_ctrl);

  void tapAlt() => _tap(_alt);

  void _tap(_Sticky key) {
    key.tap();
    notifyListeners();
  }

  /// Both off, as for a new shell.
  void reset() {
    if (!_ctrl.isOn && !_alt.isOn) return;
    _ctrl.free();
    _alt.free();
    notifyListeners();
  }

  void _used() {
    if (_ctrl.state != StickyState.once && _alt.state != StickyState.once) {
      return;
    }
    _ctrl.used();
    _alt.used();
    notifyListeners();
  }

  @override
  void dispose() {
    _ctrl.free();
    _alt.free();
    super.dispose();
  }

  /// Null, with nothing used up, for a key that sends nothing by itself: Shift,
  /// or one whose text comes next and gets them in [applyToText]. Also for an
  /// arrow that stands for scrolling in a full-screen program: nobody pressed it.
  @override
  String? call(TerminalKeyboardEvent event) {
    if (!_ctrl.isOn && !_alt.isOn || event.simulatedScroll) return null;
    final ctrl = event.ctrl || _ctrl.isOn;
    final alt = event.alt || _alt.isOn;
    final isLetter =
        event.key.index >= TerminalKey.keyA.index &&
        event.key.index <= TerminalKey.keyZ.index;
    // b and B are the same key, but not the same with Alt.
    if (isLetter && !ctrl && !event.alt) return null;
    var sent = defaultInputHandler(
      // xterm has no keys with both; see below.
      event.copyWith(ctrl: ctrl, alt: alt && !(isLetter && ctrl)),
    );
    if (sent == null) {
      final plain = defaultInputHandler(event);
      if (plain == null) return null;
      // xterm_plus knows every arrow with both, but for these two.
      sent = switch (event.key) {
        TerminalKey.arrowRight when ctrl && alt => '\x1b[1;7C',
        TerminalKey.arrowLeft when ctrl && alt => '\x1b[1;7D',
        _ => plain,
      };
    }
    if (isLetter && ctrl && alt) sent = '\x1b$sent';
    _used();
    return sent;
  }

  /// What to send for a [text] typed now. Only a single character is a key:
  /// more than that is sent as it is, and uses nothing up.
  String applyToText(String text) {
    if (!_ctrl.isOn && !_alt.isOn || text.characters.length != 1) return text;
    final sent =
        '${_alt.isOn ? '\x1b' : ''}${_ctrl.isOn ? _control(text) : text}';
    _used();
    return sent;
  }

  /// [char] with Ctrl, as xterm sends it, or itself if it has no such form.
  static String _control(String char) {
    final code = char.codeUnitAt(0);
    return switch (char) {
      ' ' || '2' => '\x00',
      '3' || '4' || '5' || '6' || '7' => String.fromCharCode(code - 0x18),
      '/' || '-' => '\x1f',
      '8' || '?' => '\x7f',
      _ when code >= 0x40 && code < 0x7f => String.fromCharCode(code & 0x1f),
      _ => char,
    };
  }
}

/// One of the two.
class _Sticky {
  StickyState state = StickyState.off;

  /// Runs while a second tap would make it a double tap.
  Timer? _double;

  bool get isOn => state != StickyState.off;

  void tap() {
    final isSecond = _double?.isActive ?? false;
    _double?.cancel();
    switch (state) {
      case StickyState.off:
        state = StickyState.once;
        _double = Timer(kDoubleTapTimeout, () {});
      case StickyState.once:
        state = isSecond ? StickyState.locked : StickyState.off;
      case StickyState.locked:
        state = StickyState.off;
    }
  }

  void used() {
    if (state == StickyState.once) free();
  }

  void free() {
    _double?.cancel();
    state = StickyState.off;
  }
}

/// A [Terminal] that adds [sticky] to what is typed, but not to a paste.
class StickyTerminal extends Terminal {
  StickyTerminal(
    this.sticky, {
    super.maxLines,
    super.platform,
    super.onOutput,
    super.onResize,
  }) : super(inputHandler: CascadeInputHandler([sticky, defaultInputHandler]));

  final StickyKeys sticky;
  bool _pasting = false;

  @override
  void textInput(String text) =>
      super.textInput(_pasting ? text : sticky.applyToText(text));

  @override
  void paste(String text) {
    _pasting = true;
    try {
      super.paste(text); // calls textInput
    } finally {
      _pasting = false;
    }
  }
}
