import 'dart:js_interop';
import 'dart:ui' show VoidCallback;

import 'package:web/web.dart' as web;

import 'browser_paste.dart';

/// Listens in the capture phase so a paste taken by the terminal is cancelled
/// before Flutter's hidden input can insert it too.
VoidCallback listenToBrowserPaste(BrowserPasteHandler onPaste) {
  final listener = ((web.ClipboardEvent event) {
    final text = event.clipboardData?.getData('text/plain') ?? '';
    if (onPaste(text)) event.preventDefault();
  }).toJS;
  web.window.addEventListener('paste', listener, true.toJS);
  return () => web.window.removeEventListener('paste', listener, true.toJS);
}
