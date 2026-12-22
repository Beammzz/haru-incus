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
