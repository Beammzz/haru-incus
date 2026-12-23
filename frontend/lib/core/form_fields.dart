import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

InputDecoration fieldDecoration(String label, String? error) =>
    InputDecoration(labelText: label, errorText: error, errorMaxLines: 4);

/// Drops the line break that Enter adds to a field that must be multi-line. A
/// pasted text with one stays as it is, so that it is seen and refused.
class NoEnter extends TextInputFormatter {
  const NoEnter();

  @override
  TextEditingValue formatEditUpdate(
    TextEditingValue oldValue,
    TextEditingValue newValue,
  ) {
    final (before, after) = (oldValue.text, newValue.text);
    if (after.length != before.length + 1) return newValue;
    var at = 0;
    while (at < before.length && before[at] == after[at]) {
      at++;
    }
    final entered = after == before.replaceRange(at, at, '\n');
    return entered ? oldValue : newValue;
  }
}
