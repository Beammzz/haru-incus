final _escapes = RegExp(
  // CSI: colours, cursor moves, clearing.
  r'\x1B\[[0-?]*[ -/]*[@-~]'
  // OSC: window titles and links, ended by BEL or ESC \.
  r'|\x1B\][^\x07\x1B]*(?:\x07|\x1B\\)?'
  // The short ones: character sets, saving the cursor.
  r'|\x1B[ -/]*[0-~]',
);

/// Control characters but `\n` and `\t`.
final _controls = RegExp(r'[\x00-\x08\x0B-\x1F\x7F-\x9F]');

/// Terminal output as plain text: no escape sequences, `\n` line ends.
String stripAnsi(String text) => text
    .replaceAll(_escapes, '')
    .replaceAll('\r\n', '\n')
    .replaceAll(_controls, '');
