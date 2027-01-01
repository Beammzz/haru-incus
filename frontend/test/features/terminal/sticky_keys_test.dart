import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/terminal/data/sticky_keys.dart';
import 'package:xterm_plus/xterm_plus.dart';

void main() {
  late StickyKeys sticky;
  setUp(() => sticky = StickyKeys());
  tearDown(() => sticky.dispose());

  /// [text] typed with Ctrl, Alt or both.
  String typed(String text, {bool ctrl = false, bool alt = false}) {
    if (ctrl) sticky.tapCtrl();
    if (alt) sticky.tapAlt();
    return sticky.applyToText(text);
  }

  test('ctrl gives the control character, as in xterm', () {
    for (final (text, sent) in [
      ('a', '\x01'), ('Z', '\x1a'), (' ', '\x00'), ('@', '\x00'), //
      ('[', '\x1b'), (r'\', '\x1c'), (']', '\x1d'), ('^', '\x1e'),
      ('_', '\x1f'), ('/', '\x1f'), ('-', '\x1f'), ('?', '\x7f'),
      ('|', '\x1c'), ('~', '\x1e'), ('2', '\x00'), ('6', '\x1e'),
      ('8', '\x7f'),
      // Those that have none stay what they are.
      ('1', '1'), ('.', '.'), ('é', 'é'),
    ]) {
      expect(typed(text, ctrl: true), sent, reason: text);
      expect(sticky.ctrl, StickyState.off, reason: text);
    }
  });

  test('alt puts an escape before it', () {
    expect(typed('.', alt: true), '\x1b.');
    expect(typed('é', alt: true), '\x1bé');
    expect(typed('c', ctrl: true, alt: true), '\x1b\x03');
    expect(sticky.applyToText('c'), 'c');
  });

  test('a longer text is no key, and uses nothing up', () {
    expect(typed('hello', ctrl: true), 'hello');
    expect(sticky.applyToText(''), '');
    expect(sticky.ctrl, StickyState.once);
    // An emoji is one character.
    expect(sticky.applyToText('👍🏽'), '👍🏽');
    expect(sticky.ctrl, StickyState.off);
  });

  test('keys', () {
    final sent = <String>[];
    final terminal = Terminal(
      onOutput: sent.add,
      inputHandler: CascadeInputHandler([sticky, defaultInputHandler]),
    );
    sticky.tapCtrl();
    terminal.keyInput(TerminalKey.arrowLeft);
    terminal.keyInput(TerminalKey.arrowLeft);
    sticky
      ..tapCtrl()
      ..tapAlt();
    terminal.keyInput(TerminalKey.keyC);
    // A real Alt together with the tapped Ctrl.
    sticky.tapCtrl();
    terminal.keyInput(TerminalKey.keyC, alt: true);
    expect(sent, ['\x1b[1;5D', '\x1b[D', '\x1b\x03', '\x1b\x03']);
    expect((sticky.ctrl, sticky.alt), (StickyState.off, StickyState.off));
  });

  test('arrows, Esc and Tab with Ctrl, Alt and both', () {
    final sent = <String>[];
    final terminal = Terminal(
      onOutput: sent.add,
      inputHandler: CascadeInputHandler([sticky, defaultInputHandler]),
    );
    // Alt with Left and Right is xterm_plus's own: a word at a time, as Ctrl.
    for (final (key, ctrl, alt, both) in [
      (TerminalKey.arrowUp, '\x1b[1;5A', '\x1b[1;3A', '\x1b[1;7A'),
      (TerminalKey.arrowDown, '\x1b[1;5B', '\x1b[1;3B', '\x1b[1;7B'),
      (TerminalKey.arrowRight, '\x1b[1;5C', '\x1b[1;5C', '\x1b[1;7C'),
      (TerminalKey.arrowLeft, '\x1b[1;5D', '\x1b[1;5D', '\x1b[1;7D'),
      (TerminalKey.escape, '\x1b', '\x1b', '\x1b'),
      (TerminalKey.tab, '\t', '\t', '\t'),
    ]) {
      for (final (withCtrl, withAlt, expected) in [
        (true, false, ctrl),
        (false, true, alt),
        (true, true, both),
      ]) {
        final reason = '$key, ctrl $withCtrl, alt $withAlt';
        sent.clear();
        if (withCtrl) sticky.tapCtrl();
        if (withAlt) sticky.tapAlt();
        terminal.keyInput(key);
        expect(sent, [expected], reason: reason);
        expect(sticky.ctrl, StickyState.off, reason: reason);
        expect(sticky.alt, StickyState.off, reason: reason);
        expect(sticky.applyToText('c'), 'c', reason: reason);
      }
    }
  });

  test('a key that sends nothing uses nothing up', () {
    final terminal = Terminal(
      inputHandler: CascadeInputHandler([sticky, defaultInputHandler]),
    );
    sticky
      ..tapCtrl()
      ..tapAlt();
    for (final key in [TerminalKey.shift, TerminalKey.digit1]) {
      expect(terminal.keyInput(key), isFalse);
      expect(sticky.ctrl, StickyState.once);
      expect(sticky.alt, StickyState.once);
    }
    // With Alt alone a letter is left to its text, which has its case.
    sticky
      ..reset()
      ..tapAlt();
    expect(terminal.keyInput(TerminalKey.keyB), isFalse);
    expect(sticky.alt, StickyState.once);
  });

  test('scrolling in a full-screen program is no key, and uses nothing up', () {
    final sent = <String>[];
    final terminal = Terminal(
      onOutput: sent.add,
      inputHandler: CascadeInputHandler([sticky, defaultInputHandler]),
    );
    sticky
      ..tapCtrl()
      ..tapAlt();
    terminal.keyInput(TerminalKey.arrowUp, simulatedScroll: true);
    expect(sent, ['\x1b[A']);
    expect(sticky.ctrl, StickyState.once);
    expect(sticky.alt, StickyState.once);
    terminal.keyInput(TerminalKey.arrowUp);
    expect(sent.last, '\x1b[1;7A');
    expect(sticky.ctrl, StickyState.off);
  });

  test('tells when it changes', () {
    var changes = 0;
    sticky.addListener(() => changes++);
    sticky.applyToText('a');
    expect(changes, 0);
    typed('a', ctrl: true);
    expect(changes, 2);
    sticky.reset();
    expect(changes, 2);
  });
}
