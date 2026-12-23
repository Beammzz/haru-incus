import 'dart:math';

import 'package:flutter/widgets.dart';

extension RewriteText on TextEditingController {
  /// Replaces the text. The cursor stays at the letters where it was.
  void rewrite(String after) {
    final before = text;
    final shorter = min(before.length, after.length);
    var start = 0;
    while (start < shorter && before[start] == after[start]) {
      start++;
    }
    var end = 0;
    while (end < shorter - start &&
        before[before.length - 1 - end] == after[after.length - 1 - end]) {
      end++;
    }
    int moved(int offset) => offset <= start
        ? offset
        : offset >= before.length - end
        ? offset + after.length - before.length
        // In what was replaced.
        : after.length - end;
    value = TextEditingValue(
      text: after,
      selection: selection.copyWith(
        baseOffset: moved(selection.baseOffset),
        extentOffset: moved(selection.extentOffset),
      ),
    );
  }
}
