import 'dart:async';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../data/scan_codes.dart';
import '../data/screen_input.dart';
import '../data/screen_picture.dart';

/// A VM's [picture], as large as fits, with mouse, touch and keyboard.
class ScreenView extends StatefulWidget {
  const ScreenView({
    super.key,
    required this.picture,
    required this.input,
    required this.focusNode,
    required this.title,
    required this.enabled,
  });

  final ScreenPicture picture;
  final ScreenInput input;
  final FocusNode focusNode;

  /// The name of the VM, for a screen reader.
  final String title;

  /// Whether it is connected.
  final bool enabled;

  @override
  State<ScreenView> createState() => ScreenViewState();
}

enum _Touch { none, waiting, dragging, scrolling, done }

class ScreenViewState extends State<ScreenView> {
  static const _longPress = Duration(milliseconds: 500);

  /// How far fingers or a wheel go for one step of the guest's wheel.
  static const _wheelStep = 40.0;

  /// What the hidden field has at rest: something to delete on both sides.
  static const _rest = TextEditingValue(
    text: '    ',
    selection: TextSelection.collapsed(offset: 2),
  );

  final _typed = TextEditingController.fromValue(_rest);
  final _keyboard = FocusNode(debugLabel: 'screen keyboard');

  /// Of the picture, to know where in it a pointer is.
  final _box = GlobalKey();

  /// Fingers that are down, and where.
  final _fingers = <int, Offset>{};
  var _touch = _Touch.none;
  Offset _start = Offset.zero;
  Timer? _hold;
  double _scrolled = 0;

  /// How many there are: a new one can come before the last one is gone.
  static var _shown = 0;

  ScreenInput get _input => widget.input;

  /// What is let go while another app is in front isn't seen here.
  late final AppLifecycleListener _app;

  @override
  void initState() {
    super.initState();
    _app = AppLifecycleListener(onInactive: () => _input.releaseAll());
    if (kIsWeb && _shown++ == 0) {
      BrowserContextMenu.disableContextMenu().ignore();
    }
  }

  @override
  void dispose() {
    if (kIsWeb && --_shown == 0) {
      BrowserContextMenu.enableContextMenu().ignore();
    }
    _app.dispose();
    _hold?.cancel();
    _typed.dispose();
    _keyboard.dispose();
    super.dispose();
  }

  /// Brings up a phone's keyboard, or lets it go.
  void toggleKeyboard() =>
      _keyboard.hasFocus ? widget.focusNode.requestFocus() : _showKeyboard();

  void _showKeyboard() {
    _keyboard.requestFocus();
    // It may have been closed with the field still focused.
    SystemChannels.textInput.invokeMethod<void>('TextInput.show').ignore();
  }

  /// Where [at] is on the guest's screen. Outside it, the nearest place.
  (int, int) _place(Offset at) {
    final box = _box.currentContext!.findRenderObject()! as RenderBox;
    final size = widget.picture.size;
    final local = box.globalToLocal(at);
    return (
      (local.dx / box.size.width * size.width).floor().clamp(
        0,
        size.width.toInt() - 1,
      ),
      (local.dy / box.size.height * size.height).floor().clamp(
        0,
        size.height.toInt() - 1,
      ),
    );
  }

  bool get _ready => widget.enabled && !widget.picture.isEmpty;

  static bool _isTouch(PointerEvent event) =>
      event.kind == PointerDeviceKind.touch ||
      event.kind == PointerDeviceKind.stylus;

  void _mouse(PointerEvent event) {
    if (!_ready || _isTouch(event)) return;
    final (x, y) = _place(event.position);
    final buttons = event.buttons;
    _input.pointer(
      x,
      y,
      (buttons & kPrimaryButton != 0 ? 1 : 0) |
          (buttons & kMiddleMouseButton != 0 ? 2 : 0) |
          (buttons & kSecondaryButton != 0 ? 4 : 0),
    );
  }

  void _onDown(PointerDownEvent event) {
    if (!_keyboard.hasFocus) widget.focusNode.requestFocus();
    if (!_ready) return;
    if (!_isTouch(event)) return _mouse(event);
    _fingers[event.pointer] = event.position;
    if (_fingers.length == 1) {
      _start = event.position;
      _touch = _Touch.waiting;
      _hold = Timer(_longPress, () {
        if (_touch != _Touch.waiting) return;
        _touch = _Touch.done;
        HapticFeedback.selectionClick().ignore();
        final (x, y) = _place(_start);
        _input.click(x, y, 4);
      });
    } else {
      _hold?.cancel();
      _endDrag(event.position);
      _touch = _Touch.scrolling;
      _scrolled = 0;
    }
  }

  void _onMove(PointerMoveEvent event) {
    if (!_ready) return;
    if (!_isTouch(event)) return _mouse(event);
    final before = _fingers[event.pointer];
    if (before == null) return;
    _fingers[event.pointer] = event.position;
    switch (_touch) {
      case _Touch.waiting:
        if ((event.position - _start).distance < kTouchSlop) return;
        _hold?.cancel();
        _touch = _Touch.dragging;
        final (x, y) = _place(_start);
        _input
          ..pointer(x, y, 0)
          ..pointer(x, y, 1);
        _drag(event.position);
      case _Touch.dragging:
        _drag(event.position);
      case _Touch.scrolling:
        // Each finger does its share. The page goes with them.
        _scroll(-(event.position - before).dy / _fingers.length);
      case _Touch.none || _Touch.done:
        break;
    }
  }

  void _drag(Offset at) {
    final (x, y) = _place(at);
    _input.pointer(x, y, 1);
  }

  void _endDrag(Offset at) {
    if (_touch != _Touch.dragging) return;
    final (x, y) = _place(at);
    _input.pointer(x, y, 0);
  }

  void _onUp(PointerEvent event, {bool cancelled = false}) {
    if (!_isTouch(event)) return _ready ? _mouse(event) : null;
    if (_fingers.remove(event.pointer) == null) return;
    _hold?.cancel();
    if (_ready) {
      _endDrag(event.position);
      if (_touch == _Touch.waiting && !cancelled) {
        final (x, y) = _place(_start);
        _input.click(x, y, 1);
      }
    }
    // Until all are up, what is left of the gesture does nothing.
    _touch = _fingers.isEmpty ? _Touch.none : _Touch.done;
  }

  void _onSignal(PointerSignalEvent event) {
    if (event is PointerScrollEvent && _ready) _scroll(event.scrollDelta.dy);
  }

  void _scroll(double by) {
    _scrolled += by;
    // One turn of a wheel is a few steps at the most.
    for (var i = 0; i < 5 && _scrolled.abs() >= _wheelStep; i++) {
      _input.wheel(up: _scrolled < 0);
      _scrolled -= _wheelStep * _scrolled.sign;
    }
    if (_scrolled.abs() >= _wheelStep) _scrolled = 0;
  }

  KeyEventResult _onKey(FocusNode _, KeyEvent event) {
    if (!widget.enabled) return KeyEventResult.ignored;
    final code = scanCodeOf(event);
    // From a phone's keyboard: it comes as text.
    if (code == null) return KeyEventResult.ignored;
    event is KeyUpEvent ? _input.release(code) : _input.press(code);
    return KeyEventResult.handled;
  }

  void _onTyped(String text) {
    // A keyboard that is still putting a character together.
    if (_typed.value.composing.isValid && !_typed.value.composing.isCollapsed) {
      return;
    }
    const side = 2;
    final rest = _rest.text;
    if (text.length < rest.length) {
      for (var i = text.length; i < rest.length; i++) {
        _input.tap(Scan.backspace);
      }
    } else if (text.length > rest.length) {
      final all = _input.type(text.substring(side, text.length - side));
      if (!all) {
        ScaffoldMessenger.of(context)
          ..clearSnackBars()
          ..showSnackBar(
            const SnackBar(
              content: Text('Only what is on a US keyboard can be typed.'),
            ),
          );
      }
    }
    _typed.value = _rest;
  }

  @override
  Widget build(BuildContext context) => Focus(
    focusNode: widget.focusNode,
    onKeyEvent: _onKey,
    onFocusChange: (has) {
      if (!has) _input.releaseAll();
    },
    child: Semantics(
      container: true,
      label: 'Screen of ${widget.title}',
      child: ColoredBox(
        color: Colors.black, // raw: as around any screen
        child: Stack(
          fit: StackFit.expand,
          children: [
            _hiddenField(),
            Listener(
              behavior: HitTestBehavior.opaque,
              onPointerDown: _onDown,
              onPointerMove: _onMove,
              onPointerHover: _mouse,
              onPointerUp: _onUp,
              onPointerCancel: (event) => _onUp(event, cancelled: true),
              onPointerSignal: _onSignal,
              child: ListenableBuilder(
                listenable: widget.picture,
                builder: (context, _) => _picture(),
              ),
            ),
          ],
        ),
      ),
    ),
  );

  Widget _picture() {
    final size = widget.picture.size;
    if (widget.picture.isEmpty) return const SizedBox.expand();
    return LayoutBuilder(
      builder: (context, box) {
        final scale = min(
          box.maxWidth / size.width,
          box.maxHeight / size.height,
        );
        return Center(
          child: RepaintBoundary(
            child: CustomPaint(
              key: _box,
              size: size * scale,
              painter: _Painter(widget.picture, scale),
            ),
          ),
        );
      },
    );
  }

  /// Only a text field brings up a phone's keyboard.
  Widget _hiddenField() => Align(
    alignment: Alignment.bottomLeft,
    child: SizedBox(
      width: 1,
      height: 1,
      child: Opacity(
        opacity: 0,
        child: ExcludeSemantics(
          child: TextField(
            key: const ValueKey('screen-typing'),
            controller: _typed,
            focusNode: _keyboard,
            canRequestFocus: widget.enabled,
            autocorrect: false,
            enableSuggestions: false,
            enableInteractiveSelection: false,
            showCursor: false,
            // No learning, and no words that are still being put together.
            keyboardType: TextInputType.visiblePassword,
            decoration: null,
            onChanged: _onTyped,
            // Not onSubmitted, which would close the keyboard.
            onEditingComplete: () => _input.tap(Scan.enter),
          ),
        ),
      ),
    ),
  );
}

class _Painter extends CustomPainter {
  _Painter(this.picture, this.scale) : super(repaint: picture);

  final ScreenPicture picture;
  final double scale;

  @override
  void paint(Canvas canvas, Size size) {
    canvas.scale(scale);
    picture.paint(canvas);
  }

  @override
  bool shouldRepaint(_Painter old) =>
      old.picture != picture || old.scale != scale;
}
