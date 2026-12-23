import 'dart:math';

import 'package:collection/collection.dart';
import 'package:yaml/yaml.dart';
import 'package:yaml_edit/yaml_edit.dart';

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
/// everything else in it stays as it was typed.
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
    try {
      final edit = _TextEdit(text)..apply(_values, values);
      final result = CloudConfig.parse(edit.text);
      if (result.problem == null &&
          _same(result._values, values) &&
          _firstLine(result.text) == _firstLine(text)) {
        return result;
      }
    } catch (_) {
      // yaml_edit throws errors too, some of them with the text.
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
    if (node.style != ScalarStyle.PLAIN) return value;
    if (value is String) {
      if (_yes.hasMatch(value)) return true;
      if (_no.hasMatch(value)) return false;
    }
    final source = node.span.text.trim();
    final isOdd =
        value is num && '$value' != source && _number.hasMatch(source);
    return isOdd ? source : value;
  }

  static final _yes = RegExp(r'^(yes|Yes|YES|on|On|ON)$');
  static final _no = RegExp(r'^(no|No|NO|off|Off|OFF)$');
}

/// Changes a text step by step, from the values in it to others.
class _TextEdit {
  _TextEdit(String text)
    : _break = text.contains('\r\n') ? '\r\n' : '\n',
      text = text {
    // Without it, the last line of a `|` block changes when a line follows.
    if (!text.endsWith('\n')) this.text += _break;
  }

  String text;
  final String _break;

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
      _yamlEdit((editor, value) => editor.update(path, value), after);
    }
  }

  /// Items in both lists are left alone, unless they changed places.
  void _changeList(
    List<Object?> path,
    List<Object?> before,
    List<Object?> after,
  ) {
    bool has(List<Object?> list, int from, Object? item) =>
        list.skip(from).any((other) => _same(item, other));

    // The list in the text is after[..n] and then before[b..].
    var b = 0, n = 0;
    while (b < before.length || n < after.length) {
      final isGone = b < before.length && !has(after, n, before[b]);
      if (isGone && n < after.length && !has(before, b, after[n])) {
        _change([...path, n], before[b], after[n]);
        b++;
        n++;
      } else if (isGone) {
        _remove(path, n);
        b++;
      } else if (b < before.length && _same(before[b], after[n])) {
        b++;
        n++;
      } else {
        _insertItem(path, n, after[n]);
        n++;
      }
    }
  }

  /// Not with yaml_edit, which sorts the key in, under another key's comment.
  void _addKey(List<Object?> path, Object? key, Object? value) {
    final map = _nodeAt(path);
    if (map is! YamlMap) {
      _insertLines(text.length, 0, {key: value});
    } else if (map.style == CollectionStyle.FLOW) {
      _yamlEdit((editor, value) => editor.update([...path, key], value), value);
    } else {
      final column = map.span.start.column;
      // Comments that are indented like the map belong to it.
      final comments = RegExp(
        '(?:(?:[ \\t]*\\r?\\n)*[ ]{$column,}#[^\\n]*\\n)*',
      );
      final at = comments.matchAsPrefix(text, _lineAfter(map))!.end;
      _insertLines(at, column, {key: value});
    }
  }

  /// Not with yaml_edit, which breaks a map in a text not indented by 2.
  void _insertItem(List<Object?> path, int index, Object? item) {
    final list = _nodeAt(path) as YamlList;
    final isLast = index == list.length;
    final dash = _start(list, isLast ? index - 1 : index);
    if (_startsLine(list, dash)) {
      final at = isLast ? _lineAfter(list) : _lineStart(dash);
      _insertLines(at, dash - _lineStart(dash), [item]);
    } else {
      _yamlEdit((e, value) => e.insertIntoList(path, index, value), item);
    }
  }

  void _insertLines(int at, int column, Object value) =>
      _withValues(value, (value) {
        final editor = YamlEditor('')..update(const [], value);
        final lines = [
          for (final line in '$editor'.trimRight().split('\n'))
            '${' ' * column}$line$_break',
        ];
        return text.replaceRange(at, at, lines.join());
      });

  /// Not with yaml_edit where possible, as it takes blank lines away too.
  void _remove(List<Object?> path, Object? key) {
    final parent = _nodeAt(path);
    final start = _start(parent, key);
    if (_startsLine(parent, start)) {
      _cut(start, _child(parent, key));
    } else {
      _yamlEdit((editor, _) => editor.remove([...path, key]), null);
    }
  }

  /// Removes the lines from [start] to the end of [node].
  void _cut(int start, YamlNode node) {
    text = text.replaceRange(_lineStart(start), _lineAfter(node), '');
  }

  void _yamlEdit(void Function(YamlEditor, Object?) edit, Object? value) =>
      _withValues(value, (value) {
        final editor = YamlEditor(text);
        edit(editor, value);
        return '$editor';
      });

  /// Runs [edit] with a mark for each string in [value] and then puts the
  /// strings in: yaml_edit doesn't know what YAML 1.1 reads as something else,
  /// and it writes `\/`, on which PyYAML before 5.1 gives up.
  void _withValues(Object? value, String Function(Object?) edit) {
    var mark = 'z';
    while (text.contains(mark)) {
      mark += 'z';
    }
    final strings = <String>[];
    String markOf(String value) {
      strings.add(value);
      return '$mark${strings.length - 1}x';
    }

    Object? marked(Object? value) => switch (value) {
      String() => markOf(value),
      List<Object?>() => [for (final item in value) marked(item)],
      Map<Object?, Object?>() => value.map((k, v) => MapEntry(k, marked(v))),
      _ => value,
    };

    text = _quiet(() => edit(marked(value))).replaceAllMapped(
      RegExp('$mark(\\d+)x'),
      (match) => _encode(strings[int.parse(match[1]!)]),
    );
  }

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

  /// Not in `[ ]` or `{ }`, and not after the dash of a list around it.
  bool _startsLine(YamlNode parent, int start) =>
      (parent is YamlMap ? parent.style : (parent as YamlList).style) ==
          CollectionStyle.BLOCK &&
      text.substring(_lineStart(start), start).trim().isEmpty;

  int _lineStart(int offset) =>
      offset == 0 ? 0 : text.lastIndexOf('\n', offset - 1) + 1;

  /// The start of the line after [node].
  int _lineAfter(YamlNode node) {
    // A block's own end is further down than its last value.
    if (node is YamlMap && node.style == CollectionStyle.BLOCK) {
      return _lineAfter(node.nodes.values.last);
    }
    if (node is YamlList && node.style == CollectionStyle.BLOCK) {
      return _lineAfter(node.nodes.last);
    }
    // Blank lines after `|+` are in the value, but not in its span.
    final rest = node.span.text.startsWith(RegExp(r'[|>][0-9]?\+'))
        ? RegExp(r'[^\n]*\n(?:[ \t]*\r?\n)*')
        : RegExp(r'[^\n]*\n');
    return rest.matchAsPrefix(text, node.span.end.offset)?.end ?? text.length;
  }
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
  r'''^[\s\-?#&*!|>'"%@`.]|[:?,\[\]{}]|\s#|\s$|[\x00-\x1f\x7f-\xa0\u2028\u2029\ufeff]''',
);

/// [value] as YAML 1.1 and 1.2 both read it: bare, or in double quotes.
String _encode(String value) {
  final isBare = [_number, _word, _special].every((r) => !r.hasMatch(value));
  if (isBare) return value;
  final escaped = value.replaceAllMapped(
    RegExp(r'[\\"\x00-\x1f\x7f-\xa0\u2028\u2029\ufeff]'),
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
