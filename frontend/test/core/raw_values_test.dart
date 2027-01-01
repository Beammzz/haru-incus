import 'dart:io';

import 'package:flutter_test/flutter_test.dart';

/// The files that may hold raw values.
const _home = {'lib/core/tokens.dart', 'lib/core/theme.dart'};

/// What a screen may not write itself, what to use instead, and how many of
/// them v1.2.2 still has. The number may only go down: lower it with each
/// screen that moves to the tokens, until it is 0.
final _rules = <(String, RegExp, String, int)>[
  (
    'raw colour',
    RegExp(r'\bColor(?:\.from\w+)?\(|\bColors\.(?!transparent\b)'),
    'Theme.of(context).colorScheme, StatusColors or Console',
    0,
  ),
  (
    'raw padding',
    RegExp(r'EdgeInsets\.\w+\([^()]*?(?<![\w.])[1-9][\d.]*'),
    'Space, or pageEdge(context)',
    0,
  ),
  (
    'raw gap',
    RegExp(
      r'SizedBox\(\s*(?:height|width):\s*[1-9][\d.]*,?\s*\)'
      r'|\b(?:run|column)?[sS]pacing:\s*[1-9]',
    ),
    'Space',
    0,
  ),
  ('raw corner', RegExp(r'\bcircular\(\s*[1-9]'), 'Corner', 0),
  (
    'raw text style',
    RegExp(r'''\bfontSize:\s*[1-9]|\bfontFamily:\s*['"]|\bFontWeight\.'''),
    'textTheme, codeStyle, monoFont or Weights',
    0,
  ),
  (
    'framework dropdown',
    RegExp(r'\bDropdown(?:Button|Menu)(?:FormField)?\b(?!Item)'),
    'Dropdown or Choice, whose list leaves the field in sight,',
    0,
  ),
];

/// A line that has a good reason says so: `// raw: the package wants pixels`.
final _excused = RegExp(r'//\s*raw:\s*\S');

void main() {
  final files =
      Directory('lib')
          .listSync(recursive: true)
          .whereType<File>()
          .map((file) => file.path.replaceAll(r'\', '/'))
          .where((path) => path.endsWith('.dart'))
          .where(
            (path) => !path.startsWith('lib/api/') && !_home.contains(path),
          )
          .toList()
        ..sort();

  for (final (name, pattern, instead, allowed) in _rules) {
    test('no new $name', () {
      final found = <String>[];
      for (final path in files) {
        final text = File(path).readAsStringSync();
        final lines = text.split('\n');
        for (final match in pattern.allMatches(text)) {
          final line = '\n'.allMatches(text.substring(0, match.start)).length;
          final code = lines[line].trim();
          if (code.startsWith('//') || _excused.hasMatch(lines[line])) continue;
          found.add('$path:${line + 1}: $code');
        }
      }
      expect(
        found.length,
        lessThanOrEqualTo(allowed),
        reason: 'Use $instead instead of a $name.\n${found.join('\n')}',
      );
      expect(
        found.length,
        greaterThanOrEqualTo(allowed),
        reason:
            'Fewer than before, well done: '
            'set the number for "$name" to ${found.length}.',
      );
    });
  }
}
