import 'dart:math';

import 'package:collection/collection.dart';
import 'package:yaml/yaml.dart';

const emptyCloudConfig = '#cloud-config\n';

/// Why a text can't be shown as fields. [message] never has any of the text.
class CloudProblem {
  const CloudProblem(this.message, [this.line]);

  CloudProblem.at(int line, String what) : this('Line $line: $what', line);

  final String message;
  final int? line;
}

/// [CloudConfig.write] changed nothing. [message] never has any of the text.
class CloudEditRefused implements Exception {
  const CloudEditRefused(this.message);

  final String message;

  @override
  String toString() => message;
}

/// A cloud-init text and the values in it. A change is made inside the text, so
/// everything else in it stays as it was typed. That goes for a bare `0644` too:
/// written back unchanged it stays bare, a number for cloud-init.
class CloudConfig {
  const CloudConfig._(this.text, this._values, this._hasAlias) : problem = null;

  const CloudConfig._broken(this.text, this.problem)
    : _values = const {},
      _hasAlias = false;

  /// Never throws: what can't be read is a [problem].
  factory CloudConfig.parse(String text) {
    if (_script.hasMatch(text)) {
      const problem = CloudProblem('This is a script. Edit it as YAML.');
      return CloudConfig._broken(text, problem);
    }
    if (!_header.hasMatch(text)) {
      final problem = CloudProblem.at(1, 'it must be #cloud-config.');
      return CloudConfig._broken(text, problem);
    }
    try {
      if (_isTooDeep(text)) throw StackOverflowError();
      final root = _load(text);
      if (!_isMapping(root)) {
        final line = root.span.start.line + 1;
        final problem = CloudProblem.at(line, 'expected "key: value".');
        return CloudConfig._broken(text, problem);
      }
      final reader = _Reader();
      final values = reader.read(root) as Map<Object?, Object?>? ?? const {};
      return CloudConfig._(text, values, reader.hasAlias);
    } on YamlException catch (e) {
      return CloudConfig._broken(text, _problemOf(text, e));
    } on CloudProblem catch (problem) {
      return CloudConfig._broken(text, problem);
    } on StackOverflowError {
      const problem = CloudProblem('This is nested too deeply.');
      return CloudConfig._broken(text, problem);
    } catch (_) {
      const problem = CloudProblem('This is not valid YAML.');
      return CloudConfig._broken(text, problem);
    }
  }

  final String text;

  /// While it is set there are no values, and [write] refuses.
  final CloudProblem? problem;

  final Map<Object?, Object?> _values;
  final bool _hasAlias;

  /// The keys at the top level, in the order of the text.
  List<String> get keys => [for (final key in _values.keys) '$key'];

  /// The names in `packages` that the system's package manager gets.
  List<String> get packageNames {
    final names = <String>[];
    void add(Object? item) {
      if (item is List && item.isNotEmpty) item = item.first;
      if (item is String) names.add(item.split('=').first.trim());
    }

    final packages = read(['packages']);
    for (final item in packages is List ? packages : const <Object?>[]) {
      final apt = item is Map ? item['apt'] : null;
      apt is List ? apt.forEach(add) : add(item);
    }
    return names..removeWhere((name) => name.isEmpty);
  }

  /// The value at [path], or null: a string, bool, number, list or map, as
  /// cloud-init (YAML 1.1) reads it, so a bare `yes` is true. A bare number that
  /// YAML versions read differently (`0644`, `1:30`) is given as it is written.
  Object? read(List<String> path) {
    Object? value = _values;
    for (final key in path) {
      value = value is Map ? value[key] : null;
    }
    return value;
  }

  /// This text with [value] at [path]: a string, a bool, or a list of strings,
  /// of maps (files) and of items that [read] gave, which aren't touched if
  /// they are passed back unchanged. Null, '' and an empty list remove the key,
  /// and the map around it if that becomes empty.
  ///
  /// A changed text ends with a line break. Throws [CloudEditRefused].
  CloudConfig write(List<String> path, Object? value) {
    if (problem case final problem?) throw CloudEditRefused(problem.message);
    final empty = value == '' || value is List && value.isEmpty;
    final values = _changed(_values, path, empty ? null : value);
    if (_same(values, _values)) return this;
    if (_hasAlias) {
      throw const CloudEditRefused('The YAML has an alias (*). Edit it there.');
    }
    // A comment can get into a `|` block before it: then once more with the
    // comment further left, or with quotes in the place of the block.
    for (final (useBlocks, moveComments) in [
      (true, false),
      (true, true),
      (false, false),
      (false, true),
    ]) {
      try {
        final edit = _TextEdit(
          text,
          useBlocks: useBlocks,
          moveComments: moveComments,
        )..apply(_values, values);
        final result = CloudConfig.parse(edit.text);
        if (result.problem == null &&
            _same(result._values, values) &&
            _firstLine(result.text) == _firstLine(text)) {
          return result;
        }
      } catch (_) {
        // Some errors have the text in them.
      }
    }
    throw const CloudEditRefused("This can't be changed here. Edit the YAML.");
  }
}

final _script = RegExp(r'^(#!|##\s*template:\s*jinja)', caseSensitive: false);
final _header = RegExp(r'^#cloud-config(\s|$)');

final _same = const DeepCollectionEquality().equals;

String _firstLine(String text) => text.split('\n').first.trimRight();

/// The YAML packages print warnings with the text in them.
T _quiet<T>(T Function() run) {
  final before = yamlWarningCallback;
  yamlWarningCallback = (_, [_]) {};
  try {
    return run();
  } finally {
    yamlWarningCallback = before;
  }
}

/// The parser's time grows with the square of the open brackets: 60,000 take
/// half a minute. Those in strings count too, as no real text has so many.
bool _isTooDeep(String text) {
  var open = 0;
  for (final char in text.codeUnits) {
    if (char == 0x5B || char == 0x7B) open++;
    if ((char == 0x5D || char == 0x7D) && open > 0) open--;
    if (open > 1000) return true;
  }
  return false;
}

YamlNode _load(String text) => _quiet(() => loadYamlNode(text));

/// A text with no keys yet counts too.
bool _isMapping(YamlNode root) => root is YamlMap || root.value == null;

CloudProblem _problemOf(String text, YamlException e) {
  final line = (e.span?.start.line ?? 0) + 1;
  if (e.message == 'Duplicate mapping key.') {
    return CloudProblem.at(line, 'this key is there twice.');
  }
  final lines = text.split('\n');
  bool isGood(int count) {
    try {
      return _isMapping(_load(lines.take(count).join('\n')));
    } catch (_) {
      return false;
    }
  }

  // The parser often notices only later: an open quote at the end of the text.
  // The wrong line is the first after which the text isn't good any more. It
  // is mostly near, so this looks back in growing steps and then in between.
  var wrong = min(line, lines.length);
  var step = 1;
  while (wrong > step && !isGood(wrong - step)) {
    wrong -= step;
    step *= 2;
  }
  var good = max(0, wrong - step);
  while (wrong - good > 1) {
    final middle = (good + wrong) ~/ 2;
    isGood(middle) ? good = middle : wrong = middle;
  }
  return CloudProblem.at(wrong, 'this is not valid YAML.');
}

/// [values] with [value] at [path]; null takes the key away.
Map<Object?, Object?> _changed(
  Map<Object?, Object?> values,
  List<String> path,
  Object? value,
) {
  final key = path.first;
  if (path.length > 1) {
    final inner = values[key] ?? const <Object?, Object?>{};
    if (inner is! Map<Object?, Object?>) {
      throw const CloudEditRefused('This is set in another way in the YAML.');
    }
    final changed = _changed(inner, path.sublist(1), value);
    if (_same(changed, inner)) return values;
    value = changed.isEmpty ? null : changed;
  }
  return value == null ? ({...values}..remove(key)) : {...values, key: value};
}

/// Turns nodes into plain values.
class _Reader {
  final _seen = Set<YamlNode>.identity();
  var _count = 0;

  /// The same node came twice.
  var hasAlias = false;

  Object? read(YamlNode node) {
    // A few lines with aliases of aliases can stand for billions of values.
    if (++_count > 200000) {
      throw const CloudProblem('This has too many values to show.');
    }
    if (!_seen.add(node)) hasAlias = true;
    return switch (node) {
      YamlMap() => Map<Object?, Object?>.unmodifiable({
        for (final MapEntry(:key, :value) in node.nodes.entries)
          _key(key as YamlNode): read(value),
      }),
      YamlList() => List<Object?>.unmodifiable(node.nodes.map(read)),
      _ => _scalar(node as YamlScalar),
    };
  }

  Object? _key(YamlNode node) {
    if (!_seen.add(node)) hasAlias = true;
    return node is YamlScalar ? node.value : node.span.text;
  }

  static Object? _scalar(YamlScalar node) {
    final value = node.value as Object?;
    final source = node.span.text.trim();
    final hasTag = source.contains('!');
    if (node.style != ScalarStyle.PLAIN || hasTag) return value;
    if (value is String) {
      if (_yes.hasMatch(value)) return true;
      if (_no.hasMatch(value)) return false;
    }
    final isOdd =
        value is num && '$value' != source && _number.hasMatch(source);
    return isOdd ? source : value;
  }

  static final _yes = RegExp(r'^(yes|Yes|YES|on|On|ON)$');
  static final _no = RegExp(r'^(no|No|NO|off|Off|OFF)$');
}

/// Changes a text step by step, from the values in it to others. No comment is
/// lost but the ones in the lines of a removed entry, behind its values.
class _TextEdit {
  _TextEdit(String text, {required this.useBlocks, required this.moveComments})
    : _break = text.contains('\r\n') ? '\r\n' : '\n',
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
      final root = _load(text);
      _cut(root.span.start.offset, root);
    } else {
      _change(const [], before, after);
    }
  }

  void _change(List<Object?> path, Object? before, Object? after) {
    if (_same(before, after)) return;
    if (before is Map && after is Map && after.isNotEmpty) {
      for (final MapEntry(:key, :value) in after.entries) {
        before.containsKey(key)
            ? _change([...path, key], before[key], value)
            : _addKey(path, key, value);
      }
      for (final key in before.keys) {
        if (!after.containsKey(key)) _remove(path, key);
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

    bool has(List<Object?> list, int from, Object? item) =>
        list.skip(from).any((other) => _same(item, other));

    // The list in the text is after[..n] and then before[b..].
    var b = 0, n = 0;
    while (b < before.length || n < after.length) {
      final isGone = b < before.length && !has(after, n, before[b]);
      final isNew = n < after.length && !has(before, b, after[n]);
      if (isGone && isNew && _fits([...path, n], after[n])) {
        _change([...path, n], before[b], after[n]);
        b++;
        n++;
      } else if (isGone && !isNew) {
        _remove(path, n);
        b++;
      } else if (!isGone && b < before.length && _same(before[b], after[n])) {
        b++;
        n++;
      } else {
        _insertItem(path, n, after[n]);
        n++;
      }
    }
  }

  /// A `[]` behind its key, with room for lines below.
  bool _isAloneInLine(List<Object?> path) {
    final parent = _nodeAt(path.sublist(0, path.length - 1));
    return parent is YamlMap &&
        _isBlock(parent) &&
        !_nodeAt(path).span.text.contains('\n');
  }

  /// Whether the item at [path] can become [value] where it is.
  bool _fits(List<Object?> path, Object? value) {
    final node = _nodeAt(path);
    return switch (value) {
      Map() when value.isNotEmpty => node is YamlMap,
      List() when value.isNotEmpty => node is YamlList,
      _ => node is YamlScalar || !_isBlock(node),
    };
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

    final start = _start(parent, key);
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
      final next = _nextLine(to);
      text = text.replaceRange(next, next, _commentsIn(from, to, node));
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
        final last = _commentsEnd(next, 1);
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
    var kept = '';
    if (_isBlockText(node)) {
      kept = _blockHead.firstMatch(source)![2]!.trimRight() + _break;
      // Blank lines stay, also those that `|+` counts as its own.
      end = _lineAfter(node, withBlank: false);
    } else if (_startsLine(start) &&
        RegExp(r'[ \t]*\r?\n').matchAsPrefix(text, end) != null) {
      return _cut(start, node);
    } else {
      final comments = _commentsIn(start, end, node);
      final next = _nextLine(end);
      text = text.replaceRange(next, next, comments);
    }
    final from = _lineStart(start);
    final before = text.substring(from, start).trimRight();
    text = text.replaceRange(from + before.length, end, kept);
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

  void _insertItem(List<Object?> path, int index, Object? item) {
    final list = _nodeAt(path) as YamlList;
    if (!_isBlock(list)) return _insertEntry(list, index, _inline(item));
    final isLast = index == list.length;
    final dash = _start(list, isLast ? index - 1 : index);
    final column = dash - _lineStart(dash);
    final lines = _lines([item]);
    if (isLast) {
      _insertLines(_lineAfter(list), column, lines);
    } else if (_startsLine(dash)) {
      _insertLines(_lineStart(dash), column, lines);
    } else {
      // Behind the dash of a list around it.
      final all = _indented([...lines, ''], column).join(_break).trimLeft();
      text = text.replaceRange(dash, dash, '$all${' ' * column}');
    }
  }

  /// Adds [entry] to [parent], a list or map in brackets.
  void _insertEntry(YamlNode parent, int index, String entry) {
    final entries = _entries(parent);
    final close = parent.span.end.offset - 1;
    if (entries.isEmpty) {
      text = text.replaceRange(close, close, entry);
      return;
    }
    if (index < entries.length) {
      final (start, _) = entries[index];
      final space = _startsLine(start)
          ? '$_break${text.substring(_lineStart(start), start)}'
          : ' ';
      text = text.replaceRange(start, start, '$entry,$space');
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

  void _remove(List<Object?> path, Object? key) {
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
      final end = _commentsEnd(to, max(1, start - from));
      comments = _movedLeft(comments + text.substring(to, end));
      to = end;
    }
    text = text.replaceRange(from, to, comments);
  }

  static String _movedLeft(String comments) =>
      comments.replaceAll(RegExp('^[ \\t]+(?=#)', multiLine: true), '');

  /// The lines from [from] to [to] that are only a comment. [node] has all
  /// texts there: a `#` in them is no comment.
  String _commentsIn(int from, int to, YamlNode node) {
    final texts = <(int, int)>[];
    void visit(YamlNode node) {
      if (node is YamlMap) node.nodes.values.forEach(visit);
      if (node is YamlList) node.nodes.forEach(visit);
      if (node is YamlScalar) {
        final start = node.span.start.offset;
        texts.add((start, _isBlank(node) ? start : node.span.end.offset));
      }
    }

    visit(node);
    final comments = StringBuffer();
    for (var at = from; at < to; at = _nextLine(at)) {
      final comment = RegExp(r'[ \t]*#[^\n]*\n').matchAsPrefix(text, at);
      if (comment != null &&
          _startsLine(at) &&
          !texts.any((text) => text.$1 < at && at < text.$2)) {
        comments.write(comment[0]);
      }
    }
    return '$comments';
  }

  /// The end of the comment lines at [at] that are indented by [column] or more.
  int _commentsEnd(int at, int column) =>
      RegExp('(?:(?:[ \\t]*\\r?\\n)*[ ]{$column,}#[^\\n]*\\n)*')
          .matchAsPrefix(text, at)!
          .end;

  YamlNode _nodeAt(List<Object?> path) => path.fold(_load(text), _child);

  static YamlNode _child(YamlNode parent, Object? key) => parent is YamlMap
      ? parent.nodes[_keyNode(parent, key)]!
      : (parent as YamlList).nodes[key! as int];

  static YamlNode _keyNode(YamlMap map, Object? key) =>
      map.nodes.keys.cast<YamlNode>().firstWhere((node) => node.value == key);

  /// Where the entry [key] of [parent] starts: its key, or its dash.
  int _start(YamlNode parent, Object? key) {
    if (parent is YamlMap) return _keyNode(parent, key).span.start.offset;
    final item = _child(parent, key).span;
    // An empty item is at its dash.
    return text.lastIndexOf('-', item.start.offset - min(1, item.length));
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
final _number = RegExp(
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
  final isBare = [_number, _word, _special].every((r) => !r.hasMatch(value));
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
