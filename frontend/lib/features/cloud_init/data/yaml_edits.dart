import 'package:collection/collection.dart';
import 'package:yaml/yaml.dart';

final sameValues = const DeepCollectionEquality().equals;

/// Without the warnings of the YAML package: it prints them with the text.
YamlNode loadQuietly(String text) {
  final before = yamlWarningCallback;
  yamlWarningCallback = (_, [_]) {};
  try {
    return loadYamlNode(text);
  } finally {
    yamlWarningCallback = before;
  }
}

/// Start and end of the keys and values in [node], in the order of [source]. For
/// a `|` block it is only the text: a comment can be behind the `|`.
List<(int, int)> textsIn(YamlNode node, String source) => [
  if (node is YamlMap)
    for (final MapEntry(:key, :value) in node.nodes.entries) ...[
      ...textsIn(key as YamlNode, source),
      ...textsIn(value, source),
    ]
  else if (node is YamlList)
    for (final item in node.nodes) ...textsIn(item, source)
  else if (node.value == null)
    // No text, and for a file of only comments the span is all of it.
    ...const []
  else if (!YamlTextEdit._isBlockText(node))
    (node.span.start.offset, node.span.end.offset)
  else if (!YamlTextEdit._isBlank(node))
    (source.indexOf('\n', node.span.start.offset), node.span.end.offset),
];

/// Changes a text step by step, from the values in it to others. No comment is
/// lost but the ones in the lines of a removed entry, behind its values.
class YamlTextEdit {
  YamlTextEdit(
    String text, {
    required this.useBlocks,
    required this.moveComments,
  }) : _break = text.contains('\r\n') ? '\r\n' : '\n',
       text = text {
    // Without it, the last line of a `|` block changes when a line follows.
    if (!text.endsWith('\n')) this.text += _break;
  }

  String text;
  final String _break;

  /// Texts with line breaks become `|` blocks where they can.
  final bool useBlocks;

  /// Indented comments that a removed value leaves behind go to the left. Where
  /// they are, they can get into a `|` block before them.
  final bool moveComments;

  void apply(Map<Object?, Object?> before, Map<Object?, Object?> after) {
    if (after.isEmpty) {
      final root = loadQuietly(text);
      _cut(root.span.start.offset, root);
    } else {
      _change(const [], before, after);
    }
  }

  void _change(List<Object?> path, Object? before, Object? after) {
    if (sameValues(before, after)) return;
    if (before is Map && after is Map && after.isNotEmpty) {
      for (final MapEntry(:key, :value) in after.entries) {
        before.containsKey(key)
            ? _change([...path, key], before[key], value)
            : _addKey(path, key, value);
      }
      for (final key in before.keys) {
        if (!after.containsKey(key)) remove(path, key);
      }
    } else if (before is List && after is List && after.isNotEmpty) {
      _changeList(path, before, after);
    } else {
      _replace(path, after);
    }
  }

  /// Items in both lists are left alone, unless they changed places.
  void _changeList(
    List<Object?> path,
    List<Object?> before,
    List<Object?> after,
  ) {
    if (before.isEmpty && _isAloneInLine(path)) return _replace(path, after);

    // Those at the end first: an equal one before them may be the changed one.
    while (before.isNotEmpty &&
        after.isNotEmpty &&
        sameValues(before.last, after.last)) {
      before = before.sublist(0, before.length - 1);
      after = after.sublist(0, after.length - 1);
    }
    bool has(List<Object?> list, int from, Object? item) =>
        list.skip(from).any((other) => sameValues(item, other));

    // The list in the text is after[..n] and then before[b..].
    var b = 0, n = 0;
    while (b < before.length || n < after.length) {
      final isGone = b < before.length && !has(after, n, before[b]);
      final isNew = n < after.length && !has(before, b, after[n]);
      if (isGone && isNew) {
        changeItem(path, n, before[b], after[n]);
        b++;
        n++;
      } else if (isGone) {
        remove(path, n);
        b++;
      } else if (b < before.length && sameValues(before[b], after[n])) {
        b++;
        n++;
      } else {
        insertItem(path, n, after[n]);
        n++;
      }
    }
  }

  /// Turns the item [index] of the list at [path] from [before] into [after].
  void changeItem(
    List<Object?> path,
    int index,
    Object? before,
    Object? after,
  ) {
    if (_fits(path, index, after)) {
      _change([...path, index], before, after);
    } else {
      insertItem(path, index + 1, after);
      remove(path, index);
    }
  }

  /// A `[]` behind its key, with room for lines below.
  bool _isAloneInLine(List<Object?> path) {
    final parent = _nodeAt(path.sublist(0, path.length - 1));
    return parent is YamlMap &&
        _isBlock(parent) &&
        !_nodeAt(path).span.text.contains('\n');
  }

  /// Whether the item [index] of the list at [path] can become [value] where it
  /// is. A list or map would start below the dash then, not behind it: that is
  /// only for a row with a comment, which has to stay.
  bool _fits(List<Object?> path, int index, Object? value) {
    final list = _nodeAt(path);
    final node = _child(list, index);
    if (!_isBlock(list)) return true;
    final isSimple = node is YamlScalar || !_isBlock(node);
    if (!_isFilled(value)) return isSimple;
    return (value is Map ? node is YamlMap : node is YamlList) ||
        isSimple &&
            text.substring(_start(list, index), _lineAfter(node)).contains('#');
  }

  /// Puts [value] in the place of the whole value at [path].
  void _replace(List<Object?> path, Object? value) {
    final key = path.last;
    final parentPath = path.sublist(0, path.length - 1);
    var parent = _nodeAt(parentPath);
    var node = _child(parent, key);
    final isBlock = _isBlock(parent);
    final lines = isBlock ? _lines(value) : [_inline(value)];
    final isBelow = isBlock && _isFilled(value);

    int? indent;
    if (isBlock && (isBelow || node is! YamlScalar || _isBlockText(node))) {
      indent = _indentOf(node);
      _clear(node);
      parent = _nodeAt(parentPath);
      node = _child(parent, key);
    }

    // In brackets there is no dash to find, and no lines below.
    final start = isBlock ? _start(parent, key) : 0;
    final column = start - _lineStart(start);
    if (isBelow) {
      _insertLines(_nextLine(start), column + 2, lines);
      return;
    }
    var from = node.span.start.offset;
    var to = from + node.span.text.trimRight().length;
    var space = '';
    if (from == to) {
      from = to = _placeOf(parent, key);
      space = ' ';
    }
    if (node is! YamlScalar) {
      // Above it: below, they would change places with a comment behind it.
      final comments = _commentsIn(from, to, node);
      final line = _lineStart(from);
      text = text.replaceRange(line, line, comments);
      from += comments.length;
      to += comments.length;
    }
    // The rest of a block goes below, with a comment staying in the first line.
    final rest = _restOfLine.matchAsPrefix(text, to);
    if (lines.length > 1 && rest != null) {
      var end = rest.end;
      if (lines.last.isEmpty) {
        // Blank lines behind it would count as its own.
        end = RegExp(r'(?:\r?\n[ \t]*)*(?=\r?\n)')
            .matchAsPrefix(text, end)!
            .end;
      }
      if (moveComments) {
        final next = _nextLine(end);
        final last = _commentsEnd(next, column + 1);
        final comments = _movedLeft(text.substring(next, last));
        text = text.replaceRange(next, last, comments);
      }
      final below = _indented(lines.skip(1), indent ?? column + 2);
      final first = '$space${lines.first}${rest[0]}';
      text = text.replaceRange(from, end, [first, ...below].join(_break));
    } else {
      text = text.replaceRange(from, to, '$space${_inline(value)}');
    }
  }

  /// Takes [node] away from behind its key or dash; comments stay.
  void _clear(YamlNode node) {
    final start = node.span.start.offset;
    final source = node.span.text.trimRight();
    if (source.isEmpty) return;
    if (node is! YamlScalar && _isBlock(node)) return _cut(start, node);

    var end = start + source.length;
    var kept = '', above = '';
    if (_isBlockText(node)) {
      kept = _blockHead.firstMatch(source)![2]!.trimRight() + _break;
      // Blank lines stay, also those that `|+` counts as its own.
      end = _lineAfter(node, withBlank: false);
    } else if (_startsLine(start) &&
        RegExp(r'[ \t]*\r?\n').matchAsPrefix(text, end) != null) {
      return _cut(start, node);
    } else {
      above = _commentsIn(start, end, node);
    }
    final from = _lineStart(start);
    final before = text.substring(from, start).trimRight();
    text = text.replaceRange(from, end, '$above$before$kept');
  }

  /// Where a value goes that isn't there yet: behind the colon or the dash.
  int _placeOf(YamlNode parent, Object? key) {
    if (parent is! YamlMap) return _start(parent, key) + 1;
    final end = _keyNode(parent, key).span.end.offset;
    return RegExp(r'[ \t]*:').matchAsPrefix(text, end)!.end;
  }

  /// Goes last, not under the comment of another key.
  void _addKey(List<Object?> path, Object? key, Object? value) {
    final map = _nodeAt(path);
    if (map is! YamlMap) {
      _insertLines(text.length, 0, _lines({key: value}));
    } else if (_isBlock(map)) {
      final column = map.span.start.column;
      final at = _commentsEnd(_lineAfter(map), column);
      _insertLines(at, column, _lines({key: value}));
    } else {
      final entry = _inline({key: value});
      _insertEntry(map, map.length, entry.substring(1, entry.length - 1));
    }
  }

  /// Right behind the item before, or above the comments of the first one.
  void insertItem(List<Object?> path, int index, Object? item) {
    final list = _nodeAt(path) as YamlList;
    if (!_isBlock(list)) return _insertEntry(list, index, _inline(item));
    final dash = _start(list, 0);
    var at = _lineStart(dash);
    final column = dash - at;
    final lines = _lines([item]);
    if (index > 0) {
      _insertLines(_lineAfter(list.nodes[index - 1]), column, lines);
    } else if (_startsLine(dash)) {
      final comment = RegExp(r'[ \t]*(?:#[^\n]*)?\r?\n');
      while (comment.matchAsPrefix(text, _lineStart(at - 1)) != null) {
        at = _lineStart(at - 1);
      }
      _insertLines(at, column, lines);
    } else {
      // Behind the dash of a list around it.
      final all = _indented([...lines, ''], column).join(_break).trimLeft();
      text = text.replaceRange(dash, dash, '$all${' ' * column}');
    }
  }

  /// Adds [entry] to [parent], a list or map in brackets; to a map only as the
  /// last one.
  void _insertEntry(YamlNode parent, int index, String entry) {
    final entries = _entries(parent);
    final close = parent.span.end.offset - 1;
    if (entries.isEmpty) {
      text = text.replaceRange(close, close, entry);
      return;
    }
    if (index < entries.length) {
      final (start, _) = entries[index];
      // Behind the bracket, or the comma of the entry before.
      final after = index == 0
          ? text.indexOf('[', parent.span.start.offset) + 1
          : RegExp(r'(?:\s|#[^\n]*\n)*,')
                .matchAsPrefix(text, entries[index - 1].$2)!
                .end;
      if (_restOfLine.matchAsPrefix(text, after) == null) {
        text = text.replaceRange(start, start, '$entry, ');
      } else {
        final at = _nextLine(after);
        final indent = text.substring(_lineStart(start), start);
        text = text.replaceRange(at, at, '$indent$entry,$_break');
      }
      return;
    }

    final (start, end) = entries.last;
    final comma = RegExp(r'[ \t]*,').matchAsPrefix(text, end);
    final last = comma == null ? '' : ',';
    final after = comma?.end ?? end;
    final String added;
    final int at;
    if (_startsLine(start) && _restOfLine.matchAsPrefix(text, after) != null) {
      final indent = text.substring(_lineStart(start), start);
      at = _nextLine(after);
      added = '$indent$entry$last$_break';
    } else if (text.substring(after, close).contains('\n')) {
      at = close;
      added = entry;
    } else {
      at = after;
      added = ' $entry$last';
    }
    text = text
        .replaceRange(at, at, added)
        .replaceRange(end, end, comma == null ? ',' : '');
  }

  void _insertLines(int at, int column, List<String> lines) {
    final all = _indented(lines, column).map((line) => '$line$_break').join();
    text = text.replaceRange(at, at, all);
  }

  static Iterable<String> _indented(Iterable<String> lines, int column) =>
      lines.map((line) => line.isEmpty ? line : '${' ' * column}$line');

  void remove(List<Object?> path, Object? key) {
    final parent = _nodeAt(path);
    final index = parent is YamlMap
        ? parent.nodes.keys.toList().indexOf(_keyNode(parent, key))
        : key! as int;
    if (!_isBlock(parent)) return _removeEntry(parent, index);
    final start = _start(parent, key);
    final node = _child(parent, key);
    if (_startsLine(start)) return _cut(start, node);

    // The first entry, behind the dash of a list around it: the next one takes
    // its place, or stays where it is if there are comments between them.
    final next = parent is YamlMap
        ? (parent.nodes.keys.elementAt(1) as YamlNode).span.start.offset
        : _start(parent, 1);
    final after = _lineAfter(node);
    final comments = _commentsIn(start, after, node);
    if ((comments + text.substring(after, next)).trim().isEmpty) {
      text = text.replaceRange(start, next, '');
    } else {
      final from = _lineStart(start);
      final dash = text.substring(from, start).trimRight().length;
      text = text.replaceRange(from + dash, after, '$_break$comments');
    }
  }

  /// Removes an entry of a list or map in brackets, with the comment behind it.
  void _removeEntry(YamlNode parent, int index) {
    final entries = _entries(parent);
    final (start, end) = entries[index];
    final before = index == 0
        ? parent.span.start.offset + 1
        : entries[index - 1].$2;
    final gap = text.substring(before, start);
    final after = RegExp(r'[ \t]*,[ \t]*').matchAsPrefix(text, end)?.end ?? end;
    final lineEnd = _restOfLine.matchAsPrefix(text, after);
    final comments = _commentsIn(start, end, parent);

    var (from, to) = (start, after);
    if (lineEnd != null && _startsLine(start)) {
      (from, to) = (_lineStart(start), _nextLine(after));
    } else if (lineEnd != null && index == 0 && gap.trim().isEmpty) {
      to = lineEnd.end;
    } else if (text.startsWith(RegExp(r'[ \t]*#'), after)) {
      throw StateError('The comment may be for the entries before too.');
    } else if (index == entries.length - 1 && gap.trim() == ',') {
      (from, to) = (before, end);
    }
    final next = _nextLine(after);
    text = text.replaceRange(next, next, comments).replaceRange(from, to, '');
  }

  /// Removes the lines from [start] to the end of [node], but not the lines in
  /// between that are only a comment.
  void _cut(int start, YamlNode node) {
    final from = _lineStart(start);
    var to = _lineAfter(node);
    var comments = _commentsIn(from, to, node);
    if (moveComments) {
      final end = _commentsEnd(to, start - from + 1);
      comments += _movedLeft(text.substring(to, end));
      to = end;
    }
    text = text.replaceRange(from, to, comments);
  }

  static String _movedLeft(String comments) =>
      comments.replaceAll(RegExp('^[ \\t]+(?=#)', multiLine: true), '');

  /// The lines from [from] to [to] that are only a comment, moved to the left if
  /// they have to be. [node] has all texts there: a `#` in them is no comment.
  String _commentsIn(int from, int to, YamlNode node) {
    final texts = textsIn(node, text);
    final comments = StringBuffer();
    for (var at = from; at < to; at = _nextLine(at)) {
      final comment = RegExp(r'[ \t]*#[^\n]*\n').matchAsPrefix(text, at);
      if (comment != null &&
          _startsLine(at) &&
          !texts.any((text) => text.$1 < at && at < text.$2)) {
        comments.write(comment[0]);
      }
    }
    return moveComments ? _movedLeft('$comments') : '$comments';
  }

  /// The end of the comment lines at [at] that are indented by [column] or more.
  int _commentsEnd(int at, int column) =>
      RegExp('(?:(?:[ \\t]*\\r?\\n)*[ ]{$column,}#[^\\n]*\\n)*')
          .matchAsPrefix(text, at)!
          .end;

  YamlNode _nodeAt(List<Object?> path) => path.fold(loadQuietly(text), _child);

  static YamlNode _child(YamlNode parent, Object? key) => parent is YamlMap
      ? parent.nodes[_keyNode(parent, key)]!
      : (parent as YamlList).nodes[key! as int];

  static YamlNode _keyNode(YamlMap map, Object? key) =>
      map.nodes.keys.cast<YamlNode>().firstWhere((node) => node.value == key);

  /// Where the entry [key] of [parent] starts: its key, or its dash. A list has
  /// to be one without brackets.
  int _start(YamlNode parent, Object? key) {
    if (parent is YamlMap) return _keyNode(parent, key).span.start.offset;
    // Never by looking for a `-`: comments can have one too.
    final items = (parent as YamlList).nodes;
    var dash = parent.span.start.offset;
    // The span starts at an anchor or a tag, if there is one.
    if (text[dash] != '-') {
      dash = RegExp(r'[^\n]*\n(?:[ \t]*(?:[#&!][^\n]*)?\r?\n)* *(?=-)')
          .matchAsPrefix(text, dash)!
          .end;
    }
    final column = dash - _lineStart(dash);
    for (final item in items.take(key! as int)) {
      dash = item.span.length == 0 ? _nextLine(dash) : _lineAfter(item);
      while (!text.startsWith(RegExp(' {$column}-\\s'), dash)) {
        dash = _nextLine(dash);
        if (dash == 0) throw StateError('No dash for this item.');
      }
      dash += column;
    }
    return dash;
  }

  /// Start and end of each entry of a list or map in brackets.
  List<(int, int)> _entries(YamlNode parent) => [
    if (parent is YamlMap)
      for (final MapEntry(:key, :value) in parent.nodes.entries)
        _trimmed((key as YamlNode).span.start.offset, value.span.end.offset)
    else
      for (final node in (parent as YamlList).nodes)
        _trimmed(node.span.start.offset, node.span.end.offset),
  ];

  (int, int) _trimmed(int start, int end) =>
      (start, start + text.substring(start, end).trimRight().length);

  /// A list or map that isn't in `[ ]` or `{ }`.
  static bool _isBlock(YamlNode node) =>
      (node is YamlMap ? node.style : (node as YamlList).style) ==
      CollectionStyle.BLOCK;

  static bool _isBlockText(YamlNode node) =>
      node is YamlScalar &&
      (node.style == ScalarStyle.LITERAL || node.style == ScalarStyle.FOLDED);

  static final _blockHead = RegExp(r'[|>]([-+0-9]*)([^\r\n]*)');

  /// The indent of the text in a `|` block, or null if there is none.
  static int? _indentOf(YamlNode node) {
    final source = node.span.text;
    if (!_isBlockText(node) ||
        _blockHead.firstMatch(source)![1]!.contains(RegExp('[0-9]'))) {
      return null;
    }
    return RegExp(r'\n( *)[^ \r\n]').firstMatch(source)?[1]!.length;
  }

  /// Only blanks are before [offset] in its line, not the dash of a list.
  bool _startsLine(int offset) =>
      text.substring(_lineStart(offset), offset).trim().isEmpty;

  /// Matches where nothing but a comment follows in the line.
  static final _restOfLine = RegExp(r'[ \t]*(?:#[^\r\n]*)?(?=\r?\n)');

  int _lineStart(int offset) =>
      offset == 0 ? 0 : text.lastIndexOf('\n', offset - 1) + 1;

  int _nextLine(int offset) => text.indexOf('\n', offset) + 1;

  /// The start of the line after [node].
  int _lineAfter(YamlNode node, {bool withBlank = true}) {
    // A block's own end is further down than its last value.
    if (node is YamlMap && _isBlock(node)) {
      return _lineAfter(node.nodes.values.last);
    }
    if (node is YamlList && _isBlock(node)) return _lineAfter(node.nodes.last);
    final next = _nextLine(
      _isBlank(node) ? node.span.start.offset : node.span.end.offset,
    );
    // Blank lines after `|+` are in the value, but not in its span.
    final keepsBlank =
        _isBlockText(node) &&
        _blockHead.firstMatch(node.span.text)![1]!.contains('+');
    return keepsBlank && withBlank
        ? RegExp(r'(?:[ \t]*\r?\n)*').matchAsPrefix(text, next)!.end
        : next;
  }

  /// A `|` block with no text yet. Its span goes on to the next key.
  static bool _isBlank(YamlNode node) =>
      _isBlockText(node) && !'${node.value}'.contains(RegExp(r'[^\n]'));

  static bool _isFilled(Object? value) =>
      value is Map && value.isNotEmpty || value is List && value.isNotEmpty;

  /// [value] as the lines of a block, without the indent of its place.
  List<String> _lines(Object? value) {
    // Behind a dash or key: what isn't a list or map starts in the same line.
    List<String> behind(String start, Object? value, {bool isBelow = false}) {
      final lines = _lines(value);
      return [
        isBelow ? start : '$start ${lines.first}',
        ..._indented(isBelow ? lines : lines.skip(1), 2),
      ];
    }

    if (value is List && value.isNotEmpty) {
      return [for (final item in value) ...behind('-', item)];
    }
    if (value is Map && value.isNotEmpty) {
      return [
        for (final MapEntry(:key, :value) in value.entries)
          ...behind('${_inline(key)}:', value, isBelow: _isFilled(value)),
      ];
    }
    if (value is! String ||
        !useBlocks ||
        !value.contains('\n') ||
        value.contains(_notInBlock)) {
      return [_inline(value)];
    }
    final lines = value.split('\n');
    final ending = lines.last.isNotEmpty
        ? '-'
        : value.endsWith('\n\n')
        ? '+'
        : '';
    return ['|$ending', ...lines.take(lines.length - (ending == '-' ? 0 : 1))];
  }

  /// [value] in one line, as in `[ ]`.
  static String _inline(Object? value) => switch (value) {
    String() => _encode(value),
    List() => '[${value.map(_inline).join(', ')}]',
    Map() =>
      '{${[for (final e in value.entries) '${_inline(e.key)}: ${_inline(e.value)}'].join(', ')}}',
    _ => '$value',
  };
}

/// Anything like a number, a date or `1:30`, in YAML 1.1 or 1.2.
final numberLike = RegExp(
  r'^([-+]?\.?[0-9][0-9a-fox_.:+\-tz\s]*|[-+]?\.(inf|nan))$',
  caseSensitive: false,
);

final _word = RegExp(
  r'^(y|yes|n|no|true|false|on|off|~|null|=|<<|)$',
  caseSensitive: false,
);

/// Has a meaning in YAML, or can't be written bare. `:` and `?` only sometimes,
/// but PyYAML takes no `?` inside `[ ]`, and before 5.1 no `:` either.
final _special = RegExp(
  r'''^[\s\-?#&*!|>'"%@`.]|[:?,\[\]{}]|\s#|\s$|[\x00-\x1f\x7f-\xa0\u2028\u2029\ufeff\ufffe\uffff]''',
);

/// What a `|` block can't hold: its indent comes from the first line with text,
/// and it has no way to write special characters.
final _notInBlock = RegExp(
  r'^\n*( |$)|[\x00-\x08\x0b-\x1f\x7f-\x9f\u2028\u2029\ufeff\ufffe\uffff]',
);

/// [value] as YAML 1.1 and 1.2 both read it: bare, or in double quotes.
String _encode(String value) {
  final isBare = [numberLike, _word, _special].every((r) => !r.hasMatch(value));
  if (isBare) return value;
  final escaped = value.replaceAllMapped(
    RegExp(r'[\\"\x00-\x1f\x7f-\xa0\u2028\u2029\ufeff\ufffe\uffff]'),
    (match) => switch (match[0]!) {
      '\n' => r'\n',
      '\r' => r'\r',
      '\t' => r'\t',
      final char && (r'\' || '"') => '\\$char',
      final char => switch (char.codeUnitAt(0).toRadixString(16)) {
        final code when code.length > 2 => '\\u${code.padLeft(4, '0')}',
        final code => '\\x${code.padLeft(2, '0')}',
      },
    },
  );
  return '"$escaped"';
}
