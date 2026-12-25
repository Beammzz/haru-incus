import 'package:flutter/foundation.dart';

import 'scan_codes.dart';
import 'screen_messages.dart';

/// Keys and pointer of a VM's screen: knows what is down, so that nothing
/// stays down. It notifies when a held key of the key row changes.
class ScreenInput extends ChangeNotifier {
  ScreenInput(this._send);

  final void Function(Uint8List message) _send;

  /// Down on the real keyboard.
  final _down = <int>{};

  /// Ctrl, Alt or Win from the key row: down until the next key.
  final _held = <int>{};
  int _x = 0;
  int _y = 0;
  int _buttons = 0;

  bool isHeld(int code) => _held.contains(code);

  void _key(int code, {required bool down}) =>
      _send(keyMessage(code, down: down));

  /// A key of the keyboard goes down, or is still down and repeats.
  void press(int code) {
    _down.add(code);
    _key(code, down: true);
  }

  void release(int code) {
    if (!_down.remove(code)) return;
    _key(code, down: false);
    if (!_isModifier(code)) letGo();
  }

  static bool _isModifier(int code) => const {
    Scan.ctrl,
    0xe01d,
    Scan.shift,
    0x36,
    Scan.alt,
    0xe038,
    Scan.win,
    0xe05c,
  }.contains(code);

  /// The whole keyboard comes up, as when it now types elsewhere.
  void releaseAll() {
    for (final code in _down) {
      _key(code, down: false);
    }
    _down.clear();
    letGo();
    if (_buttons != 0) pointer(_x, _y, 0);
  }

  /// Ctrl, Alt or Win of the key row.
  void toggle(int code) {
    final down = _held.add(code);
    if (!down) _held.remove(code);
    _key(code, down: down);
    notifyListeners();
  }

  /// Lets the held ones go.
  void letGo() {
    if (_held.isEmpty) return;
    for (final code in _held) {
      _key(code, down: false);
    }
    _held.clear();
    notifyListeners();
  }

  /// Down and up again, with what is held.
  void tap(int code) {
    _key(code, down: true);
    _key(code, down: false);
    letGo();
  }

  /// All of [codes] down, then up again.
  void chord(List<int> codes) {
    for (final code in codes) {
      _key(code, down: true);
    }
    for (final code in codes.reversed) {
      _key(code, down: false);
    }
    letGo();
  }

  /// Types [text] as on a US keyboard. False if some of it isn't on one.
  bool type(String text) {
    var all = true;
    for (final rune in text.runes) {
      final key = usKey(String.fromCharCode(rune));
      if (key == null) {
        all = false;
        continue;
      }
      if (key.shift) _key(Scan.shift, down: true);
      _key(key.code, down: true);
      _key(key.code, down: false);
      if (key.shift) _key(Scan.shift, down: false);
      letGo();
    }
    return all;
  }

  void pointer(int x, int y, int buttons) {
    if (x == _x && y == _y && buttons == _buttons) return;
    final released = _buttons != 0 && buttons == 0;
    _x = x;
    _y = y;
    _buttons = buttons;
    _send(pointerMessage(x, y, buttons));
    // Such as a click with Ctrl.
    if (released) letGo();
  }

  void click(int x, int y, int button) {
    pointer(x, y, 0);
    pointer(x, y, button);
    pointer(x, y, 0);
  }

  void wheel({required bool up}) => _send(wheelMessage(up: up));
}
