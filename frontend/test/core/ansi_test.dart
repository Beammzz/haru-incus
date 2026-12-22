import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/ansi.dart';

void main() {
  test('strip_ansi', () {
    expect(stripAnsi('\x1B[1;32mok\x1B[0m done'), 'ok done');
    expect(stripAnsi('\x1B[2J\x1B[001;001H\x1B[=3hBdsDxe'), 'BdsDxe');
    expect(stripAnsi('\x1B]0;a title\x07text'), 'text');
    expect(stripAnsi('\x1B]0;a title\x1B\\text'), 'text');
    expect(stripAnsi('\x1B(Btext\x1B7\x1B='), 'text');
    expect(stripAnsi('one\r\ntwo\n\tthree'), 'one\ntwo\n\tthree');
    expect(stripAnsi('bell\x07 null\x00 back\x08'), 'bell null back');
    expect(stripAnsi('é ไทย 🎉'), 'é ไทย 🎉');
  });
}
