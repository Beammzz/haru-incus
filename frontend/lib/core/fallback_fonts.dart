import 'package:flutter/foundation.dart';
import 'package:flutter/painting.dart';

/// Has the web engine load the hub's Thai font (21 kB) now. The others, in
/// `web/fonts/`, load by themselves when a text needs them.
///
/// The engine stops loading fonts until the page is loaded again when ten have
/// failed and none has worked yet, and the hub has none for emoji, braille or
/// other scripts. So a screen with those would leave Thai and Japanese as boxes.
void loadFirstFallbackFont() {
  if (!kIsWeb) return;
  TextPainter(
      text: const TextSpan(text: 'ก'),
      textDirection: TextDirection.ltr,
    )
    ..layout()
    ..dispose();
}
