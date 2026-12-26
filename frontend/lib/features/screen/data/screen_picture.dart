import 'dart:ui' as ui;

import 'package:flutter/foundation.dart';

import 'screen_messages.dart';

const _black = ui.Color(0xff000000); // raw: what a screen starts with

/// The picture of a VM's screen, put together from its pieces. It notifies
/// when it has changed.
///
/// Each cell of a grid has the newest piece over it. So nothing is copied for a
/// change, and a piece is let go when no cell shows it any more.
class ScreenPicture extends ChangeNotifier {
  /// Pieces begin at multiples of this.
  static const cell = 64;

  int _width = 0;
  int _height = 0;
  int _columns = 0;
  List<_Piece?> _cells = const [];
  bool _disposed = false;

  ui.Size get size => ui.Size(_width.toDouble(), _height.toDouble());

  /// Whether there is a screen at all yet.
  bool get isEmpty => _width == 0 || _height == 0;

  void resize(int width, int height) {
    _clear();
    _width = width;
    _height = height;
    _columns = (width / cell).ceil();
    _cells = List.filled(_columns * (height / cell).ceil(), null);
    notifyListeners();
  }

  /// Puts the [pieces] of one change in their places, all at once.
  Future<void> add(List<ScreenPiece> pieces) async {
    final images = await Future.wait([
      for (final piece in pieces) _decode(piece.file),
    ]);
    for (final (i, image) in images.indexed) {
      if (image == null) continue;
      if (_disposed) {
        image.dispose();
      } else {
        _place(pieces[i], image);
      }
    }
    if (!_disposed) notifyListeners();
  }

  /// Null for a piece that can't be read: the rest is still worth seeing.
  static Future<ui.Image?> _decode(Uint8List file) async {
    try {
      final codec = await ui.instantiateImageCodec(file);
      try {
        return (await codec.getNextFrame()).image;
      } finally {
        codec.dispose();
      }
    } on Object {
      return null;
    }
  }

  void _place(ScreenPiece at, ui.Image image) {
    final piece = _Piece(at.x, at.y, image);
    final right = (at.x + at.width).clamp(0, _width);
    final bottom = (at.y + at.height).clamp(0, _height);
    for (var y = at.y ~/ cell; y * cell < bottom; y++) {
      for (var x = at.x ~/ cell; x * cell < right; x++) {
        final index = y * _columns + x;
        piece.cells++;
        _cells[index]?.release();
        _cells[index] = piece;
      }
    }
    if (piece.cells == 0) image.dispose();
  }

  void _clear() {
    for (final piece in _cells) {
      piece?.release();
    }
    _cells = const [];
  }

  /// Draws it at its own size.
  void paint(ui.Canvas canvas) {
    final screen = ui.Offset.zero & size;
    canvas
      ..save()
      ..clipRect(screen)
      ..drawRect(screen, ui.Paint()..color = _black);
    // Without smooth edges, which would show as lines between the cells.
    final paint = ui.Paint()
      ..isAntiAlias = false
      ..filterQuality = ui.FilterQuality.medium;
    for (var i = 0; i < _cells.length; i++) {
      final piece = _cells[i];
      if (piece == null) continue;
      final x = i % _columns * cell;
      final y = i ~/ _columns * cell;
      final from = ui.Rect.fromLTRB(
        (x - piece.x).toDouble(),
        (y - piece.y).toDouble(),
        (x - piece.x + cell).clamp(0, piece.image.width).toDouble(),
        (y - piece.y + cell).clamp(0, piece.image.height).toDouble(),
      );
      canvas.drawImageRect(
        piece.image,
        from,
        from.shift(ui.Offset(piece.x.toDouble(), piece.y.toDouble())),
        paint,
      );
    }
    canvas.restore();
  }

  @override
  void dispose() {
    _disposed = true;
    _clear();
    super.dispose();
  }
}

class _Piece {
  _Piece(this.x, this.y, this.image);

  final int x;
  final int y;
  final ui.Image image;

  /// How many show it.
  int cells = 0;

  void release() {
    if (--cells == 0) image.dispose();
  }
}
