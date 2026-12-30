import 'dart:ui' as ui;

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

/// Initializes the app's binding. On the web, intercepts `Clipboard.hasStrings`
/// so widgets like `xterm_plus`'s `CustomTextEdit` (which constructs a plain
/// `ClipboardStatusNotifier` and calls `Clipboard.hasStrings()` on mount and
/// app resume) never trigger `navigator.clipboard.readText()`, which causes
/// Firefox and Safari to pop up a floating "Paste" prompt just from opening
/// Shell or Console. Mirrors Flutter's own `_WebClipboardStatusNotifier` in
/// `EditableText`, which assumes the clipboard is pasteable on the web.
void ensureAppBindingInitialized() {
  if (kIsWeb) {
    _WebWidgetsFlutterBinding.ensureInitialized();
  } else {
    WidgetsFlutterBinding.ensureInitialized();
  }
}

class _WebWidgetsFlutterBinding extends WidgetsFlutterBinding {
  static _WebWidgetsFlutterBinding? _instance;

  static void ensureInitialized() {
    _instance ??= _WebWidgetsFlutterBinding();
  }

  @override
  BinaryMessenger createBinaryMessenger() =>
      WebClipboardBinaryMessenger(super.createBinaryMessenger());
}

/// Wraps a [BinaryMessenger] to answer `Clipboard.hasStrings` with `true`
/// without calling the browser's `navigator.clipboard.readText()`.
@visibleForTesting
class WebClipboardBinaryMessenger extends BinaryMessenger {
  WebClipboardBinaryMessenger(this._inner);

  final BinaryMessenger _inner;

  static const _codec = JSONMethodCodec();
  static final _hasStringsReply = _codec.encodeSuccessEnvelope(const {
    'value': true,
  });

  @override
  Future<ByteData?>? send(String channel, ByteData? message) {
    if (channel == SystemChannels.platform.name && message != null) {
      try {
        if (_codec.decodeMethodCall(message).method == 'Clipboard.hasStrings') {
          return SynchronousFuture<ByteData?>(_hasStringsReply);
        }
      } on FormatException {
        // Not a JSON method call; forward as-is.
      }
    }
    return _inner.send(channel, message);
  }

  @override
  void setMessageHandler(String channel, MessageHandler? handler) =>
      _inner.setMessageHandler(channel, handler);

  @Deprecated(
    'Instead of calling this method, use ServicesBinding.instance.channelBuffers.push.',
  )
  @override
  Future<void> handlePlatformMessage(
    String channel,
    ByteData? data,
    ui.PlatformMessageResponseCallback? callback,
  ) =>
      // ignore: deprecated_member_use
      _inner.handlePlatformMessage(channel, data, callback);
}
