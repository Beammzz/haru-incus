import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/terminal/providers/screen_awake.dart';

void main() {
  final told = <bool>[];
  var fails = false;
  Completer<void>? gate;
  late ScreenAwake awake;
  final one = Object();
  final two = Object();

  setUp(() {
    told.clear();
    fails = false;
    gate = null;
    awake = ScreenAwake((on) async {
      told.add(on);
      await gate?.future;
      if (fails) throw StateError('refused');
    });
  });

  test('the last to let go turns it off', () async {
    for (final (who, on) in [(one, true), (two, true), (one, false)]) {
      awake.ask(who, on: on);
      await pumpEventQueue();
    }
    expect(told, [true]);
    awake.ask(two, on: false);
    await pumpEventQueue();
    expect(told, [true, false]);
  });

  test('a failed off is tried again at the next change', () async {
    awake.ask(one, on: true);
    await pumpEventQueue();
    fails = true;
    awake.ask(one, on: false);
    await pumpEventQueue();
    expect(told, [true, false]); // not over and over
    fails = false;
    awake.ask(one, on: false);
    await pumpEventQueue();
    expect(told, [true, false, false]);
    // Reached now: nothing more to say.
    awake.ask(one, on: false);
    await pumpEventQueue();
    expect(told, hasLength(3));
  });

  test('a failed on is tried again, and turned off all the same', () async {
    fails = true;
    awake.ask(one, on: true);
    await pumpEventQueue();
    awake.ask(one, on: true);
    await pumpEventQueue();
    awake.ask(one, on: false);
    await pumpEventQueue();
    expect(told, [true, true, false]);
  });

  test('a change while a call that fails is under way still counts', () async {
    fails = true;
    gate = Completer();
    awake.ask(one, on: true);
    awake.ask(one, on: false);
    expect(told, [true]);
    gate!.complete();
    await pumpEventQueue();
    expect(told, [true, false]);
  });

  test('shown again asks again, but only for a terminal', () async {
    awake.shownAgain();
    await pumpEventQueue();
    expect(told, isEmpty);
    awake.ask(one, on: true);
    await pumpEventQueue();
    awake.shownAgain();
    await pumpEventQueue();
    expect(told, [true, true]);
  });
}
