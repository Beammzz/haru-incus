import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/updates/data/run_log.dart';

/// A log that has loaded [log], with [during] coming in meanwhile.
RunLog _loaded(String log, {List<String> during = const []}) {
  final run = RunLog()..loadStarted();
  during.forEach(run.add);
  return run..loaded(log);
}

void main() {
  test('chunks_already_in_the_loaded_log_are_added_once', () {
    expect(_loaded('a\n').text, 'a\n');
    expect(_loaded('a\n', during: ['b\n']).text, 'a\nb\n');
    expect(_loaded('a\nb\n', during: ['b\n']).text, 'a\nb\n');
    expect(_loaded('a\nb\n', during: ['b\n', 'c\n']).text, 'a\nb\nc\n');
    // The hub read the log after `c`, whose event is still on its way.
    final late = _loaded('a\nb\nc\n', during: ['b\n'])..add('c\n');
    expect(late.text, 'a\nb\nc\n');
  });

  test('a_failed_reload_keeps_the_log_and_goes_on', () {
    final run = _loaded('a\n')
      ..settle()
      ..loadStarted()
      ..add('b\n')
      ..loadFailed()
      ..add('c\n');
    expect(run.text, 'a\nb\nc\n');
  });

  test('a_reload_replaces_what_was_there', () {
    final run = _loaded('a\n')
      ..add('b\n')
      ..loadStarted()
      ..add('d\n')
      ..loaded('a\nb\nc\n');
    expect(run.text, 'a\nb\nc\nd\n');
  });

  test('a_long_log_keeps_its_last_lines', () {
    final run = _loaded('first\n')..settle();
    expect(run.isCut, isFalse);
    final line = '${'x' * 99}\n';
    run.add(line * (RunLog.limit ~/ 100 + 1));
    expect(run.isCut, isTrue);
    expect(run.text!.length, lessThanOrEqualTo(RunLog.limit));
    expect(run.text, startsWith(line));
    expect(_loaded('é' * (RunLog.limit ~/ 2)).isCut, isTrue);
  });
}
