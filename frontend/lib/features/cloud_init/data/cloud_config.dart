import 'dart:math';

import 'package:yaml/yaml.dart';

import 'yaml_comments.dart';
import 'yaml_edits.dart';

const emptyCloudConfig = '#cloud-config\n';

/// Why a text can't be shown as fields. [message] never has any of the text.
class CloudProblem {
  const CloudProblem(this.message, [this.line, this.blocksCreate = true]);

  CloudProblem.at(int line, String what, {bool blocksCreate = true})
    : this('Line $line: $what', line, blocksCreate);

  final String message;
  final int? line;

  /// False when the hub may still accept the text (for example a script or a
  /// YAML tag that Dart's parser doesn't know).
  final bool blocksCreate;
}

/// A write to a [CloudConfig] changed nothing. [message] never has any of the
/// text.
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
      const problem = CloudProblem(
        'This is a script. Edit it as YAML.',
        null,
        false,
      );
      return CloudConfig._broken(text, problem);
    }
    if (!_header.hasMatch(text)) {
      final problem = CloudProblem.at(1, 'it must be #cloud-config.');
      return CloudConfig._broken(text, problem);
    }
    try {
      if (_isTooDeep(text)) throw StackOverflowError();
      final root = loadQuietly(text);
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
      if (item is String) names.add(packageName(item));
    }

    final packages = read(['packages']);
    for (final item in packages is List ? packages : const <Object?>[]) {
      final apt = item is Map ? item['apt'] : null;
      apt is List ? apt.forEach(add) : add(item);
    }
    return names..removeWhere((name) => name.isEmpty);
  }

  /// The name in an entry of `packages`, without a version behind `=`.
  static String packageName(String item) => item.split('=').first.trim();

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

  /// Whether the list at [path] can be shown row by row: it isn't there, or has
  /// only texts.
  bool isTextList(List<String> path) {
    final value = read(path) ?? const <Object?>[];
    return value is List && value.every((item) => item is String?);
  }

  /// This text with [value] at [path]: a string, a bool, or a list of strings,
  /// of maps (files) and of items that [read] gave, which aren't touched if
  /// they are passed back unchanged. Null, '' and an empty list remove the key,
  /// and the map around it if that becomes empty.
  ///
  /// To change one row of a list use [writeItem]: here it is only a guess which
  /// of two equal rows was meant.
  ///
  /// A changed text ends with a line break. Throws [CloudEditRefused].
  CloudConfig write(List<String> path, Object? value) {
    if (problem case final problem?) throw CloudEditRefused(problem.message);
    final empty = value == '' || value is List && value.isEmpty;
    final values = _changed(_values, path, empty ? null : value);
    return _edited(values, (edit) => edit.apply(_values, values));
  }

  /// This text with [value], as for [write], in the row [index] of the list at
  /// [path]. Null and '' remove the row, and the last one the key. With [insert],
  /// or behind the last row, it is a new row: right behind the row before, above
  /// the comment lines of the next. Null and '' change nothing then.
  ///
  /// Throws [RangeError] for an index that isn't in the list or right behind it,
  /// and [CloudEditRefused].
  CloudConfig writeItem(
    List<String> path,
    int index,
    Object? value, {
    bool insert = false,
  }) {
    if (problem case final problem?) throw CloudEditRefused(problem.message);
    final rows = read(path) ?? const <Object?>[];
    if (rows is! List<Object?>) {
      throw const CloudEditRefused('This is set in another way in the YAML.');
    }
    RangeError.checkValueInInterval(index, 0, rows.length, 'index');
    final isNew = insert || index == rows.length;
    final isEmpty = value == null || value == '';
    if (isNew && isEmpty) return this;
    final changed = [
      ...rows.take(index),
      if (!isEmpty) value,
      ...rows.skip(isNew ? index : index + 1),
    ];
    if (rows.isEmpty || changed.isEmpty) return write(path, changed);
    return _edited(_changed(_values, path, changed), (edit) {
      if (isNew) {
        edit.insertItem(path, index, value);
      } else if (isEmpty) {
        edit.remove(path, index);
      } else {
        edit.changeItem(path, index, rows[index], value);
      }
    });
  }

  /// This text with [example], a setting with comments, below it after a blank
  /// line. It is at [start] to [end], without its last line break.
  ///
  /// Throws [CloudEditRefused], also if the text has that setting already.
  ({CloudConfig config, int start, int end}) insert(String example) {
    if (problem case final problem?) throw CloudEditRefused(problem.message);
    final lineBreak = text.contains('\r\n') ? '\r\n' : '\n';
    final added = example.trimRight().replaceAll('\n', lineBreak);
    final values = {
      ..._values,
      ...CloudConfig.parse('$emptyCloudConfig$example')._values,
    };
    final above = text.endsWith('\n') ? text : '$text$lineBreak';
    final hasBlank = above.endsWith('\n$lineBreak');
    // A blank line behind a `|+` block would be one of its own.
    for (final gap in [if (!hasBlank) lineBreak, '']) {
      final start = above.length + gap.length;
      final config = CloudConfig.parse('$above$gap$added$lineBreak');
      if (config.problem == null && sameValues(config._values, values)) {
        return (config: config, start: start, end: start + added.length);
      }
    }
    throw const CloudEditRefused("This can't be added here. Edit the YAML.");
  }

  /// This text after [change], which has to give it exactly [values].
  CloudConfig _edited(
    Map<Object?, Object?> values,
    void Function(YamlTextEdit edit) change,
  ) {
    if (sameValues(values, _values)) return this;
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
        final edit = YamlTextEdit(
          text,
          useBlocks: useBlocks,
          moveComments: moveComments,
        );
        change(edit);
        final result = CloudConfig.parse(edit.text);
        if (result.problem == null &&
            sameValues(result._values, values) &&
            _firstLine(result.text) == _firstLine(text) &&
            keepsComments(text, result.text)) {
          return result;
        }
      } catch (_) {
        // Some errors have the text in them.
      }
    }
    throw const CloudEditRefused("This can't be changed here. Edit the YAML.");
  }
}

final _script = RegExp(
  r'^(#!|##\s*template:\s*jinja[ \t\r]*($|\n))',
  caseSensitive: false,
);
final _header = RegExp(r'^#cloud-config[ \t\r]*($|\n)');

String _firstLine(String text) => text.split('\n').first.trimRight();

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

/// A text with no keys yet counts too.
bool _isMapping(YamlNode root) => root is YamlMap || root.value == null;

CloudProblem _problemOf(String text, YamlException e) {
  final line = (e.span?.start.line ?? 0) + 1;
  if (e.message == 'Duplicate mapping key.') {
    return CloudProblem.at(line, 'this key is there twice.');
  }
  if (e.message.startsWith('Undefined tag')) {
    return CloudProblem.at(
      line,
      'this YAML uses a tag that the fields cannot show. Edit it as YAML.',
      blocksCreate: false,
    );
  }
  final lines = text.split('\n');
  bool isGood(int count) {
    try {
      return _isMapping(loadQuietly(lines.take(count).join('\n')));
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
    if (sameValues(changed, inner)) return values;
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
        value is num && '$value' != source && numberLike.hasMatch(source);
    return isOdd ? source : value;
  }

  static final _yes = RegExp(r'^(yes|Yes|YES|on|On|ON)$');
  static final _no = RegExp(r'^(no|No|NO|off|Off|OFF)$');
}
