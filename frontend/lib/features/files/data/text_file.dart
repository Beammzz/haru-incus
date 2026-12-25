import 'dart:convert';
import 'dart:typed_data';

/// The largest file the editor opens: a text field gets slow above this.
const maxTextBytes = 256 * 1024;

/// A text file as the editor has it, which can be turned back without changing
/// what nobody edited: a text field knows only `\n`.
class TextFile {
  const TextFile._(this.text, {required this.crlf, required this.bom});

  final String text;
  final bool crlf;
  final bool bom;

  static const _bom = [0xEF, 0xBB, 0xBF];

  /// Null if [bytes] aren't text, or text that couldn't be saved as it was.
  static TextFile? decode(List<int> bytes) {
    if (bytes.contains(0)) return null;
    final bom =
        bytes.length >= 3 &&
        bytes[0] == _bom[0] &&
        bytes[1] == _bom[1] &&
        bytes[2] == _bom[2];
    final String text;
    try {
      text = utf8.decode(bom ? bytes.sublist(3) : bytes);
    } on FormatException {
      return null;
    }
    if (!text.contains('\r')) return TextFile._(text, crlf: false, bom: bom);
    final unix = text.replaceAll('\r\n', '\n');
    // Mixed line ends, or a lone \r.
    if (unix.contains('\r') || unix.replaceAll('\n', '\r\n') != text) {
      return null;
    }
    return TextFile._(unix, crlf: true, bom: bom);
  }

  /// [text] with this file's line ends and byte order mark.
  Uint8List encode(String text) {
    final unix = text.replaceAll('\r\n', '\n');
    return Uint8List.fromList([
      if (bom) ..._bom,
      ...utf8.encode(crlf ? unix.replaceAll('\n', '\r\n') : unix),
    ]);
  }
}
