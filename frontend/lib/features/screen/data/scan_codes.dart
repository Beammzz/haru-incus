import 'package:flutter/services.dart';

/// PC scan codes, set 1; `0xE0xx` for the extended ones.
abstract final class Scan {
  static const esc = 0x01;
  static const backspace = 0x0e;
  static const tab = 0x0f;
  static const enter = 0x1c;
  static const ctrl = 0x1d;
  static const shift = 0x2a;
  static const alt = 0x38;
  static const win = 0xe05b;
  static const delete = 0xe053;
  static const up = 0xe048;
  static const down = 0xe050;
  static const left = 0xe04b;
  static const right = 0xe04d;
}

/// By where a key is, not by what is on it: the guest has a layout of its own.
final _byPlace = <PhysicalKeyboardKey, int>{
  PhysicalKeyboardKey.escape: Scan.esc,
  PhysicalKeyboardKey.digit1: 0x02,
  PhysicalKeyboardKey.digit2: 0x03,
  PhysicalKeyboardKey.digit3: 0x04,
  PhysicalKeyboardKey.digit4: 0x05,
  PhysicalKeyboardKey.digit5: 0x06,
  PhysicalKeyboardKey.digit6: 0x07,
  PhysicalKeyboardKey.digit7: 0x08,
  PhysicalKeyboardKey.digit8: 0x09,
  PhysicalKeyboardKey.digit9: 0x0a,
  PhysicalKeyboardKey.digit0: 0x0b,
  PhysicalKeyboardKey.minus: 0x0c,
  PhysicalKeyboardKey.equal: 0x0d,
  PhysicalKeyboardKey.backspace: Scan.backspace,
  PhysicalKeyboardKey.tab: Scan.tab,
  PhysicalKeyboardKey.keyQ: 0x10,
  PhysicalKeyboardKey.keyW: 0x11,
  PhysicalKeyboardKey.keyE: 0x12,
  PhysicalKeyboardKey.keyR: 0x13,
  PhysicalKeyboardKey.keyT: 0x14,
  PhysicalKeyboardKey.keyY: 0x15,
  PhysicalKeyboardKey.keyU: 0x16,
  PhysicalKeyboardKey.keyI: 0x17,
  PhysicalKeyboardKey.keyO: 0x18,
  PhysicalKeyboardKey.keyP: 0x19,
  PhysicalKeyboardKey.bracketLeft: 0x1a,
  PhysicalKeyboardKey.bracketRight: 0x1b,
  PhysicalKeyboardKey.enter: Scan.enter,
  PhysicalKeyboardKey.controlLeft: Scan.ctrl,
  PhysicalKeyboardKey.keyA: 0x1e,
  PhysicalKeyboardKey.keyS: 0x1f,
  PhysicalKeyboardKey.keyD: 0x20,
  PhysicalKeyboardKey.keyF: 0x21,
  PhysicalKeyboardKey.keyG: 0x22,
  PhysicalKeyboardKey.keyH: 0x23,
  PhysicalKeyboardKey.keyJ: 0x24,
  PhysicalKeyboardKey.keyK: 0x25,
  PhysicalKeyboardKey.keyL: 0x26,
  PhysicalKeyboardKey.semicolon: 0x27,
  PhysicalKeyboardKey.quote: 0x28,
  PhysicalKeyboardKey.backquote: 0x29,
  PhysicalKeyboardKey.shiftLeft: Scan.shift,
  PhysicalKeyboardKey.backslash: 0x2b,
  PhysicalKeyboardKey.keyZ: 0x2c,
  PhysicalKeyboardKey.keyX: 0x2d,
  PhysicalKeyboardKey.keyC: 0x2e,
  PhysicalKeyboardKey.keyV: 0x2f,
  PhysicalKeyboardKey.keyB: 0x30,
  PhysicalKeyboardKey.keyN: 0x31,
  PhysicalKeyboardKey.keyM: 0x32,
  PhysicalKeyboardKey.comma: 0x33,
  PhysicalKeyboardKey.period: 0x34,
  PhysicalKeyboardKey.slash: 0x35,
  PhysicalKeyboardKey.shiftRight: 0x36,
  PhysicalKeyboardKey.numpadMultiply: 0x37,
  PhysicalKeyboardKey.altLeft: Scan.alt,
  PhysicalKeyboardKey.space: 0x39,
  PhysicalKeyboardKey.capsLock: 0x3a,
  PhysicalKeyboardKey.f1: 0x3b,
  PhysicalKeyboardKey.f2: 0x3c,
  PhysicalKeyboardKey.f3: 0x3d,
  PhysicalKeyboardKey.f4: 0x3e,
  PhysicalKeyboardKey.f5: 0x3f,
  PhysicalKeyboardKey.f6: 0x40,
  PhysicalKeyboardKey.f7: 0x41,
  PhysicalKeyboardKey.f8: 0x42,
  PhysicalKeyboardKey.f9: 0x43,
  PhysicalKeyboardKey.f10: 0x44,
  PhysicalKeyboardKey.numLock: 0x45,
  PhysicalKeyboardKey.scrollLock: 0x46,
  PhysicalKeyboardKey.numpad7: 0x47,
  PhysicalKeyboardKey.numpad8: 0x48,
  PhysicalKeyboardKey.numpad9: 0x49,
  PhysicalKeyboardKey.numpadSubtract: 0x4a,
  PhysicalKeyboardKey.numpad4: 0x4b,
  PhysicalKeyboardKey.numpad5: 0x4c,
  PhysicalKeyboardKey.numpad6: 0x4d,
  PhysicalKeyboardKey.numpadAdd: 0x4e,
  PhysicalKeyboardKey.numpad1: 0x4f,
  PhysicalKeyboardKey.numpad2: 0x50,
  PhysicalKeyboardKey.numpad3: 0x51,
  PhysicalKeyboardKey.numpad0: 0x52,
  PhysicalKeyboardKey.numpadDecimal: 0x53,
  PhysicalKeyboardKey.intlBackslash: 0x56,
  PhysicalKeyboardKey.f11: 0x57,
  PhysicalKeyboardKey.f12: 0x58,
  // Japanese keyboards.
  PhysicalKeyboardKey.kanaMode: 0x70,
  PhysicalKeyboardKey.intlRo: 0x73,
  PhysicalKeyboardKey.convert: 0x79,
  PhysicalKeyboardKey.nonConvert: 0x7b,
  PhysicalKeyboardKey.intlYen: 0x7d,
  PhysicalKeyboardKey.numpadEnter: 0xe01c,
  PhysicalKeyboardKey.controlRight: 0xe01d,
  PhysicalKeyboardKey.numpadDivide: 0xe035,
  PhysicalKeyboardKey.printScreen: 0xe037,
  PhysicalKeyboardKey.altRight: 0xe038,
  PhysicalKeyboardKey.home: 0xe047,
  PhysicalKeyboardKey.arrowUp: Scan.up,
  PhysicalKeyboardKey.pageUp: 0xe049,
  PhysicalKeyboardKey.arrowLeft: Scan.left,
  PhysicalKeyboardKey.arrowRight: Scan.right,
  PhysicalKeyboardKey.end: 0xe04f,
  PhysicalKeyboardKey.arrowDown: Scan.down,
  PhysicalKeyboardKey.pageDown: 0xe051,
  PhysicalKeyboardKey.insert: 0xe052,
  PhysicalKeyboardKey.delete: Scan.delete,
  PhysicalKeyboardKey.metaLeft: Scan.win,
  PhysicalKeyboardKey.metaRight: 0xe05c,
  PhysicalKeyboardKey.contextMenu: 0xe05d,
};

/// A phone's keyboard has no places, but sends these as keys.
final _byMeaning = <LogicalKeyboardKey, int>{
  LogicalKeyboardKey.backspace: Scan.backspace,
  LogicalKeyboardKey.enter: Scan.enter,
  LogicalKeyboardKey.tab: Scan.tab,
  LogicalKeyboardKey.escape: Scan.esc,
  LogicalKeyboardKey.arrowUp: Scan.up,
  LogicalKeyboardKey.arrowDown: Scan.down,
  LogicalKeyboardKey.arrowLeft: Scan.left,
  LogicalKeyboardKey.arrowRight: Scan.right,
};

int? scanCodeOf(KeyEvent event) =>
    _byPlace[event.physicalKey] ?? _byMeaning[event.logicalKey];

/// The rows of a US keyboard, from its first key on: plain and with Shift.
const _rows = [
  (0x02, '1234567890-=', '!@#\$%^&*()_+'),
  (0x10, 'qwertyuiop[]', 'QWERTYUIOP{}'),
  (0x1e, "asdfghjkl;'`", 'ASDFGHJKL:"~'),
  (0x2b, r'\zxcvbnm,./', '|ZXCVBNM<>?'),
  (0x39, ' ', ' '),
  (Scan.enter, '\n', '\n'),
  (Scan.tab, '\t', '\t'),
];

/// The key for [char] on a US keyboard, null if it has none.
({int code, bool shift})? usKey(String char) {
  for (final (first, plain, shifted) in _rows) {
    final at = plain.indexOf(char);
    if (at >= 0) return (code: first + at, shift: false);
    final up = shifted.indexOf(char);
    if (up >= 0) return (code: first + up, shift: true);
  }
  return null;
}
