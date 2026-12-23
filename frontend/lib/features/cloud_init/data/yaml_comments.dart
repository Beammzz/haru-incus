import 'yaml_edits.dart';

/// Whether an edit from [before] to [after], both valid YAML, left the comments
/// alone: all are still there in the same order, and none is new or changed.
/// Only one behind a value may be gone, if its line is gone or has changed.
bool keepsComments(String before, String after) {
  final (old, oldLines) = _commentsOf(before);
  final (now, newLines) = _commentsOf(after);
  // How many of the new comments the old ones so far can stand for. More than
  // one answer is possible when two comments have the same text.
  var found = {0};
  for (final comment in old) {
    final mayGo =
        comment.line.isNotEmpty &&
        (newLines[comment.line] ?? 0) < oldLines[comment.line]!;
    found = {
      for (final count in found) ...[
        if (mayGo) count,
        if (count < now.length &&
            now[count].text == comment.text &&
            (comment.line.isNotEmpty || now[count].line.isEmpty))
          count + 1,
      ],
    };
  }
  return found.contains(now.length);
}

/// A comment, and what is before it in its line.
typedef _Comment = ({String text, String line});

/// The comments of [source], and how often it has each line, without comments.
(List<_Comment>, Map<String, int>) _commentsOf(String source) {
  final comments = <_Comment>[];
  final rest = StringBuffer();
  var at = 0, done = 0;
  // Between two texts, each `#` after a blank starts a comment.
  void readTo(int end) {
    final between = source.substring(at, end);
    for (final match in RegExp(r'(?:^|\s)(#[^\r\n]*)').allMatches(between)) {
      final text = match[1]!;
      final start = source.indexOf('#', at + match.start);
      final line = source.lastIndexOf('\n', start) + 1;
      comments.add((
        text: text,
        line: source.substring(line, start).trimRight(),
      ));
      rest.write(source.substring(done, start));
      done = start + text.length;
    }
  }

  for (final (start, end) in textsIn(loadQuietly(source), source)) {
    if (start < at) continue;
    readTo(start);
    at = end;
  }
  readTo(source.length);
  rest.write(source.substring(done));

  final lines = <String, int>{};
  for (final line in '$rest'.split('\n')) {
    lines.update(line.trimRight(), (count) => count + 1, ifAbsent: () => 1);
  }
  return (comments, lines);
}
