import 'dart:typed_data';

/// What the agent sends about a VM's screen. The messages are in
/// `docs/specs/spec-screen.md`.
sealed class ScreenMessage {
  const ScreenMessage();
}

/// The screen has this size now, and is black.
class ScreenSize extends ScreenMessage {
  const ScreenSize(this.width, this.height);

  final int width;
  final int height;
}

/// A piece of the picture, as a PNG or JPEG file.
class ScreenPiece extends ScreenMessage {
  const ScreenPiece(this.x, this.y, this.width, this.height, this.file);

  final int x;
  final int y;
  final int width;
  final int height;
  final Uint8List file;
}

/// All pieces of one change are here.
class ScreenFrameEnd extends ScreenMessage {
  const ScreenFrameEnd();
}

/// Turns the stream's bytes, in pieces of any size, into messages.
class ScreenDecoder {
  Uint8List _waiting = Uint8List(0);
  int _used = 0;

  /// Far above any piece: a stream that says more is not a screen's.
  static const _maxMessage = 64 * 1024 * 1024;

  /// The messages that are complete with [bytes].
  List<ScreenMessage> add(List<int> bytes) {
    _keep(bytes);
    final messages = <ScreenMessage>[];
    var at = 0;
    final view = ByteData.sublistView(_waiting);
    while (_used - at >= 5) {
      final length = view.getUint32(at);
      if (length < 1 || length > _maxMessage) {
        throw const FormatException('not a screen');
      }
      if (_used - at - 4 < length) break;
      final message = _read(
        _waiting[at + 4],
        // A copy: the buffer is used again.
        Uint8List.fromList(
          Uint8List.sublistView(_waiting, at + 5, at + 4 + length),
        ),
      );
      if (message != null) messages.add(message);
      at += 4 + length;
    }
    if (at > 0) {
      _waiting.setRange(0, _used - at, _waiting, at);
      _used -= at;
    }
    return messages;
  }

  void _keep(List<int> bytes) {
    final needed = _used + bytes.length;
    if (needed > _waiting.length) {
      final larger = Uint8List(needed * 2);
      larger.setRange(0, _used, _waiting);
      _waiting = larger;
    }
    _waiting.setRange(_used, needed, bytes);
    _used = needed;
  }

  static ScreenMessage? _read(int type, Uint8List data) {
    final view = ByteData.sublistView(data);
    return switch (type) {
      1 when data.length >= 4 => ScreenSize(
        view.getUint16(0),
        view.getUint16(2),
      ),
      2 when data.length > 8 => ScreenPiece(
        view.getUint16(0),
        view.getUint16(2),
        view.getUint16(4),
        view.getUint16(6),
        // A copy, not a view: where the browser has no ImageDecoder (Firefox),
        // Flutter decodes the whole buffer behind a view, from its start.
        data.sublist(8),
      ),
      3 => const ScreenFrameEnd(),
      _ => null, // one this app version does not know
    };
  }
}

Uint8List _message(int type, List<int> data) =>
    Uint8List.fromList([0, 0, 0, data.length + 1, type, ...data]);

List<int> _u16(int n) => [n >> 8 & 0xff, n & 0xff];

/// The key with the PC scan code [code] goes down or up.
Uint8List keyMessage(int code, {required bool down}) =>
    _message(1, [down ? 1 : 0, ..._u16(code)]);

/// The pointer is at a place of the screen with these [buttons] down: 1 left,
/// 2 middle, 4 right.
Uint8List pointerMessage(int x, int y, int buttons) =>
    _message(2, [..._u16(x), ..._u16(y), buttons]);

Uint8List wheelMessage({required bool up}) => _message(3, [up ? 1 : 0]);

/// The answer to each [ScreenFrameEnd], once it is on this screen.
Uint8List shownMessage() => _message(4, const []);
