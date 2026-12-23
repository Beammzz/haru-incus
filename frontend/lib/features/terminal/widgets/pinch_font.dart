import 'package:flutter/gestures.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

/// The font size of all terminals. Kept until the app closes.
class TerminalFontSize extends Notifier<double> {
  static const smallest = 8.0;
  static const largest = 24.0;

  @override
  double build() => 14;

  /// To the nearest whole size within the limits: each one is a new size of
  /// the terminal, which the program in it hears of.
  void set(double size) =>
      state = size.roundToDouble().clamp(smallest, largest);
}

final terminalFontSizeProvider = NotifierProvider<TerminalFontSize, double>(
  TerminalFontSize.new,
);

/// Two fingers on [child] change the [terminalFontSizeProvider].
class PinchFont extends ConsumerStatefulWidget {
  const PinchFont({super.key, required this.child});

  final Widget child;

  @override
  ConsumerState<PinchFont> createState() => _PinchFontState();
}

class _PinchFontState extends ConsumerState<PinchFont> {
  /// The size when the fingers began to move.
  double _from = 0;

  @override
  Widget build(BuildContext context) => RawGestureDetector(
    gestures: {
      _PinchRecognizer: GestureRecognizerFactoryWithHandlers<_PinchRecognizer>(
        _PinchRecognizer.new,
        (pinch) => pinch
          ..onStart = () {
            _from = ref.read(terminalFontSizeProvider);
          }
          ..onScale = (scale) =>
              ref.read(terminalFontSizeProvider.notifier).set(_from * scale),
      ),
    },
    child: widget.child,
  );
}

/// Takes the touch as soon as there are two fingers. Otherwise the scrolling
/// under it mostly wins, as it needs a shorter way; and the terminal's own
/// pinch, which stops at other sizes and forgets them, would run as well.
class _PinchRecognizer extends OneSequenceGestureRecognizer {
  VoidCallback? onStart;

  /// How far apart they are now, as a multiple of that at [onStart].
  ValueChanged<double>? onScale;

  /// Two fingers that only rest move this much.
  static const _slop = 12.0;

  final _fingers = <int, Offset>{};
  bool _won = false;

  /// How far apart they were put down, then at [onStart].
  double _apart = 0;
  bool _started = false;

  double get _distance {
    final [one, two] = _fingers.values.toList();
    return (one - two).distance;
  }

  @override
  bool isPointerAllowed(PointerDownEvent event) =>
      event.kind == PointerDeviceKind.touch && super.isPointerAllowed(event);

  @override
  void addAllowedPointer(PointerDownEvent event) {
    super.addAllowedPointer(event);
    _fingers[event.pointer] = event.position;
    _begin();
    if (_fingers.length > 1) _won = true;
    if (_won) resolve(GestureDisposition.accepted);
  }

  /// Another finger, or one less: with two, it starts from there.
  void _begin() {
    _started = false;
    if (_fingers.length == 2) _apart = _distance;
  }

  @override
  void handleEvent(PointerEvent event) {
    if (event is PointerMoveEvent) {
      _fingers[event.pointer] = event.position;
      if (_won && _fingers.length == 2) _move(_distance);
    } else if (event is PointerUpEvent || event is PointerCancelEvent) {
      _fingers.remove(event.pointer);
      _begin();
    }
    stopTrackingIfPointerNoLongerDown(event);
  }

  void _move(double distance) {
    if (!_started) {
      if ((distance - _apart).abs() < _slop) return;
      _started = true;
      _apart = distance;
      onStart?.call();
    }
    if (_apart > 0) onScale?.call(distance / _apart);
  }

  @override
  void rejectGesture(int pointer) {
    // The first finger scrolls, or selects.
    _fingers.remove(pointer);
    stopTrackingPointer(pointer);
  }

  @override
  void didStopTrackingLastPointer(int pointer) {
    if (!_won) resolve(GestureDisposition.rejected);
    _won = false;
    _fingers.clear();
  }

  @override
  String get debugDescription => 'terminal pinch';
}
