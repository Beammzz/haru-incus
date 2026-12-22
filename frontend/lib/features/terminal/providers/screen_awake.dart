import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:wakelock_plus/wakelock_plus.dart';

/// Keeps the device's screen on, or lets it go off again.
final keepScreenOnProvider = Provider<Future<void> Function(bool on)>(
  (_) =>
      (on) => WakelockPlus.toggle(enable: on),
);

/// Keeps the screen on while at least one terminal asks for it.
class ScreenAwake {
  ScreenAwake(this._keepOn);

  final Future<void> Function(bool on) _keepOn;
  final _asking = <Object>{};

  /// What the device was last told.
  bool _on = false;
  bool _busy = false;

  /// Whether [who] needs the screen on. The last to let go turns it off.
  void ask(Object who, {required bool on}) {
    on ? _asking.add(who) : _asking.remove(who);
    _tell();
  }

  /// A browser lets the screen go off again once its page was hidden.
  void shownAgain() {
    if (_busy) return;
    _on = false;
    _tell();
  }

  /// One at a time, so that the last word is the right one.
  Future<void> _tell() async {
    if (_busy) return;
    _busy = true;
    while (_on != _asking.isNotEmpty) {
      _on = !_on;
      try {
        await _keepOn(_on);
      } on Object {
        // Only a comfort: a browser may refuse, with a low battery for one.
      }
    }
    _busy = false;
  }
}

final screenAwakeProvider = Provider<ScreenAwake>((ref) {
  final awake = ScreenAwake(ref.watch(keepScreenOnProvider));
  final app = AppLifecycleListener(onShow: awake.shownAgain);
  ref.onDispose(app.dispose);
  return awake;
});
