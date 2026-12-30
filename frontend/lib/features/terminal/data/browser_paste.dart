import 'dart:ui' show VoidCallback;

import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'browser_paste_io.dart'
    if (dart.library.js_interop) 'browser_paste_web.dart'
    as platform;

/// Called with the text of a browser `paste` event. Returns whether the event
/// was taken, so the browser should not also paste into Flutter's hidden input.
typedef BrowserPasteHandler = bool Function(String text);

/// Subscribes to the browser's `paste` event and returns a function that
/// removes the listener. Null off the web, where `Clipboard.getData` is used.
final browserPasteProvider =
    Provider<VoidCallback Function(BrowserPasteHandler onPaste)?>(
      (_) => platform.listenToBrowserPaste,
    );
